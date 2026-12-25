//! Port of `packages/tui/src/tui-main-screen.ts`: differential rendering into the main screen and
//! scrollback.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Write;
use std::rc::{Rc, Weak};

use crate::program_status::ProgramStatus;
use crate::terminal::Terminal;
use crate::terminal_image::{delete_kitty_image, get_capabilities, is_image_line, set_cell_dimensions};
use crate::tui::{
	CURSOR_MARKER, Component, FAKE_CURSOR_END, FAKE_CURSOR_START, OverlayBounds, OverlayHandle, OverlayHost,
	OverlayOptions, SEGMENT_RESET, TuiBase, TuiStopOptions, visible_width,
};

const KITTY_SEQUENCE_PREFIX: &str = "\x1b_G";
const MAX_RENDER_WRITE_CHARS: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MainRenderState {
	pub previous_lines: Vec<String>,
	pub previous_width: i64,
	pub previous_height: i64,
	pub cursor_row: i64,
	pub hardware_cursor_row: i64,
	pub max_lines_rendered: i64,
	pub previous_viewport_top: i64,
}

#[derive(Debug, Clone, Default)]
pub struct TuiStopOptionsMain {
	pub preserve_screen: bool,
}

/// Streams terminal output in 1 MiB chunks, so a full render never forms one large string.
struct BoundedTerminalWriter {
	buffer: String,
	writes: VecDeque<String>,
	written_chars: usize,
}

impl BoundedTerminalWriter {
	fn new() -> Self {
		Self {
			buffer: String::new(),
			writes: VecDeque::new(),
			written_chars: 0,
		}
	}

	fn append(&mut self, value: &str) {
		let mut offset = 0usize;
		let bytes = value.as_bytes();
		// Iterate by char boundaries while counting UTF-16-like units for ASCII is unnecessary;
		// MAX_RENDER_WRITE_CHARS is a character count in the reference.
		let mut chars: Vec<(usize, usize)> = Vec::new();
		let mut idx = 0usize;
		let mut byte_pos = 0usize;
		while byte_pos < value.len() {
			let ch = value[byte_pos..].chars().next().unwrap_or(' ');
			let len = ch.len_utf8();
			let units = ch.len_utf16();
			chars.push((byte_pos, len));
			let _ = units;
			byte_pos += len;
			idx += 1;
		}
		let total_chars = idx;
		while offset < total_chars {
			let capacity = MAX_RENDER_WRITE_CHARS.saturating_sub(self.buffer.chars().count());
			if capacity == 0 {
				self.flush();
				continue;
			}
			let end = (offset + capacity).min(total_chars);
			let (start_byte, _) = chars[offset];
			let end_byte = if end < total_chars { chars[end].0 } else { bytes.len() };
			if end == offset {
				self.flush();
				continue;
			}
			self.buffer.push_str(&value[start_byte..end_byte]);
			offset = end;
			if self.buffer.chars().count() == MAX_RENDER_WRITE_CHARS {
				self.flush();
			}
		}
	}

	fn flush(&mut self) {
		if self.buffer.is_empty() {
			return;
		}
		self.written_chars += self.buffer.chars().count();
		let chunk = std::mem::take(&mut self.buffer);
		self.writes.push_back(chunk);
	}

	fn write_to(mut self, terminal: &mut dyn Terminal) {
		self.flush();
		while let Some(chunk) = self.writes.pop_front() {
			terminal.write(&chunk);
		}
	}
}

struct KittyImageHeader {
	ids: Vec<u32>,
	rows: usize,
}

fn parse_kitty_image_header(line: &str) -> Option<KittyImageHeader> {
	let sequence_start = line.find(KITTY_SEQUENCE_PREFIX)?;
	let params_start = sequence_start + KITTY_SEQUENCE_PREFIX.len();
	let params_end = line[params_start..].find(';')? + params_start;
	let mut ids = Vec::new();
	let mut rows = 1usize;
	for param in line[params_start..params_end].split(',') {
		let Some((key, value)) = param.split_once('=') else {
			continue;
		};
		let Ok(number_value) = value.parse::<u64>() else {
			continue;
		};
		if number_value == 0 || number_value > 0xffff_ffff {
			continue;
		}
		if key == "i" {
			ids.push(number_value as u32);
		} else if key == "r" {
			rows = number_value as usize;
		}
	}
	Some(KittyImageHeader { ids, rows })
}

fn extract_kitty_image_ids(line: &str) -> Vec<u32> {
	parse_kitty_image_header(line).map(|h| h.ids).unwrap_or_default()
}

fn extract_kitty_image_rows(line: &str) -> usize {
	parse_kitty_image_header(line).map(|h| h.rows).unwrap_or(1)
}

fn is_termux_session() -> bool {
	std::env::var("TERMUX_VERSION").map(|v| !v.is_empty()).unwrap_or(false)
}

fn strip_osc133_zone_prefix(line: &str) -> String {
	let mut rest = line;
	loop {
		if !rest.starts_with("\x1b]133;") {
			break;
		}
		let after = &rest["\x1b]133;".len()..];
		let mut chars = after.chars();
		let Some(zone) = chars.next() else { break };
		if !matches!(zone, 'A' | 'B' | 'C') {
			break;
		}
		let after_zone = &after[zone.len_utf8()..];
		if let Some(rest2) = after_zone.strip_prefix('\x07') {
			rest = rest2;
			continue;
		}
		if let Some(rest2) = after_zone.strip_prefix("\x1b\\") {
			rest = rest2;
			continue;
		}
		break;
	}
	rest.to_string()
}

struct PreparedFrame {
	raw_lines: Vec<String>,
	lines: Vec<String>,
	kitty_rows: Vec<usize>,
	cursor_pos: Option<(usize, usize)>,
}

struct MainInner {
	base: TuiBase,
	previous_lines: Vec<String>,
	previous_raw_lines: Vec<String>,
	previous_kitty_rows: Vec<usize>,
	previous_kitty_image_ids: Vec<u32>,
	previous_width: i64,
	previous_height: i64,
	cursor_row: i64,
	hardware_cursor_row: i64,
	max_lines_rendered: i64,
	previous_viewport_top: i64,
}

impl MainInner {
	fn new(terminal: Box<dyn Terminal>, show_hardware_cursor: Option<bool>, log_directory: Option<String>) -> Self {
		Self {
			base: TuiBase::new(terminal, show_hardware_cursor, log_directory),
			previous_lines: Vec::new(),
			previous_raw_lines: Vec::new(),
			previous_kitty_rows: Vec::new(),
			previous_kitty_image_ids: Vec::new(),
			previous_width: 0,
			previous_height: 0,
			cursor_row: 0,
			hardware_cursor_row: 0,
			max_lines_rendered: 0,
			previous_viewport_top: 0,
		}
	}

	fn reset_render_state(&mut self) {
		self.previous_lines = Vec::new();
		self.previous_raw_lines = Vec::new();
		self.previous_kitty_rows = Vec::new();
		self.previous_width = -1;
		self.previous_height = -1;
		self.cursor_row = 0;
		self.hardware_cursor_row = 0;
		self.max_lines_rendered = 0;
		self.previous_viewport_top = 0;
	}

	fn capture_render_state(&self) -> MainRenderState {
		MainRenderState {
			previous_lines: self.previous_lines.clone(),
			previous_width: self.previous_width,
			previous_height: self.previous_height,
			cursor_row: self.cursor_row,
			hardware_cursor_row: self.hardware_cursor_row,
			max_lines_rendered: self.max_lines_rendered,
			previous_viewport_top: self.previous_viewport_top,
		}
	}

	fn restore_render_state(&mut self, state: MainRenderState) {
		self.previous_lines = state
			.previous_lines
			.into_iter()
			.map(|line| {
				if is_image_line(&line) {
					"\x1b_pi:redraw\x07".to_string()
				} else {
					line
				}
			})
			.collect();
		self.previous_raw_lines = Vec::new();
		self.previous_kitty_rows = Vec::new();
		self.previous_kitty_image_ids = Vec::new();
		self.previous_width = state.previous_width;
		self.previous_height = state.previous_height;
		self.cursor_row = state.cursor_row;
		self.hardware_cursor_row = state.hardware_cursor_row;
		self.max_lines_rendered = state.max_lines_rendered;
		self.previous_viewport_top = state.previous_viewport_top;
	}

	fn prepare_line(&self, line: String, row: usize, kitty_rows: &mut Vec<usize>) -> String {
		if !is_image_line(&line) {
			return TuiBase::prepare_text_line(&line);
		}
		if line.contains(KITTY_SEQUENCE_PREFIX) {
			kitty_rows.push(row);
		}
		line
	}

	fn prepare_frame(&mut self, width: usize, height: usize) -> PreparedFrame {
		let raw_lines = self.base.render(width);
		let pure_rows = raw_lines.len().saturating_sub(height);
		let mut lines: Vec<String> = Vec::with_capacity(raw_lines.len());
		let mut kitty_rows: Vec<usize> = Vec::new();
		for (i, raw) in raw_lines.iter().enumerate() {
			let stripped = strip_osc133_zone_prefix(raw);
			let mut line = self.base.resolve_fake_cursor(&stripped);
			if i < pure_rows {
				line = self.prepare_line(line, i, &mut kitty_rows);
			}
			lines.push(line);
		}
		if self.base.has_overlay_entries() {
			let width_cols = width.max(1);
			let height_rows = height.max(1);
			lines = self.base.composite_overlays(lines, width_cols, height_rows);
		}
		let cursor_pos = self.base.extract_cursor_position(&mut lines, height);
		for (i, line) in lines.iter_mut().enumerate().skip(pure_rows) {
			let taken = std::mem::take(line);
			*line = self.prepare_line(taken, i, &mut kitty_rows);
		}
		PreparedFrame {
			raw_lines,
			lines,
			kitty_rows,
			cursor_pos,
		}
	}

	fn collect_kitty_image_ids(lines: &[String], kitty_rows: &[usize]) -> Vec<u32> {
		let mut ids: Vec<u32> = Vec::new();
		for &row in kitty_rows {
			if let Some(line) = lines.get(row) {
				for id in extract_kitty_image_ids(line) {
					if !ids.contains(&id) {
						ids.push(id);
					}
				}
			}
		}
		ids
	}

	fn commit_frame(&mut self, frame: &PreparedFrame) {
		self.previous_kitty_image_ids = Self::collect_kitty_image_ids(&frame.lines, &frame.kitty_rows);
		self.previous_lines = frame.lines.clone();
		self.previous_raw_lines = frame.raw_lines.clone();
		self.previous_kitty_rows = frame.kitty_rows.clone();
	}

	fn delete_kitty_images(&self, ids: &[u32]) -> String {
		let mut buffer = String::new();
		for &id in ids {
			buffer.push_str(&delete_kitty_image(id));
		}
		buffer
	}

	fn get_kitty_image_reserved_rows(lines: &[String], index: usize, max_index: usize) -> usize {
		let rows = extract_kitty_image_rows(lines.get(index).map(|s| s.as_str()).unwrap_or(""));
		if rows <= 1 {
			return 1;
		}
		let max_rows = rows
			.min(max_index.saturating_sub(index).saturating_add(1))
			.min(lines.len().saturating_sub(index));
		let mut reserved_rows = 1usize;
		while reserved_rows < max_rows {
			let line = lines.get(index + reserved_rows).map(|s| s.as_str()).unwrap_or("");
			if is_image_line(line) || visible_width(line) > 0 {
				break;
			}
			reserved_rows += 1;
		}
		reserved_rows
	}

	fn expand_changed_range_for_kitty_images(
		&self,
		mut first_changed: usize,
		mut last_changed: usize,
		new_lines: &[String],
		new_kitty_rows: &[usize],
	) -> (usize, usize) {
		let expand_for_lines = |lines: &[String], kitty_rows: &[usize], first: &mut usize, last: &mut usize| {
			for &row in kitty_rows {
				let line = lines.get(row).map(|s| s.as_str()).unwrap_or("");
				if extract_kitty_image_ids(line).is_empty() {
					continue;
				}
				let reserved = Self::get_kitty_image_reserved_rows(lines, row, lines.len().saturating_sub(1));
				let block_end = row + reserved.saturating_sub(1);
				if row >= *first || (row <= *last && block_end >= *first) {
					*first = (*first).min(row);
					*last = (*last).max(block_end);
				}
			}
		};
		expand_for_lines(
			&self.previous_lines,
			&self.previous_kitty_rows,
			&mut first_changed,
			&mut last_changed,
		);
		expand_for_lines(new_lines, new_kitty_rows, &mut first_changed, &mut last_changed);
		(first_changed, last_changed)
	}

	fn delete_changed_kitty_images(&self, first_changed: i64, last_changed: i64) -> String {
		if first_changed < 0 || last_changed < first_changed {
			return String::new();
		}
		let mut ids: Vec<u32> = Vec::new();
		let max_line = (last_changed as usize).min(self.previous_lines.len().saturating_sub(1));
		let start = first_changed as usize;
		for i in start..=max_line {
			if let Some(line) = self.previous_lines.get(i) {
				for id in extract_kitty_image_ids(line) {
					if !ids.contains(&id) {
						ids.push(id);
					}
				}
			}
		}
		self.delete_kitty_images(&ids)
	}

	fn position_hardware_cursor(&mut self, cursor_pos: Option<(usize, usize)>, total_lines: usize) {
		let Some((row, col)) = cursor_pos else {
			self.base.terminal.hide_cursor();
			return;
		};
		if total_lines == 0 {
			self.base.terminal.hide_cursor();
			return;
		}
		let target_row = (row as i64).clamp(0, total_lines as i64 - 1);
		let target_col = col;
		let row_delta = target_row - self.hardware_cursor_row;
		let mut buffer = String::new();
		if row_delta > 0 {
			buffer.push_str(&format!("\x1b[{}B", row_delta));
		} else if row_delta < 0 {
			buffer.push_str(&format!("\x1b[{}A", -row_delta));
		}
		buffer.push_str(&format!("\x1b[{}G", target_col + 1));
		if !buffer.is_empty() {
			self.base.terminal.write(&buffer);
		}
		self.hardware_cursor_row = target_row;
		if self.base.get_show_hardware_cursor() {
			self.base.terminal.show_cursor();
		} else {
			self.base.terminal.hide_cursor();
		}
	}

	fn log_redraw(&self, reason: &str, new_len: usize, height: usize) {
		if std::env::var("RUSTY_TUI_DEBUG_REDRAW").ok().as_deref() != Some("1") {
			return;
		}
		let Some(dir) = &self.base.log_directory else {
			return;
		};
		let path = std::path::Path::new(dir).join("pi-tui-debug.log");
		let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
		let now = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|d| d.as_secs())
			.unwrap_or(0);
		let msg = format!(
			"[{}] fullRender: {} (prev={}, new={}, height={})\n",
			now,
			reason,
			self.previous_lines.len(),
			new_len,
			height
		);
		if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
			let _ = file.write_all(msg.as_bytes());
		}
	}

	fn full_render(
		&mut self,
		frame: &PreparedFrame,
		cursor_pos: Option<(usize, usize)>,
		clear: bool,
		width: usize,
		height: usize,
	) {
		self.base.full_redraw_count += 1;
		let new_lines = &frame.lines;
		let mut output = BoundedTerminalWriter::new();
		output.append("\x1b[?2026h");
		if clear {
			output.append(&self.delete_kitty_images(&self.previous_kitty_image_ids.clone()));
			output.append("\x1b[2J\x1b[H\x1b[3J");
		}
		let mut i = 0usize;
		while i < new_lines.len() {
			if i > 0 {
				output.append("\r\n");
			}
			let line = &new_lines[i];
			let is_image = is_image_line(line);
			let image_reserved_rows = if is_image {
				Self::get_kitty_image_reserved_rows(new_lines, i, new_lines.len().saturating_sub(1))
			} else {
				1
			};
			if image_reserved_rows > 1 && image_reserved_rows <= height {
				for _ in 1..image_reserved_rows {
					output.append("\r\n");
				}
				output.append(&format!("\x1b[{}A", image_reserved_rows - 1));
				output.append(line);
				output.append(&format!("\x1b[{}B", image_reserved_rows - 1));
				i += image_reserved_rows;
				continue;
			}
			output.append(line);
			if !is_image {
				output.append(SEGMENT_RESET);
			}
			i += 1;
		}
		output.append("\x1b[?2026l");
		output.write_to(self.base.terminal.as_mut());
		self.cursor_row = new_lines.len().saturating_sub(1) as i64;
		self.hardware_cursor_row = self.cursor_row;
		if clear {
			self.max_lines_rendered = new_lines.len() as i64;
		} else {
			self.max_lines_rendered = self.max_lines_rendered.max(new_lines.len() as i64);
		}
		let buffer_length = height.max(new_lines.len());
		self.previous_viewport_top = (buffer_length as i64 - height as i64).max(0);
		self.position_hardware_cursor(cursor_pos, new_lines.len());
		self.commit_frame(frame);
		self.previous_width = width as i64;
		self.previous_height = height as i64;
	}

	fn do_render(&mut self) {
		if self.base.stopped {
			return;
		}
		let width = self.base.terminal.columns();
		let height = self.base.terminal.rows();
		let width_changed = self.previous_width != 0 && self.previous_width != width as i64;
		let height_changed = self.previous_height != 0 && self.previous_height != height as i64;
		let previous_buffer_length = if self.previous_height > 0 {
			self.previous_viewport_top + self.previous_height
		} else {
			height as i64
		};
		let mut prev_viewport_top = if height_changed {
			(previous_buffer_length - height as i64).max(0)
		} else {
			self.previous_viewport_top
		};
		let mut viewport_top = prev_viewport_top;
		let mut hardware_cursor_row = self.hardware_cursor_row;
		let compute_line_diff =
			|target_row: i64, hardware_row: i64, prev_viewport_top: i64, viewport_top: i64| -> i64 {
				let current_screen_row = hardware_row - prev_viewport_top;
				let target_screen_row = target_row - viewport_top;
				target_screen_row - current_screen_row
			};
		let frame = self.prepare_frame(width, height);
		let cursor_pos = frame.cursor_pos;

		if self.previous_lines.is_empty() && !width_changed && !height_changed {
			self.log_redraw("first render", frame.lines.len(), height);
			self.full_render(&frame, cursor_pos, false, width, height);
			return;
		}
		if width_changed {
			self.log_redraw(
				&format!("terminal width changed ({} -> {})", self.previous_width, width),
				frame.lines.len(),
				height,
			);
			self.full_render(&frame, cursor_pos, true, width, height);
			return;
		}
		if height_changed && !is_termux_session() {
			self.log_redraw(
				&format!("terminal height changed ({} -> {})", self.previous_height, height),
				frame.lines.len(),
				height,
			);
			self.full_render(&frame, cursor_pos, true, width, height);
			return;
		}
		if self.base.get_clear_on_shrink()
			&& frame.lines.len() < self.max_lines_rendered as usize
			&& !self.base.has_overlay_entries()
		{
			self.log_redraw(
				&format!("clearOnShrink (maxLinesRendered={})", self.max_lines_rendered),
				frame.lines.len(),
				height,
			);
			self.full_render(&frame, cursor_pos, true, width, height);
			return;
		}

		let new_lines = &frame.lines;
		let max_lines = new_lines.len().max(self.previous_lines.len());
		let mut first_changed: i64 = -1;
		let mut last_changed: i64 = -1;
		for i in 0..max_lines {
			let old_line = self.previous_lines.get(i);
			let new_line = new_lines.get(i);
			if old_line != new_line {
				if first_changed == -1 {
					first_changed = i as i64;
				}
				last_changed = i as i64;
			}
		}
		let appended_lines = new_lines.len() > self.previous_lines.len();
		if first_changed != -1 {
			let (first, last) = self.expand_changed_range_for_kitty_images(
				first_changed as usize,
				last_changed as usize,
				new_lines,
				&frame.kitty_rows,
			);
			first_changed = first as i64;
			last_changed = last as i64;
		}
		let append_start = appended_lines && first_changed == self.previous_lines.len() as i64 && first_changed > 0;

		if first_changed == -1 {
			self.position_hardware_cursor(cursor_pos, new_lines.len());
			self.commit_frame(&frame);
			self.previous_viewport_top = prev_viewport_top;
			self.previous_height = height as i64;
			return;
		}

		if first_changed as usize >= new_lines.len() {
			if self.previous_lines.len() > new_lines.len() {
				let target_row = new_lines.len().saturating_sub(1) as i64;
				if target_row < prev_viewport_top {
					self.full_render(&frame, cursor_pos, true, width, height);
					return;
				}
				let mut output = BoundedTerminalWriter::new();
				output.append("\x1b[?2026h");
				output.append(&self.delete_changed_kitty_images(first_changed, last_changed));
				let line_diff = compute_line_diff(target_row, hardware_cursor_row, prev_viewport_top, viewport_top);
				if line_diff > 0 {
					output.append(&format!("\x1b[{}B", line_diff));
				} else if line_diff < 0 {
					output.append(&format!("\x1b[{}A", -line_diff));
				}
				output.append("\r");
				let extra_lines = self.previous_lines.len() - new_lines.len();
				if extra_lines > height {
					self.full_render(&frame, cursor_pos, true, width, height);
					return;
				}
				let clear_start_offset = if new_lines.is_empty() { 0 } else { 1 };
				if extra_lines > 0 && clear_start_offset > 0 {
					output.append(&format!("\x1b[{}B", clear_start_offset));
				}
				for i in 0..extra_lines {
					output.append("\r\x1b[2K");
					if i < extra_lines - 1 {
						output.append("\x1b[1B");
					}
				}
				let move_back = extra_lines.saturating_sub(1) as i64 + clear_start_offset as i64;
				if move_back > 0 {
					output.append(&format!("\x1b[{}A", move_back));
				}
				output.append("\x1b[?2026l");
				output.write_to(self.base.terminal.as_mut());
				self.cursor_row = target_row;
				self.hardware_cursor_row = target_row;
			}
			self.position_hardware_cursor(cursor_pos, new_lines.len());
			self.commit_frame(&frame);
			self.previous_width = width as i64;
			self.previous_height = height as i64;
			self.previous_viewport_top = prev_viewport_top;
			return;
		}

		if first_changed < prev_viewport_top {
			self.full_render(&frame, cursor_pos, true, width, height);
			return;
		}

		let mut output = BoundedTerminalWriter::new();
		output.append("\x1b[?2026h");
		output.append(&self.delete_changed_kitty_images(first_changed, last_changed));
		let prev_viewport_bottom = prev_viewport_top + height as i64 - 1;
		let move_target_row = if append_start { first_changed - 1 } else { first_changed };
		if move_target_row > prev_viewport_bottom {
			let current_screen_row = (hardware_cursor_row - prev_viewport_top).clamp(0, height as i64 - 1);
			let move_to_bottom = height as i64 - 1 - current_screen_row;
			if move_to_bottom > 0 {
				output.append(&format!("\x1b[{}B", move_to_bottom));
			}
			let scroll = move_target_row - prev_viewport_bottom;
			for _ in 0..scroll {
				output.append("\r\n");
			}
			prev_viewport_top += scroll;
			viewport_top += scroll;
			hardware_cursor_row = move_target_row;
		}
		let line_diff = compute_line_diff(move_target_row, hardware_cursor_row, prev_viewport_top, viewport_top);
		if line_diff > 0 {
			output.append(&format!("\x1b[{}B", line_diff));
		} else if line_diff < 0 {
			output.append(&format!("\x1b[{}A", -line_diff));
		}
		output.append(if append_start { "\r\n" } else { "\r" });

		let render_end = (last_changed as usize).min(new_lines.len().saturating_sub(1));
		let mut i = first_changed as usize;
		while i <= render_end {
			if i > first_changed as usize {
				output.append("\r\n");
			}
			let line = &new_lines[i];
			let is_image = is_image_line(line);
			let image_reserved_rows = if is_image {
				Self::get_kitty_image_reserved_rows(new_lines, i, render_end)
			} else {
				1
			};
			if image_reserved_rows > 1 {
				if image_reserved_rows > height {
					self.full_render(&frame, cursor_pos, true, width, height);
					return;
				}
				output.append("\x1b[2K");
				for _ in 1..image_reserved_rows {
					output.append("\r\n\x1b[2K");
				}
				output.append(&format!("\x1b[{}A", image_reserved_rows - 1));
				output.append(line);
				output.append(&format!("\x1b[{}B", image_reserved_rows - 1));
				i += image_reserved_rows;
				continue;
			}
			output.append("\x1b[2K");
			if !is_image && visible_width(line) > width {
				let crash_log_path = {
					let dir = self
						.base
						.log_directory
						.clone()
						.unwrap_or_else(|| std::env::temp_dir().to_string_lossy().to_string());
					std::path::Path::new(&dir).join("pi-tui-crash.log")
				};
				let crash_lines: Vec<String> = new_lines
					.iter()
					.enumerate()
					.map(|(idx, l)| format!("[{}] (w={}) {}", idx, visible_width(l), l))
					.collect();
				let crash_data = format!(
					"Crash at {}\nTerminal width: {}\nLine {} visible width: {}\n\n=== All rendered lines ===\n{}\n",
					chrono_like_now(),
					width,
					i,
					visible_width(line),
					crash_lines.join("\n")
				);
				let crash_log_status =
					match std::fs::create_dir_all(crash_log_path.parent().unwrap_or(std::path::Path::new(".")))
						.and_then(|_| std::fs::write(&crash_log_path, crash_data))
					{
						Ok(_) => format!("Debug log written to: {}", crash_log_path.display()),
						Err(error) => format!("Could not write debug log to {}: {}", crash_log_path.display(), error),
					};
				self.stop(TuiStopOptions::default());
				let error_msg = format!(
					"Rendered line {} exceeds terminal width ({} > {}).\n\nThis is likely caused by a custom TUI component not truncating its output.\nUse visibleWidth() to measure and truncateToWidth() to truncate lines.\n\n{}",
					i,
					visible_width(line),
					width,
					crash_log_status
				);
				panic!("{}", error_msg);
			}
			output.append(line);
			if !is_image {
				output.append(SEGMENT_RESET);
			}
			i += 1;
		}
		let mut final_cursor_row = render_end as i64;
		if self.previous_lines.len() > new_lines.len() {
			if render_end < new_lines.len() - 1 {
				let move_down = new_lines.len() - 1 - render_end;
				output.append(&format!("\x1b[{}B", move_down));
				final_cursor_row = new_lines.len() as i64 - 1;
			}
			let extra_lines = self.previous_lines.len() - new_lines.len();
			for _ in new_lines.len()..self.previous_lines.len() {
				output.append("\r\n\x1b[2K");
			}
			output.append(&format!("\x1b[{}A", extra_lines));
		}
		output.append("\x1b[?2026l");
		output.write_to(self.base.terminal.as_mut());

		self.cursor_row = new_lines.len().saturating_sub(1) as i64;
		self.hardware_cursor_row = final_cursor_row;
		self.max_lines_rendered = self.max_lines_rendered.max(new_lines.len() as i64);
		self.previous_viewport_top = prev_viewport_top.max(final_cursor_row - height as i64 + 1);
		self.position_hardware_cursor(cursor_pos, new_lines.len());
		self.commit_frame(&frame);
		self.previous_width = width as i64;
		self.previous_height = height as i64;
	}

	fn consume_cell_size_response(&mut self, data: &str) -> bool {
		let Some(rest) = data.strip_prefix("\x1b[6;") else {
			return false;
		};
		let Some(body) = rest.strip_suffix('t') else {
			return false;
		};
		let mut parts = body.split(';');
		let Some(height_str) = parts.next() else { return false };
		let Some(width_str) = parts.next() else { return false };
		if parts.next().is_some() {
			return false;
		}
		let Ok(height_px) = height_str.parse::<i64>() else {
			return false;
		};
		let Ok(width_px) = width_str.parse::<i64>() else {
			return false;
		};
		if !height_str.bytes().all(|b| b.is_ascii_digit()) || !width_str.bytes().all(|b| b.is_ascii_digit()) {
			return false;
		}
		if height_px <= 0 || width_px <= 0 {
			return true;
		}
		set_cell_dimensions(crate::terminal_image::CellDimensions {
			width_px: width_px as u32,
			height_px: height_px as u32,
		});
		self.base.invalidate();
		self.base.content_changed = true;
		true
	}

	fn consume_terminal_color_response(&mut self, data: &str) -> bool {
		self.base.consume_terminal_color_response(data)
	}

	fn consume_terminal_color_scheme_report(&mut self, data: &str) -> bool {
		self.base.consume_terminal_color_scheme_report(data)
	}

	fn handle_terminal_input(&mut self, data: &str) {
		if self.consume_terminal_color_response(data) {
			return;
		}
		if self.consume_terminal_color_scheme_report(data) {
			return;
		}
		let mut current = data.to_string();
		if !self.base.input_listeners.is_empty() {
			let listeners = std::mem::take(&mut self.base.input_listeners);
			let mut consumed = false;
			let mut updated: Option<String> = None;
			for mut listener in listeners {
				if consumed {
					// Keep remaining listeners in order.
					self.base.input_listeners.push(listener);
					continue;
				}
				if let Some(result) = (listener.callback)(&current) {
					if result.consume {
						consumed = true;
					}
					if let Some(data) = result.data {
						updated = Some(data);
					}
				}
				// preserve insertion order: prepend
				self.base.input_listeners.insert(0, listener);
			}
			// Restore insertion order.
			let mut reordered = std::mem::take(&mut self.base.input_listeners);
			reordered.reverse();
			self.base.input_listeners = reordered;
			if consumed {
				return;
			}
			if let Some(next) = updated {
				current = next;
			}
			if current.is_empty() {
				return;
			}
		}
		if self.consume_cell_size_response(&current) {
			return;
		}
		if crate::keys::matches_key(&current, "shift+ctrl+d")
			&& let Some(mut callback) = self.base.on_debug.take()
		{
			callback();
			self.base.on_debug = Some(callback);
			return;
		}
		// Focused overlay visibility / focus restore checks.
		self.base.sync_focus_for_input();
		let forwarded = self.base.forward_focused_input(&current);
		if forwarded {
			self.request_render(false);
		}
	}

	fn handle_focus_input(&mut self, data: &str) {
		let forwarded = self.base.forward_focused_input(data);
		if forwarded {
			self.request_render(false);
		}
	}

	fn before_terminal_stop(&mut self, options: &TuiStopOptions) {
		if options.preserve_screen || self.previous_lines.is_empty() {
			return;
		}
		self.base.terminal.write(" ");
		let target_row = self.previous_lines.len() as i64;
		let line_diff = target_row - self.hardware_cursor_row;
		if line_diff > 0 {
			self.base.terminal.write(&format!("\x1b[{}B", line_diff));
		} else if line_diff < 0 {
			self.base.terminal.write(&format!("\x1b[{}A", -line_diff));
		}
		self.base.terminal.write("\r\n");
	}

	fn stop(&mut self, options: TuiStopOptions) {
		self.base.stopped = true;
		self.base.render_requested = false;
		if self.base.terminal_color_scheme_notifications_enabled {
			self.base.terminal.write("\x1b[?2031l");
		}
		self.before_terminal_stop(&options);
		self.base.terminal.show_cursor();
		self.base.terminal.stop();
		self.base.owns_terminal = false;
	}

	fn do_start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
		self.base.stopped = false;
		self.base.owns_terminal = true;
		self.base.started = true;
		self.base.terminal.start(on_input, on_resize);
		self.base.terminal.hide_cursor();
		if self.base.terminal_color_scheme_notifications_enabled {
			self.base.terminal.write("\x1b[?2031h");
		}
		if get_capabilities().images != crate::terminal_image::ImageProtocol::None {
			self.base.terminal.write("\x1b[16t");
		}
		self.base.render_requested = true;
	}

	fn reset_render_state_public(&mut self) {
		self.reset_render_state();
	}

	fn render_now(&mut self, force: bool) {
		if force {
			self.reset_render_state();
		}
		self.base.content_changed = true;
		self.base.render_requested = false;
		self.do_render();
	}

	fn request_render(&mut self, force: bool) {
		self.base.content_changed = true;
		if force {
			self.reset_render_state();
			self.base.render_requested = true;
		}
		if self.base.started && !self.base.stopped {
			self.base.render_requested = false;
			self.do_render();
		} else {
			self.base.render_requested = true;
		}
	}
}

fn chrono_like_now() -> String {
	let now = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.as_secs())
		.unwrap_or(0);
	format!("{}", now)
}

struct MainOverlayHost {
	weak: Weak<RefCell<MainInner>>,
}

impl OverlayHost for MainOverlayHost {
	fn hide(&self, id: u64) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.base.hide_overlay_by_id(id)
		{
			inner.request_render(false);
		}
	}
	fn set_hidden(&self, id: u64, hidden: bool) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.base.set_overlay_hidden(id, hidden)
		{
			inner.request_render(false);
		}
	}
	fn is_hidden(&self, id: u64) -> bool {
		self.weak
			.upgrade()
			.and_then(|rc| {
				rc.try_borrow().ok().map(|inner| {
					inner
						.base
						.overlays
						.iter()
						.find(|entry| entry.id == id)
						.map(|entry| entry.hidden)
						.unwrap_or(false)
				})
			})
			.unwrap_or(false)
	}
	fn focus(&self, id: u64) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.base.focus_overlay_id(id)
		{
			inner.request_render(false);
		}
	}
	fn unfocus(&self, id: u64, target: Option<Option<usize>>) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.base.unfocus_overlay_id(id, target)
		{
			inner.request_render(false);
		}
	}
	fn is_focused(&self, id: u64) -> bool {
		self.weak
			.upgrade()
			.and_then(|rc| rc.try_borrow().ok().map(|inner| inner.base.is_overlay_focused_id(id)))
			.unwrap_or(false)
	}
	fn get_bounds(&self, id: u64) -> Option<OverlayBounds> {
		self.weak.upgrade().and_then(|rc| {
			rc.try_borrow()
				.ok()
				.and_then(|inner| inner.base.overlay_bounds_for_id(id))
		})
	}
}

/// TUI implementation that renders into the terminal's main screen and scrollback.
pub struct TuiMainScreen {
	inner: Rc<RefCell<MainInner>>,
}

impl TuiMainScreen {
	pub fn new(terminal: Box<dyn Terminal>) -> Self {
		Self::with_options(terminal, None, None)
	}

	pub fn with_options(
		terminal: Box<dyn Terminal>,
		show_hardware_cursor: Option<bool>,
		log_directory: Option<String>,
	) -> Self {
		Self {
			inner: Rc::new(RefCell::new(MainInner::new(
				terminal,
				show_hardware_cursor,
				log_directory,
			))),
		}
	}

	pub fn add_child(&mut self, component: Box<dyn Component>) {
		self.inner.borrow_mut().base.add_child(component);
		self.inner.borrow_mut().base.content_changed = true;
	}

	pub fn remove_child(&mut self, component: &dyn Component) {
		self.inner.borrow_mut().base.remove_child(component);
		self.inner.borrow_mut().base.content_changed = true;
	}

	pub fn remove_child_by_id(&mut self, id: usize) {
		if self.inner.borrow_mut().base.remove_child_by_id(id) {
			self.inner.borrow_mut().base.content_changed = true;
		}
	}

	pub fn set_component_text(&mut self, id: usize, text: &str) {
		if let Some(component) = self.inner.borrow_mut().base.component_mut(id) {
			component.set_text_content(text);
		}
		self.inner.borrow_mut().base.content_changed = true;
	}

	pub fn clear(&mut self) {
		self.inner.borrow_mut().base.clear();
		self.inner.borrow_mut().base.content_changed = true;
	}

	pub fn set_focus(&mut self, index: Option<usize>) {
		let mut inner = self.inner.borrow_mut();
		let id = index.and_then(|i| {
			inner
				.base
				.children
				.get(i)
				.map(|child| child.as_ref() as *const dyn Component as *const () as usize)
		});
		inner.base.set_focus_component(id);
	}
	pub fn set_focus_component(&mut self, component: &dyn Component) {
		let id = component as *const dyn Component as *const () as usize;
		self.inner.borrow_mut().base.set_focus_component(Some(id));
	}
	pub fn clear_focus(&mut self) {
		self.inner.borrow_mut().base.set_focus_component(None);
	}

	pub fn show_overlay(&mut self, component: Box<dyn Component>, options: Option<OverlayOptions>) -> OverlayHandle {
		let id = self.inner.borrow_mut().base.show_overlay_internal(component, options);
		self.inner.borrow_mut().request_render(false);
		let host = Rc::new(MainOverlayHost {
			weak: Rc::downgrade(&self.inner),
		});
		OverlayHandle::new(host, id)
	}

	pub fn hide_overlay(&mut self) {
		if self.inner.borrow_mut().base.hide_topmost_overlay() {
			self.inner.borrow_mut().request_render(false);
		}
	}

	pub fn has_overlay(&self) -> bool {
		self.inner.borrow().base.has_overlay()
	}

	pub fn start(&mut self) {
		let weak = Rc::downgrade(&self.inner);
		let on_input: Box<dyn FnMut(String)> = Box::new(move |data: String| {
			if let Some(rc) = weak.upgrade()
				&& let Ok(mut inner) = rc.try_borrow_mut()
			{
				inner.handle_terminal_input(&data);
			}
		});
		let weak_resize = Rc::downgrade(&self.inner);
		let on_resize: Box<dyn Fn()> = Box::new(move || {
			if let Some(rc) = weak_resize.upgrade()
				&& let Ok(mut inner) = rc.try_borrow_mut()
			{
				inner.base.content_changed = true;
				inner.base.render_requested = true;
			}
		});
		self.inner.borrow_mut().do_start(on_input, on_resize);
	}

	pub fn stop(&mut self) {
		self.inner.borrow_mut().stop(TuiStopOptions::default());
	}

	pub fn stop_with_options(&mut self, options: TuiStopOptions) {
		self.inner.borrow_mut().stop(options);
	}

	pub fn poll_terminal_events(&mut self) {
		loop {
			let events = self.inner.borrow_mut().base.terminal.take_events();
			if events.is_empty() {
				break;
			}
			for event in events {
				match event {
					crate::terminal::TerminalEvent::Input(data) => {
						self.inner.borrow_mut().handle_terminal_input(&data);
					}
					crate::terminal::TerminalEvent::Resize => {
						self.inner.borrow_mut().request_render(false);
					}
				}
			}
		}
	}

	pub fn render_now(&mut self) {
		self.poll_terminal_events();
		self.inner.borrow_mut().render_now(false);
	}

	pub fn request_render(&mut self, force: bool) {
		self.poll_terminal_events();
		self.inner.borrow_mut().request_render(force);
	}

	pub fn request_view_render(&mut self) {
		self.inner.borrow_mut().request_render(false);
	}

	pub fn full_redraws(&self) -> usize {
		self.inner.borrow().base.full_redraw_count
	}

	pub fn invalidate(&mut self) {
		self.inner.borrow_mut().base.invalidate();
	}

	pub fn handle_input(&mut self, data: &str) {
		self.inner.borrow_mut().handle_focus_input(data);
	}

	pub fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.borrow_mut().base.render(width)
	}

	pub fn set_on_debug(&mut self, callback: Option<Box<dyn FnMut()>>) {
		self.inner.borrow_mut().base.on_debug = callback;
	}

	pub fn set_suspend_signal_handler(&mut self, handler: Option<Box<dyn FnMut()>>) {
		self.inner.borrow_mut().base.set_suspend_signal_handler(handler);
	}

	pub fn notify_suspend_signal(&mut self) {
		self.inner.borrow_mut().base.notify_suspend_signal();
	}

	pub fn set_show_hardware_cursor(&mut self, enabled: bool) {
		if self.inner.borrow_mut().base.set_show_hardware_cursor(enabled) {
			self.inner.borrow_mut().request_render(false);
		}
	}

	pub fn get_show_hardware_cursor(&self) -> bool {
		self.inner.borrow().base.get_show_hardware_cursor()
	}

	pub fn set_clear_on_shrink(&mut self, enabled: bool) {
		self.inner.borrow_mut().base.set_clear_on_shrink(enabled);
	}

	pub fn get_clear_on_shrink(&self) -> bool {
		self.inner.borrow().base.get_clear_on_shrink()
	}

	pub fn query_terminal_colors(
		&mut self,
		timeout_ms: u64,
		on_late_reply: Option<crate::tui::TerminalColorLateReply>,
	) -> crate::tui::TerminalColorsFuture {
		self.inner
			.borrow_mut()
			.base
			.query_terminal_colors(timeout_ms, on_late_reply)
	}

	pub fn add_terminal_color_scheme_listener(&mut self, listener: crate::tui::TerminalColorSchemeListener) -> u64 {
		self.inner
			.borrow_mut()
			.base
			.add_terminal_color_scheme_listener(listener)
	}

	pub fn remove_terminal_color_scheme_listener(&mut self, id: u64) {
		self.inner.borrow_mut().base.remove_terminal_color_scheme_listener(id);
	}

	pub fn set_terminal_color_scheme_notifications(&mut self, enabled: bool) {
		if self
			.inner
			.borrow_mut()
			.base
			.set_terminal_color_scheme_notifications(enabled)
		{
			self.inner.borrow_mut().request_render(false);
		}
	}

	pub fn child_ids(&self) -> Vec<usize> {
		self.inner
			.borrow()
			.base
			.children
			.iter()
			.map(|child| child.as_ref() as *const dyn Component as *const () as usize)
			.collect()
	}

	pub fn with_child_mut(&mut self, id: usize, visitor: &mut dyn FnMut(&mut dyn Component)) -> bool {
		let mut inner = self.inner.borrow_mut();
		if let Some(component) = inner.base.component_mut(id) {
			visitor(component);
			true
		} else {
			false
		}
	}

	pub fn take_children(&mut self) -> Vec<Box<dyn Component>> {
		std::mem::take(&mut self.inner.borrow_mut().base.children)
	}

	pub fn set_children(&mut self, children: Vec<Box<dyn Component>>) {
		self.inner.borrow_mut().base.children = children;
		self.inner.borrow_mut().base.content_changed = true;
	}

	pub fn set_focus_component_id(&mut self, id: Option<usize>) {
		self.inner.borrow_mut().base.set_focus_component(id);
	}

	pub fn focused_component_id(&self) -> Option<usize> {
		self.inner.borrow().base.focused_component
	}

	pub fn add_input_listener(&mut self, listener: crate::tui::InputListenerCallback) -> u64 {
		self.inner.borrow_mut().base.input_listener_add(listener)
	}

	pub fn remove_input_listener(&mut self, id: u64) {
		self.inner.borrow_mut().base.input_listener_remove(id);
	}

	pub fn capture_render_state(&self) -> MainRenderState {
		self.inner.borrow().capture_render_state()
	}

	pub fn restore_render_state(&mut self, state: MainRenderState) {
		self.inner.borrow_mut().restore_render_state(state);
	}

	pub fn reset_render_state(&mut self) {
		self.inner.borrow_mut().reset_render_state_public();
	}

	pub fn terminal_columns(&self) -> usize {
		self.inner.borrow().base.terminal.columns()
	}

	pub fn terminal_rows(&self) -> usize {
		self.inner.borrow().base.terminal.rows()
	}

	pub fn set_program_status(&mut self, status: ProgramStatus) {
		self.inner.borrow_mut().base.terminal.set_program_status(status);
	}
}

impl crate::tui::Tui for TuiMainScreen {
	fn add_child(&mut self, component: Box<dyn Component>) {
		TuiMainScreen::add_child(self, component);
	}
	fn remove_child(&mut self, component: &dyn Component) {
		TuiMainScreen::remove_child(self, component);
	}
	fn remove_child_by_id(&mut self, id: usize) -> bool {
		let inner = self.inner.borrow_mut();
		let before = inner.base.children.len();
		let exists = inner
			.base
			.children
			.iter()
			.any(|child| child.as_ref() as *const dyn Component as *const () as usize == id);
		drop(inner);
		if exists {
			TuiMainScreen::remove_child_by_id(self, id);
		}
		before > 0 && exists
	}
	fn clear(&mut self) {
		TuiMainScreen::clear(self);
	}
	fn children_ids(&self) -> Vec<usize> {
		TuiMainScreen::child_ids(self)
	}
	fn with_child_mut(&mut self, id: usize, visitor: &mut dyn FnMut(&mut dyn Component)) -> bool {
		TuiMainScreen::with_child_mut(self, id, visitor)
	}
	fn take_children(&mut self) -> Vec<Box<dyn Component>> {
		TuiMainScreen::take_children(self)
	}
	fn set_children(&mut self, children: Vec<Box<dyn Component>>) {
		TuiMainScreen::set_children(self, children);
	}
	fn set_focus_component_id(&mut self, id: Option<usize>) {
		TuiMainScreen::set_focus_component_id(self, id);
	}
	fn focused_component_id(&self) -> Option<usize> {
		TuiMainScreen::focused_component_id(self)
	}
	fn show_overlay(&mut self, component: Box<dyn Component>, options: Option<OverlayOptions>) -> OverlayHandle {
		TuiMainScreen::show_overlay(self, component, options)
	}
	fn hide_overlay(&mut self) {
		TuiMainScreen::hide_overlay(self);
	}
	fn has_overlay(&self) -> bool {
		TuiMainScreen::has_overlay(self)
	}
	fn start(&mut self) {
		TuiMainScreen::start(self);
	}
	fn stop(&mut self) {
		TuiMainScreen::stop(self);
	}
	fn stop_with_options(&mut self, options: TuiStopOptions) {
		TuiMainScreen::stop_with_options(self, options);
	}
	fn render_now(&mut self) {
		TuiMainScreen::render_now(self);
	}
	fn request_render(&mut self, force: bool) {
		TuiMainScreen::request_render(self, force);
	}
	fn request_view_render(&mut self) {
		TuiMainScreen::request_view_render(self);
	}
	fn invalidate(&mut self) {
		TuiMainScreen::invalidate(self);
	}
	fn terminal_columns(&self) -> usize {
		TuiMainScreen::terminal_columns(self)
	}
	fn terminal_rows(&self) -> usize {
		TuiMainScreen::terminal_rows(self)
	}
	fn get_show_hardware_cursor(&self) -> bool {
		TuiMainScreen::get_show_hardware_cursor(self)
	}
	fn set_show_hardware_cursor(&mut self, enabled: bool) {
		TuiMainScreen::set_show_hardware_cursor(self, enabled);
	}
	fn set_on_debug(&mut self, callback: Option<Box<dyn FnMut()>>) {
		TuiMainScreen::set_on_debug(self, callback);
	}
	fn set_suspend_signal_handler(&mut self, handler: Option<Box<dyn FnMut()>>) {
		TuiMainScreen::set_suspend_signal_handler(self, handler);
	}
	fn notify_suspend_signal(&mut self) {
		TuiMainScreen::notify_suspend_signal(self);
	}
	fn get_clear_on_shrink(&self) -> bool {
		TuiMainScreen::get_clear_on_shrink(self)
	}
	fn set_clear_on_shrink(&mut self, enabled: bool) {
		TuiMainScreen::set_clear_on_shrink(self, enabled);
	}
	fn add_input_listener(&mut self, listener: crate::tui::InputListenerCallback) -> u64 {
		TuiMainScreen::add_input_listener(self, listener)
	}
	fn remove_input_listener(&mut self, id: u64) {
		TuiMainScreen::remove_input_listener(self, id);
	}
	fn poll_terminal_events(&mut self) {
		TuiMainScreen::poll_terminal_events(self);
	}
	fn query_terminal_colors(
		&mut self,
		timeout_ms: u64,
		on_late_reply: Option<crate::tui::TerminalColorLateReply>,
	) -> crate::tui::TerminalColorsFuture {
		TuiMainScreen::query_terminal_colors(self, timeout_ms, on_late_reply)
	}
	fn add_terminal_color_scheme_listener(&mut self, listener: crate::tui::TerminalColorSchemeListener) -> u64 {
		TuiMainScreen::add_terminal_color_scheme_listener(self, listener)
	}
	fn remove_terminal_color_scheme_listener(&mut self, id: u64) {
		TuiMainScreen::remove_terminal_color_scheme_listener(self, id);
	}
	fn set_terminal_color_scheme_notifications(&mut self, enabled: bool) {
		TuiMainScreen::set_terminal_color_scheme_notifications(self, enabled);
	}
}

/// Remove cursor markers, returning the cleaned lines and the first cursor position `(row, col)`.
pub fn strip_cursor_markers(lines: &[String]) -> (Vec<String>, Option<(usize, usize)>) {
	let mut cursor = None;
	let mut result = Vec::with_capacity(lines.len());
	for (row, line) in lines.iter().enumerate() {
		let mut clean = String::with_capacity(line.len());
		let mut rest = line.as_str();
		loop {
			let cursor_pos = rest.find(CURSOR_MARKER);
			let fake_start = rest.find(FAKE_CURSOR_START);
			let fake_end = rest.find(FAKE_CURSOR_END);
			let next = [cursor_pos, fake_start, fake_end].into_iter().flatten().min();
			let Some(index) = next else {
				clean.push_str(rest);
				break;
			};
			clean.push_str(&rest[..index]);
			if cursor_pos == Some(index) {
				if cursor.is_none() {
					cursor = Some((row, visible_width(&clean)));
				}
				rest = &rest[index + CURSOR_MARKER.len()..];
			} else if fake_start == Some(index) {
				if cursor.is_none() {
					cursor = Some((row, visible_width(&clean)));
				}
				rest = &rest[index + FAKE_CURSOR_START.len()..];
			} else {
				rest = &rest[index + FAKE_CURSOR_END.len()..];
			}
		}
		result.push(clean);
	}
	(result, cursor)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::Text;
	use crate::terminal::Terminal as TerminalTrait;
	use std::sync::{Arc, Mutex};

	struct FakeTerminal {
		output: Arc<Mutex<String>>,
		columns: usize,
		rows: usize,
	}

	impl TerminalTrait for FakeTerminal {
		fn start(&mut self, _on_input: Box<dyn FnMut(String)>, _on_resize: Box<dyn Fn()>) {}
		fn stop(&mut self) {}
		fn restore_on_exit(&mut self, _before: &str, _after: &str) {}
		fn drain_input(&mut self) {}
		fn write(&mut self, data: &str) {
			self.output.lock().unwrap().push_str(data);
		}
		fn columns(&self) -> usize {
			self.columns
		}
		fn rows(&self) -> usize {
			self.rows
		}
		fn kitty_protocol_active(&self) -> bool {
			false
		}
		fn move_by(&mut self, _lines: i32) {}
		fn hide_cursor(&mut self) {}
		fn show_cursor(&mut self) {}
		fn clear_line(&mut self) {}
		fn clear_from_cursor(&mut self) {}
		fn clear_screen(&mut self) {}
		fn set_title(&mut self, _title: &str) {}
		fn set_progress(&mut self, _active: bool) {}
		fn set_program_status(&mut self, _status: crate::program_status::ProgramStatus) {}
	}

	#[test]
	fn renders_children() {
		let output = Arc::new(Mutex::new(String::new()));
		let terminal = FakeTerminal {
			output: output.clone(),
			columns: 10,
			rows: 10,
		};
		let mut screen = TuiMainScreen::new(Box::new(terminal));
		screen.add_child(Box::new(Text::with_padding("hello", 0, 0)));
		screen.render_now();
		let written = output.lock().unwrap().clone();
		assert!(written.contains("hello"));
	}

	#[test]
	fn diff_skips_unchanged() {
		let output = Arc::new(Mutex::new(String::new()));
		let terminal = FakeTerminal {
			output: output.clone(),
			columns: 10,
			rows: 10,
		};
		let mut screen = TuiMainScreen::new(Box::new(terminal));
		screen.add_child(Box::new(Text::with_padding("hello", 0, 0)));
		screen.render_now();
		let first_len = output.lock().unwrap().len();
		screen.render_now();
		let second = output.lock().unwrap()[first_len..].to_string();
		assert!(!second.contains("hello"));
	}

	#[test]
	fn strips_cursor_markers() {
		let lines = vec![format!("abc{}def", CURSOR_MARKER), "plain".to_string()];
		let (clean, cursor) = strip_cursor_markers(&lines);
		assert_eq!(clean[0], "abcdef");
		assert_eq!(cursor, Some((0, 3)));
	}

	struct SharedTerminalState {
		output: String,
		columns: usize,
		rows: usize,
		on_input: Option<Box<dyn FnMut(String)>>,
		on_resize: Option<Box<dyn Fn()>>,
		show_cursor: bool,
	}

	struct SharedTerminal {
		state: Rc<RefCell<SharedTerminalState>>,
	}

	impl TerminalTrait for SharedTerminal {
		fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
			let mut state = self.state.borrow_mut();
			state.on_input = Some(on_input);
			state.on_resize = Some(on_resize);
		}
		fn stop(&mut self) {}
		fn restore_on_exit(&mut self, _before: &str, _after: &str) {}
		fn drain_input(&mut self) {}
		fn write(&mut self, data: &str) {
			self.state.borrow_mut().output.push_str(data);
		}
		fn columns(&self) -> usize {
			self.state.borrow().columns
		}
		fn rows(&self) -> usize {
			self.state.borrow().rows
		}
		fn kitty_protocol_active(&self) -> bool {
			false
		}
		fn move_by(&mut self, _lines: i32) {}
		fn hide_cursor(&mut self) {
			self.state.borrow_mut().show_cursor = false;
		}
		fn show_cursor(&mut self) {
			self.state.borrow_mut().show_cursor = true;
		}
		fn clear_line(&mut self) {}
		fn clear_from_cursor(&mut self) {}
		fn clear_screen(&mut self) {}
		fn set_title(&mut self, _title: &str) {}
		fn set_progress(&mut self, _active: bool) {}
		fn set_program_status(&mut self, _status: crate::program_status::ProgramStatus) {}
	}

	fn shared_harness(columns: usize, rows: usize) -> (TuiMainScreen, Rc<RefCell<SharedTerminalState>>) {
		let state = Rc::new(RefCell::new(SharedTerminalState {
			output: String::new(),
			columns,
			rows,
			on_input: None,
			on_resize: None,
			show_cursor: true,
		}));
		let terminal = SharedTerminal { state: state.clone() };
		let screen = TuiMainScreen::new(Box::new(terminal));
		(screen, state)
	}

	fn last_frame_lines(output: &str) -> Vec<String> {
		// Main-screen frames are clear-separated in these tests (force render).
		let frame = output.rsplit("\x1b[2J\x1b[H\x1b[3J").next().unwrap_or(output);
		let frame = frame.trim_start_matches("\x1b[?2026h");
		let frame = frame.trim_end_matches("\x1b[?2026l");
		frame
			.split("\r\n")
			.map(crate::utils::strip_terminal_sequences)
			.collect()
	}

	struct StaticLines {
		lines: Vec<String>,
	}

	impl Component for StaticLines {
		fn render(&mut self, _width: usize) -> Vec<String> {
			self.lines.clone()
		}
	}

	fn render_with_overlay(
		columns: usize,
		rows: usize,
		options: OverlayOptions,
		overlay_lines: Vec<&str>,
	) -> Vec<String> {
		let (mut screen, state) = shared_harness(columns, rows);
		screen.add_child(Box::new(StaticLines { lines: Vec::new() }));
		screen.show_overlay(
			Box::new(StaticLines {
				lines: overlay_lines.into_iter().map(|s| s.to_string()).collect(),
			}),
			Some(options),
		);
		screen.start();
		screen.request_render(true);
		let output = state.borrow().output.clone();
		last_frame_lines(&output)
	}

	#[test]
	fn overlay_anchor_positions() {
		let top_left = render_with_overlay(
			80,
			24,
			OverlayOptions {
				anchor: Some(crate::tui::OverlayAnchor::TopLeft),
				width: Some(crate::tui::SizeValue::Number(10)),
				..Default::default()
			},
			vec!["TOP-LEFT"],
		);
		assert!(top_left[0].starts_with("TOP-LEFT"), "{:?}", top_left[0]);
		let bottom_right = render_with_overlay(
			80,
			24,
			OverlayOptions {
				anchor: Some(crate::tui::OverlayAnchor::BottomRight),
				width: Some(crate::tui::SizeValue::Number(10)),
				..Default::default()
			},
			vec!["BTM-RIGHT"],
		);
		assert!(
			bottom_right[23].trim_end().ends_with("BTM-RIGHT"),
			"{:?}",
			bottom_right[23]
		);
		let margin = render_with_overlay(
			80,
			24,
			OverlayOptions {
				anchor: Some(crate::tui::OverlayAnchor::TopLeft),
				width: Some(crate::tui::SizeValue::Number(10)),
				margin: Some(crate::tui::OverlayMarginSpec::Number(5)),
				..Default::default()
			},
			vec!["MARGIN"],
		);
		assert!(!margin[0].contains("MARGIN"));
		assert!(margin[5].starts_with("     MARGIN"), "{:?}", margin[5]);
	}

	#[test]
	fn overlay_width_percent_min_width_and_max_height() {
		struct WidthRecorder(Rc<RefCell<Option<usize>>>, Vec<String>);
		impl Component for WidthRecorder {
			fn render(&mut self, width: usize) -> Vec<String> {
				*self.0.borrow_mut() = Some(width);
				self.1.clone()
			}
		}
		let width = Rc::new(RefCell::new(None));
		let (mut screen, state) = shared_harness(100, 24);
		screen.add_child(Box::new(StaticLines { lines: Vec::new() }));
		screen.show_overlay(
			Box::new(WidthRecorder(width.clone(), vec!["test".to_string()])),
			Some(OverlayOptions {
				width: Some(crate::tui::SizeValue::Percent(50.0)),
				..Default::default()
			}),
		);
		screen.start();
		screen.request_render(true);
		assert_eq!(*width.borrow(), Some(50));
		let _ = state;
		let height = render_with_overlay(
			80,
			10,
			OverlayOptions {
				max_height: Some(crate::tui::SizeValue::Percent(50.0)),
				..Default::default()
			},
			vec!["L1", "L2", "L3", "L4", "L5", "L6", "L7", "L8", "L9", "L10"],
		);
		let joined = height.join("\n");
		assert!(joined.contains("L5"));
		assert!(!joined.contains("L6"));
	}

	#[test]
	fn overlay_stacking_and_hide() {
		let (mut screen, state) = shared_harness(40, 10);
		screen.add_child(Box::new(StaticLines { lines: Vec::new() }));
		screen.show_overlay(
			Box::new(StaticLines {
				lines: vec!["FIRST".to_string()],
			}),
			Some(OverlayOptions {
				anchor: Some(crate::tui::OverlayAnchor::TopLeft),
				width: Some(crate::tui::SizeValue::Number(10)),
				..Default::default()
			}),
		);
		screen.show_overlay(
			Box::new(StaticLines {
				lines: vec!["SECOND".to_string()],
			}),
			Some(OverlayOptions {
				anchor: Some(crate::tui::OverlayAnchor::TopLeft),
				width: Some(crate::tui::SizeValue::Number(10)),
				..Default::default()
			}),
		);
		screen.start();
		screen.request_render(true);
		let lines = last_frame_lines(&state.borrow().output);
		assert!(lines[0].contains("SECOND"), "{:?}", lines[0]);
		screen.hide_overlay();
		screen.request_render(true);
		let lines = last_frame_lines(&state.borrow().output);
		assert!(lines[0].contains("FIRST"), "{:?}", lines[0]);
	}

	struct FocusableOverlay {
		focused: bool,
		inputs: Vec<String>,
		lines: Vec<String>,
	}
	impl Component for FocusableOverlay {
		fn render(&mut self, _width: usize) -> Vec<String> {
			self.lines.clone()
		}
		fn is_focusable(&self) -> bool {
			true
		}
		fn set_focused(&mut self, focused: bool) {
			self.focused = focused;
		}
		fn handle_input(&mut self, data: &str) {
			self.inputs.push(data.to_string());
		}
	}

	#[test]
	fn overlay_non_capturing_and_focus_restore() {
		let (mut screen, state) = shared_harness(40, 10);
		screen.add_child(Box::new(FocusableOverlay {
			focused: false,
			inputs: Vec::new(),
			lines: vec!["EDITOR".to_string()],
		}));
		screen.set_focus(Some(0));
		let handle = screen.show_overlay(
			Box::new(FocusableOverlay {
				focused: false,
				inputs: Vec::new(),
				lines: vec!["OVERLAY".to_string()],
			}),
			Some(OverlayOptions {
				non_capturing: Some(true),
				..Default::default()
			}),
		);
		screen.start();
		assert!(!handle.is_focused());
		handle.focus();
		assert!(handle.is_focused());
		handle.unfocus();
		assert!(!handle.is_focused());
		// Focus restored to the editor child.
		let inner = screen.inner.borrow();
		let editor_id = inner.base.children[0].as_ref() as *const dyn Component as *const () as usize;
		assert_eq!(inner.base.focused_component, Some(editor_id));
		drop(inner);
		screen.stop();
		assert!(state.borrow().show_cursor);
	}

	#[test]
	fn cell_size_response_is_consumed_and_forwarded_input_works() {
		struct Recorder {
			inputs: Rc<RefCell<Vec<String>>>,
		}
		impl Component for Recorder {
			fn render(&mut self, _width: usize) -> Vec<String> {
				vec![String::new()]
			}
			fn handle_input(&mut self, data: &str) {
				self.inputs.borrow_mut().push(data.to_string());
			}
		}
		let (mut screen, state) = shared_harness(80, 24);
		let inputs = Rc::new(RefCell::new(Vec::new()));
		screen.add_child(Box::new(Recorder { inputs: inputs.clone() }));
		screen.set_focus(Some(0));
		screen.start();
		let send = |data: &str| {
			let callback = state.borrow_mut().on_input.take();
			if let Some(mut callback) = callback {
				callback(data.to_string());
				state.borrow_mut().on_input = Some(callback);
			}
		};
		send("\x1b[6;20;10t");
		assert!(inputs.borrow().is_empty());
		assert_eq!(
			crate::terminal_image::get_cell_dimensions(),
			crate::terminal_image::CellDimensions {
				width_px: 10,
				height_px: 20
			}
		);
		send("q");
		assert_eq!(*inputs.borrow(), vec!["q".to_string()]);
	}

	struct FocusLog {
		focused: bool,
		inputs: Rc<RefCell<Vec<String>>>,
		lines: Vec<String>,
	}
	impl Component for FocusLog {
		fn render(&mut self, _width: usize) -> Vec<String> {
			self.lines.clone()
		}
		fn is_focusable(&self) -> bool {
			true
		}
		fn set_focused(&mut self, focused: bool) {
			self.focused = focused;
		}
		fn focused(&self) -> bool {
			self.focused
		}
		fn handle_input(&mut self, data: &str) {
			self.inputs.borrow_mut().push(data.to_string());
		}
	}

	#[test]
	fn overlay_focus_restore_chain_and_hidden_focus_noop() {
		let (mut screen, _state) = shared_harness(60, 10);
		let editor_inputs = Rc::new(RefCell::new(Vec::new()));
		let editor = FocusLog {
			focused: false,
			inputs: editor_inputs.clone(),
			lines: vec!["EDITOR".to_string()],
		};
		screen.add_child(Box::new(editor));
		screen.set_focus(Some(0));
		screen.start();
		let parent = screen.show_overlay(
			Box::new(FocusLog {
				focused: false,
				inputs: Rc::new(RefCell::new(Vec::new())),
				lines: vec!["PARENT".to_string()],
			}),
			None,
		);
		let child = screen.show_overlay(
			Box::new(FocusLog {
				focused: false,
				inputs: Rc::new(RefCell::new(Vec::new())),
				lines: vec!["CHILD".to_string()],
			}),
			None,
		);
		assert!(child.is_focused());
		// Hiding the focused child restores focus to parent overlay, not the editor.
		child.hide();
		assert!(parent.is_focused());
		parent.hide();
		// Focus returns to the editor and input routes there.
		screen.handle_input("x");
		assert_eq!(*editor_inputs.borrow(), vec!["x".to_string()]);
		screen.stop();
	}

	#[test]
	fn overlay_focus_after_hide_or_hidden_is_noop() {
		let (mut screen, _state) = shared_harness(40, 8);
		screen.add_child(Box::new(FocusLog {
			focused: false,
			inputs: Rc::new(RefCell::new(Vec::new())),
			lines: vec!["EDITOR".to_string()],
		}));
		screen.set_focus(Some(0));
		screen.start();
		let handle = screen.show_overlay(
			Box::new(FocusLog {
				focused: false,
				inputs: Rc::new(RefCell::new(Vec::new())),
				lines: vec!["OVERLAY".to_string()],
			}),
			Some(OverlayOptions {
				non_capturing: Some(true),
				..Default::default()
			}),
		);
		handle.set_hidden(true);
		handle.focus();
		assert!(!handle.is_focused());
		handle.set_hidden(false);
		handle.hide();
		handle.focus();
		assert!(!handle.is_focused());
	}

	#[test]
	fn main_screen_shrink_clears_removed_rows() {
		let (mut screen, state) = shared_harness(20, 5);
		struct MutLines(Rc<RefCell<Vec<String>>>);
		impl Component for MutLines {
			fn render(&mut self, _width: usize) -> Vec<String> {
				self.0.borrow().clone()
			}
		}
		let lines = Rc::new(RefCell::new(vec![
			"first".to_string(),
			"second".to_string(),
			"third".to_string(),
		]));
		screen.add_child(Box::new(MutLines(lines.clone())));
		screen.start();
		screen.render_now();
		lines.borrow_mut().clear();
		screen.request_render(false);
		let output = state.borrow().output.clone();
		// After clearing, the old lines are cleared with EL 2.
		assert!(output.contains("\r\x1b[2K"));
	}

	#[test]
	fn main_screen_strips_osc133_markers() {
		struct Static(String);
		impl Component for Static {
			fn render(&mut self, _width: usize) -> Vec<String> {
				vec![self.0.clone()]
			}
		}
		let (mut screen, state) = shared_harness(40, 5);
		screen.add_child(Box::new(Static("\x1b]133;A\x07prompt".to_string())));
		screen.start();
		screen.render_now();
		let output = state.borrow().output.clone();
		assert!(!output.contains("\x1b]133;"));
		assert!(output.contains("prompt"));
	}
	#[test]
	fn terminal_color_query_handles_early_completion_timeout_and_late_reply() {
		use std::future::Future;
		use std::pin::Pin;
		use std::task::{Context, Poll, Waker};

		let (mut screen, state) = shared_harness(80, 24);
		screen.start();
		let send = |data: &str| {
			let callback = state.borrow_mut().on_input.take();
			if let Some(mut callback) = callback {
				callback(data.to_string());
				state.borrow_mut().on_input = Some(callback);
			}
		};
		// Early completion through all 18 replies plus DA1.
		let mut future = screen.query_terminal_colors(500, None);
		let output = state.borrow().output.clone();
		assert!(output.contains("\x1b]10;?\x07"));
		assert!(output.contains("\x1b[c"));
		send("\x1b]10;rgb:ff/00/00\x07");
		send("\x1b]11;rgb:00/ff/00\x07");
		for index in 0..16 {
			send(&format!("\x1b]4;{};rgb:00/00/ff\x07", index));
		}
		send("\x1b[?62;4c");
		let waker = Waker::noop();
		let mut cx = Context::from_waker(waker);
		match Pin::new(&mut future).poll(&mut cx) {
			Poll::Ready(colors) => {
				assert_eq!(colors.foreground.map(|c| (c.r, c.g, c.b)), Some((255, 0, 0)));
				assert_eq!(colors.background.map(|c| (c.r, c.g, c.b)), Some((0, 255, 0)));
				assert_eq!(colors.palette.map(|p| p.len()), Some(16));
			}
			Poll::Pending => panic!("expected early color completion"),
		}
		// Timeout resolves with partial colors, then a late reply invokes on_late_reply.
		let late = Rc::new(RefCell::new(None::<crate::terminal_colors::TerminalColors>));
		let late_capture = late.clone();
		let mut future = screen.query_terminal_colors(
			5,
			Some(Box::new(move |colors| {
				*late_capture.borrow_mut() = Some(colors);
			})),
		);
		send("\x1b]10;rgb:11/22/33\x07");
		std::thread::sleep(std::time::Duration::from_millis(25));
		let mut cx = Context::from_waker(Waker::noop());
		match Pin::new(&mut future).poll(&mut cx) {
			Poll::Ready(colors) => {
				assert_eq!(colors.foreground.map(|c| (c.r, c.g, c.b)), Some((0x11, 0x22, 0x33)));
				assert!(colors.palette.is_none());
			}
			Poll::Pending => panic!("expected timeout completion"),
		}
		assert!(
			late.borrow().is_none(),
			"late callback must not fire before a late reply"
		);
		send("\x1b]11;rgb:44/55/66\x07");
		send("\x1b[?62;4c");
		let resolved = late.borrow().clone();
		assert!(resolved.is_some(), "late reply should invoke callback");
		assert_eq!(
			resolved.unwrap().background.map(|c| (c.r, c.g, c.b)),
			Some((0x44, 0x55, 0x66))
		);
	}

	#[test]
	fn color_scheme_listeners_and_notifications_forward() {
		let (mut screen, state) = shared_harness(80, 24);
		screen.start();
		let schemes = Rc::new(RefCell::new(Vec::new()));
		let first_capture = schemes.clone();
		let id = screen.add_terminal_color_scheme_listener(Box::new(move |scheme| {
			first_capture.borrow_mut().push(scheme);
		}));
		let send = |data: &str| {
			let callback = state.borrow_mut().on_input.take();
			if let Some(mut callback) = callback {
				callback(data.to_string());
				state.borrow_mut().on_input = Some(callback);
			}
		};
		send("\x1b[?997;1n");
		assert_eq!(
			*schemes.borrow(),
			vec![crate::terminal_colors::TerminalColorScheme::Dark]
		);
		screen.remove_terminal_color_scheme_listener(id);
		send("\x1b[?997;2n");
		assert_eq!(schemes.borrow().len(), 1);
		screen.set_terminal_color_scheme_notifications(true);
		screen.set_terminal_color_scheme_notifications(false);
		let output = state.borrow().output.clone();
		assert!(output.contains("\x1b[?2031h"));
		assert!(output.contains("\x1b[?2031l"));
	}

	#[test]
	fn public_tui_trait_is_object_safe_and_exposes_children() {
		let (screen, _state) = shared_harness(40, 10);
		let mut host: Box<dyn crate::tui::Tui> = Box::new(screen);
		assert_eq!(host.mode(), "regular");
		host.add_child(Box::new(StaticLines {
			lines: vec!["a".to_string()],
		}));
		host.add_child(Box::new(StaticLines {
			lines: vec!["b".to_string()],
		}));
		let ids = host.children_ids();
		assert_eq!(ids.len(), 2);
		let mut seen = 0;
		assert!(host.with_child_mut(ids[1], &mut |component| {
			seen = component.render(10).len();
		}));
		assert_eq!(seen, 1);
		let taken = host.take_children();
		assert_eq!(taken.len(), 2);
		assert!(host.children_ids().is_empty());
		host.set_children(taken);
		assert_eq!(host.children_ids().len(), 2);
		assert!(host.remove_child_by_id(ids[0]));
		assert_eq!(host.children_ids().len(), 1);
		assert_eq!(host.layout_root_id(), None);
	}
}
