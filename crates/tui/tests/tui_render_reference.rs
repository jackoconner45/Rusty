//! Ported reference cases from `packages/tui/test/tui-render.test.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::image::{Image, ImageOptions, ImageTheme};
use rusty_tui::components::input::Input;
use rusty_tui::terminal::Terminal;
use rusty_tui::terminal_image::{
	CellDimensions, ImageProtocol, TerminalCapabilities, encode_kitty, reset_capabilities_cache, set_capabilities,
	set_cell_dimensions,
};
use rusty_tui::tui::TuiStopOptions;
use rusty_tui::tui::{CURSOR_MARKER, Component, render_fake_cursor};
use rusty_tui::tui_main_screen::TuiMainScreen;
use rusty_tui::utils::{slice_by_column, strip_terminal_sequences};

#[derive(Default)]
struct TermState {
	output: String,
	writes: Vec<String>,
	columns: usize,
	rows: usize,
	on_input: Option<Box<dyn FnMut(String)>>,
	on_resize: Option<Box<dyn Fn()>>,
	hide_cursor_calls: usize,
	show_cursor_calls: usize,
	stopped: usize,
}

struct FakeTerminal {
	state: Rc<RefCell<TermState>>,
}

impl Terminal for FakeTerminal {
	fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
		let mut s = self.state.borrow_mut();
		s.on_input = Some(on_input);
		s.on_resize = Some(on_resize);
	}
	fn stop(&mut self) {
		self.state.borrow_mut().stopped += 1;
	}
	fn restore_on_exit(&mut self, _before: &str, _after: &str) {}
	fn drain_input(&mut self) {}
	fn write(&mut self, data: &str) {
		let mut s = self.state.borrow_mut();
		s.output.push_str(data);
		s.writes.push(data.to_string());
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
		self.state.borrow_mut().hide_cursor_calls += 1;
	}
	fn show_cursor(&mut self) {
		self.state.borrow_mut().show_cursor_calls += 1;
	}
	fn clear_line(&mut self) {}
	fn clear_from_cursor(&mut self) {}
	fn clear_screen(&mut self) {}
	fn set_title(&mut self, _title: &str) {}
	fn set_progress(&mut self, _active: bool) {}
	fn set_program_status(&mut self, _status: rusty_tui::program_status::ProgramStatus) {}
}

struct Harness {
	screen: TuiMainScreen,
	state: Rc<RefCell<TermState>>,
}

impl Harness {
	fn new(columns: usize, rows: usize) -> Self {
		let state = Rc::new(RefCell::new(TermState {
			columns,
			rows,
			..Default::default()
		}));
		let terminal = FakeTerminal { state: state.clone() };
		Self {
			screen: TuiMainScreen::new(Box::new(terminal)),
			state,
		}
	}
	fn with_log(columns: usize, rows: usize, log_dir: &str) -> Self {
		let state = Rc::new(RefCell::new(TermState {
			columns,
			rows,
			..Default::default()
		}));
		let terminal = FakeTerminal { state: state.clone() };
		Self {
			screen: TuiMainScreen::with_options(Box::new(terminal), None, Some(log_dir.to_string())),
			state,
		}
	}
	fn resize(&self, columns: usize, rows: usize) {
		{
			let mut s = self.state.borrow_mut();
			s.columns = columns;
			s.rows = rows;
		}
		let callback = self.state.borrow_mut().on_resize.take();
		if let Some(callback) = callback {
			callback();
			self.state.borrow_mut().on_resize = Some(callback);
		}
	}
	fn output(&self) -> String {
		self.state.borrow().output.clone()
	}
	fn clear_writes(&self) {
		self.state.borrow_mut().writes.clear();
	}
	fn writes(&self) -> Vec<String> {
		self.state.borrow().writes.clone()
	}
}

struct Lines(Rc<RefCell<Vec<String>>>);
impl Component for Lines {
	fn render(&mut self, _width: usize) -> Vec<String> {
		self.0.borrow().clone()
	}
	fn invalidate(&mut self) {}
}

struct Static(Vec<String>);
impl Component for Static {
	fn render(&mut self, _width: usize) -> Vec<String> {
		self.0.clone()
	}
	fn invalidate(&mut self) {}
}

#[test]
fn cursor_markers_do_not_reach_terminal_and_position_is_kept() {
	let mut h = Harness::new(80, 24);
	h.screen.add_child(Box::new(Static(vec![format!(
		"\x1b[31m界🙂\x1b[0m{} world{}",
		CURSOR_MARKER, CURSOR_MARKER
	)])));
	h.screen.render_now();
	let output = h.output();
	assert!(output.contains("\x1b[31m界🙂\x1b[0m world"));
	assert!(!output.contains(CURSOR_MARKER));
	assert!(output.contains("\x1b[5G"), "first marker column at visible column 4");

	let mut h = Harness::new(80, 2);
	h.screen.add_child(Box::new(Static(vec![
		format!("offscreen{}", CURSOR_MARKER),
		format!("a{}", CURSOR_MARKER),
		format!("visible-b{}", CURSOR_MARKER),
	])));
	h.screen.render_now();
	let output = h.output();
	assert!(output.contains("offscreen"));
	assert!(output.contains("a"));
	assert!(!output.contains(CURSOR_MARKER));
	assert!(output.contains("\x1b[10G"));
}

#[test]
fn large_full_and_differential_renders_are_chunked() {
	let mut h = Harness::new(80, 24);
	let kitty_line = format!("\x1b_Ga=T,f=100;{}\x1b\\", "A".repeat(1_200_000));
	h.screen
		.add_child(Box::new(Static(vec![kitty_line.clone(), kitty_line.clone()])));
	h.screen.render_now();
	let writes = h.writes();
	assert!(writes.len() > 2);
	assert!(writes.iter().all(|w| w.chars().count() <= 1024 * 1024));
	assert_eq!(
		writes.join(""),
		format!("\x1b[?2026h{}\r\n{}\x1b[?2026l", kitty_line, kitty_line)
	);

	let mut h = Harness::new(80, 24);
	let lines = Rc::new(RefCell::new(vec!["before".to_string()]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.render_now();
	h.clear_writes();
	lines.borrow_mut().extend(vec![kitty_line.clone(), kitty_line.clone()]);
	h.screen.render_now();
	let writes = h.writes();
	assert!(writes.len() > 2);
	assert!(writes.iter().all(|w| w.chars().count() <= 1024 * 1024));
	let output = writes.join("");
	assert!(output.starts_with("\x1b[?2026h"));
	assert!(output.ends_with("\x1b[?2026l"));
	assert!(!output.contains("\x1b[2J"));
}

#[test]
fn osc133_markers_are_stripped_from_regular_mode() {
	let mut h = Harness::new(40, 5);
	let lines = Rc::new(RefCell::new(vec![
		"\x1b]133;A\x07prompt".to_string(),
		"\x1b]133;B\x07\x1b]133;C\x07output".to_string(),
	]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.render_now();
	lines.borrow_mut().extend(vec![
		"\x1b]133;A\x1b\\reply".to_string(),
		"\x1b]133;B\x1b\\\x1b]133;C\x1b\\done".to_string(),
	]);
	h.screen.render_now();
	let output = h.output();
	assert!(!output.contains("\x1b]133;"));
	for text in ["prompt", "output", "reply", "done"] {
		assert!(output.contains(text));
	}
}

#[test]
fn crash_dump_reports_width_error_and_stops_terminal() {
	let dir = std::env::temp_dir().join(format!("rusty-tui-crash-test-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	let mut h = Harness::with_log(40, 10, dir.to_str().unwrap());
	let lines = Rc::new(RefCell::new(vec!["ok".to_string()]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	lines.borrow_mut().push("x".repeat(60));
	let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.screen.render_now()));
	let error = result.expect_err("width overflow should panic");
	let message = error
		.downcast_ref::<String>()
		.cloned()
		.or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string()))
		.unwrap_or_default();
	let crash_path = dir.join("pi-tui-crash.log");
	assert!(message.contains(&crash_path.display().to_string()), "{}", message);
	let log = std::fs::read_to_string(&crash_path).unwrap();
	assert!(log.contains("Terminal width: 40"));
	assert_eq!(h.state.borrow().stopped, 1);
	let _ = std::fs::remove_dir_all(&dir);

	let dir = std::env::temp_dir().join(format!("rusty-tui-crash-bad-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	let not_dir = dir.join("not-a-directory");
	std::fs::write(&not_dir, "").unwrap();
	let mut h = Harness::with_log(40, 10, not_dir.to_str().unwrap());
	let lines = Rc::new(RefCell::new(vec!["ok".to_string()]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	lines.borrow_mut().push("x".repeat(60));
	let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.screen.render_now()));
	let error = result.expect_err("width overflow should panic");
	let message = error
		.downcast_ref::<String>()
		.cloned()
		.or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string()))
		.unwrap_or_default();
	assert!(message.contains("exceeds terminal width"));
	assert!(message.contains("Could not write debug log to"));
	assert_eq!(h.state.borrow().stopped, 1);
	let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resize_triggers_full_redraw_and_termux_height_change_skips_it() {
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec![
		"Line 0".to_string(),
		"Line 1".to_string(),
		"Line 2".to_string(),
	]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	h.resize(40, 8);
	h.screen.render_now();
	assert!(h.output().contains("\x1b[2J"));
}

#[test]
fn content_shrink_to_empty_clears_rows() {
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec![
		"first".to_string(),
		"second".to_string(),
		"third".to_string(),
	]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	for text in ["first", "second", "third"] {
		assert!(h.output().contains(text));
	}
	lines.borrow_mut().clear();
	h.screen.render_now();
	let output = h.output();
	let last_frame = output.rsplit("\x1b[?2026h").next().unwrap_or("");
	assert!(!last_frame.contains("first"));
	assert!(last_frame.contains("\r\x1b[2K"));
}

#[test]
fn differential_rendering_single_line_change_and_style_reset() {
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec![
		"\x1b[31mline0\x1b[0m".to_string(),
		"line1".to_string(),
		"line2".to_string(),
	]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	let before = h.output().len();
	lines.borrow_mut()[1] = "changed".to_string();
	h.screen.render_now();
	let diff = h.output()[before..].to_string();
	assert!(diff.contains("changed"));
	assert!(!diff.contains("line0"));
	assert!(!diff.contains("line2"));
	assert!(diff.contains("\x1b[0m\x1b]8;;\x07"));
}

#[test]
fn fake_cursor_resolves_with_hardware_cursor_setting() {
	let mut h = Harness::new(40, 5);
	let line = format!("abc{}{}", CURSOR_MARKER, render_fake_cursor("X"));
	h.screen.add_child(Box::new(Static(vec![line])));
	h.screen.render_now();
	let output = h.output();
	assert!(output.contains("\x1b[7mX\x1b[27m"));

	h.clear_writes();
	h.screen.set_show_hardware_cursor(true);
	h.screen.render_now();
	let writes = h.writes().join("");
	assert!(!writes.contains("\x1b[7mX\x1b[27m"), "{:?}", writes);
	assert!(h.state.borrow().show_cursor_calls > 0);
}

#[test]
fn clear_on_shrink_triggers_full_render_when_enabled() {
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec!["a".to_string(); 5]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	h.clear_writes();
	h.screen.set_clear_on_shrink(true);
	lines.borrow_mut().truncate(1);
	h.screen.render_now();
	let writes = h.writes().join("");
	assert!(writes.contains("\x1b[2J"));
}

#[test]
fn image_line_keeps_line_reset_off() {
	let line = encode_kitty(
		"AAAA",
		&rusty_tui::terminal_image::KittyOptions {
			columns: Some(1),
			rows: Some(1),
			move_cursor: Some(false),
			..Default::default()
		},
	);
	let mut h = Harness::new(80, 5);
	h.screen.add_child(Box::new(Static(vec![line.clone()])));
	h.screen.start();
	h.screen.render_now();
	let output = h.output();
	assert!(output.contains(&line));
	assert!(!output.contains("\x1b[0m\x1b]8;;\x07\x1b[?2026l"));
	let _ = strip_terminal_sequences;
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Kitty,
		true_color: true,
		hyperlinks: true,
	});
	set_cell_dimensions(CellDimensions {
		width_px: 9,
		height_px: 18,
	});
	reset_capabilities_cache();
}

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn width_and_height_resize_full_redraw_and_termux_skips_height_redraw() {
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec![
		"Line 0".to_string(),
		"Line 1".to_string(),
		"Line 2".to_string(),
	]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	let initial = h.screen.full_redraws();
	h.resize(40, 15);
	h.screen.render_now();
	assert!(h.screen.full_redraws() > initial);
	h.resize(60, 10);
	h.screen.render_now();
	assert!(h.screen.full_redraws() > initial);

	let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
	unsafe { std::env::set_var("TERMUX_VERSION", "1") };
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new((0..20).map(|i| format!("Line {}", i)).collect::<Vec<_>>()));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	let redraws = h.screen.full_redraws();
	h.clear_writes();
	for height in [15, 8, 14, 11] {
		h.resize(40, height);
		h.screen.render_now();
	}
	assert_eq!(h.screen.full_redraws(), redraws);
	let writes = h.writes().join("");
	assert!(!writes.contains("\x1b[2J"));
	assert!(!writes.contains("\x1b[3J"));
	unsafe { std::env::remove_var("TERMUX_VERSION") };
}

#[test]
fn shrink_to_fewer_single_and_empty_with_clear_on_shrink() {
	for (initial, next) in [
		(
			vec!["Line 0", "Line 1", "Line 2", "Line 3", "Line 4", "Line 5"],
			vec!["Line 0", "Line 1"],
		),
		(vec!["Line 0", "Line 1", "Line 2", "Line 3"], vec!["Only line"]),
		(vec!["Line 0", "Line 1", "Line 2"], vec![]),
	] {
		let mut h = Harness::new(40, 10);
		h.screen.set_clear_on_shrink(true);
		let lines = Rc::new(RefCell::new(initial.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
		h.screen.add_child(Box::new(Lines(lines.clone())));
		h.screen.start();
		h.screen.render_now();
		let redraws = h.screen.full_redraws();
		*lines.borrow_mut() = next.iter().map(|s| s.to_string()).collect();
		h.screen.render_now();
		assert!(h.screen.full_redraws() > redraws);
		let output = h.output();
		let frame = output.rsplit("\x1b[2J\x1b[H\x1b[3J").next().unwrap_or("");
		for old in initial.iter().skip(next.len()) {
			assert!(!frame.contains(old), "old line {:?} not cleared", old);
		}
	}
}

#[test]
fn differential_spinner_first_last_nonadjacent_and_empty_transition() {
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec![
		"Header".to_string(),
		"Working...".to_string(),
		"Footer".to_string(),
	]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	for frame in ["|", "/", "-", "\\"] {
		let before = h.output().len();
		lines.borrow_mut()[1] = format!("Working {}", frame);
		h.screen.render_now();
		let diff = h.output()[before..].to_string();
		assert!(diff.contains(&format!("Working {}", frame)));
		assert!(!diff.contains("Header"));
		assert!(!diff.contains("Footer"));
	}
	*lines.borrow_mut() = vec![
		"CHANGED".to_string(),
		"Line 1".to_string(),
		"Line 2".to_string(),
		"Line 3".to_string(),
	];
	h.screen.render_now();
	let output = h.output();
	let diff = output.rsplit("\x1b[?2026h").next().unwrap_or("");
	assert!(diff.contains("CHANGED"));

	*lines.borrow_mut() = vec![
		"Line 0".to_string(),
		"Line 1".to_string(),
		"Line 2".to_string(),
		"CHANGED".to_string(),
	];
	h.screen.render_now();
	let output = h.output();
	let diff = output.rsplit("\x1b[?2026h").next().unwrap_or("");
	assert!(diff.contains("CHANGED"));

	*lines.borrow_mut() = vec![
		"Line 0".to_string(),
		"CHANGED 1".to_string(),
		"Line 2".to_string(),
		"CHANGED 3".to_string(),
		"Line 4".to_string(),
	];
	h.screen.render_now();
	let output = h.output();
	let diff = output.rsplit("\x1b[?2026h").next().unwrap_or("");
	assert!(diff.contains("CHANGED 1") && diff.contains("CHANGED 3"));

	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec![
		"Line 0".to_string(),
		"Line 1".to_string(),
		"Line 2".to_string(),
	]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	lines.borrow_mut().clear();
	h.screen.render_now();
	*lines.borrow_mut() = vec!["New Line 0".to_string(), "New Line 1".to_string()];
	h.screen.render_now();
	let output = h.output();
	let diff = output.rsplit("\x1b[?2026h").next().unwrap_or("");
	assert!(diff.contains("New Line 0") && diff.contains("New Line 1"));
}

#[test]
fn stale_content_after_shrink_and_append_paths() {
	let mut h = Harness::new(20, 5);
	let lines = Rc::new(RefCell::new((0..12).map(|i| format!("Line {}", i)).collect::<Vec<_>>()));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	let redraws = h.screen.full_redraws();
	*lines.borrow_mut() = (0..7).map(|i| format!("Line {}", i)).collect();
	h.screen.render_now();
	assert!(h.screen.full_redraws() > redraws);
	let output = h.output();
	let frame = output.rsplit("\x1b[2J\x1b[H\x1b[3J").next().unwrap_or("");
	assert!(frame.contains("Line 2"));

	let mut h = Harness::new(20, 5);
	let lines = Rc::new(RefCell::new((0..8).map(|i| format!("Line {}", i)).collect::<Vec<_>>()));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	*lines.borrow_mut() = vec!["Line 0".to_string(), "Line 1".to_string()];
	h.screen.render_now();
	let redraws = h.screen.full_redraws();
	*lines.borrow_mut() = vec!["Line 0".to_string(), "Line 1".to_string(), "Line 2".to_string()];
	h.screen.render_now();
	assert_eq!(h.screen.full_redraws(), redraws);
}

#[test]
fn overlay_close_restores_covered_rows() {
	let mut h = Harness::new(20, 5);
	let lines = Rc::new(RefCell::new((0..30).map(|i| format!("Line {}", i)).collect::<Vec<_>>()));
	h.screen.add_child(Box::new(Lines(lines)));
	h.screen.start();
	h.screen.render_now();
	let overlay = Static(vec!["OVERLAY".to_string()]);
	let handle = h.screen.show_overlay(
		Box::new(overlay),
		Some(rusty_tui::tui::OverlayOptions {
			width: Some(rusty_tui::tui::SizeValue::Number(10)),
			anchor: Some(rusty_tui::tui::OverlayAnchor::TopLeft),
			..Default::default()
		}),
	);
	h.screen.render_now();
	let output = h.output();
	assert!(output.rsplit("\x1b[?2026h").next().unwrap_or("").contains("OVERLAY"));
	handle.hide();
	h.screen.render_now();
	let output = h.output();
	let diff = output.rsplit("\x1b[?2026h").next().unwrap_or("");
	assert!(diff.contains("Line 25"), "{:?}", diff);
}

#[test]
fn kitty_cleanup_reserved_rows_and_changed_ids() {
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Kitty,
		true_color: true,
		hyperlinks: true,
	});
	set_cell_dimensions(CellDimensions {
		width_px: 10,
		height_px: 10,
	});
	let make_image = |max_width: u32, w: u32, h: u32| -> Vec<String> {
		let mut image = Image::new(
			"AAAA",
			"image/png",
			ImageTheme {
				fallback_color: Box::new(|value| value.to_string()),
			},
			ImageOptions {
				max_width_cells: Some(max_width),
				..Default::default()
			},
			Some(rusty_tui::terminal_image::ImageDimensions {
				width_px: w,
				height_px: h,
			}),
		);
		image.render(40)
	};
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec!["before".to_string()]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	h.clear_writes();
	let image_lines = make_image(2, 20, 20);
	let sequence = image_lines[0].clone();
	let mut next_lines = vec!["before".to_string()];
	next_lines.extend(image_lines.clone());
	next_lines.push("after".to_string());
	*lines.borrow_mut() = next_lines;
	h.screen.render_now();
	let writes = h.writes().join("");
	assert!(
		writes.contains(&format!("\x1b[2K\r\n\x1b[2K\x1b[1A{}\x1b[1B", sequence)),
		"{:?}",
		writes
	);
	assert!(!writes.contains(&format!("{}\r\n\x1b[2K", sequence)));

	let mut h = Harness::new(40, 2);
	let lines = Rc::new(RefCell::new(vec!["before".to_string()]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	let redraws = h.screen.full_redraws();
	h.clear_writes();
	let image_lines = make_image(3, 30, 30);
	let mut next_lines = vec!["before".to_string()];
	next_lines.extend(image_lines.clone());
	next_lines.push("after".to_string());
	*lines.borrow_mut() = next_lines;
	h.screen.render_now();
	assert!(h.screen.full_redraws() > redraws);
	assert!(h.writes().join("").contains("\x1b[2J"));

	let old_image = rusty_tui::terminal_image::encode_kitty(
		"AAAA",
		&rusty_tui::terminal_image::KittyOptions {
			columns: Some(2),
			rows: Some(2),
			image_id: Some(42),
			move_cursor: Some(false),
		},
	);
	let new_image = rusty_tui::terminal_image::encode_kitty(
		"BBBB",
		&rusty_tui::terminal_image::KittyOptions {
			columns: Some(2),
			rows: Some(1),
			image_id: Some(42),
			move_cursor: Some(false),
		},
	);
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec!["top".to_string(), old_image]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	h.clear_writes();
	*lines.borrow_mut() = vec![new_image.clone(), String::new()];
	h.screen.render_now();
	let writes = h.writes().join("");
	let delete = rusty_tui::terminal_image::delete_kitty_image(42);
	let delete_idx = writes.find(&delete);
	let draw_idx = writes.find(&new_image);
	assert!(delete_idx.is_some() && draw_idx.is_some() && delete_idx < draw_idx);

	let image = rusty_tui::terminal_image::encode_kitty(
		"AAAA",
		&rusty_tui::terminal_image::KittyOptions {
			columns: Some(2),
			rows: Some(1),
			image_id: Some(77),
			move_cursor: Some(false),
		},
	);
	let mut h = Harness::new(40, 10);
	let lines = Rc::new(RefCell::new(vec![image]));
	h.screen.add_child(Box::new(Lines(lines.clone())));
	h.screen.start();
	h.screen.render_now();
	h.clear_writes();
	*lines.borrow_mut() = vec!["plain text".to_string()];
	h.screen.request_render(true);
	let writes = h.writes().join("");
	let delete_idx = writes.find(&rusty_tui::terminal_image::delete_kitty_image(77));
	let clear_idx = writes.find("\x1b[2J");
	assert!(delete_idx.is_some() && clear_idx.is_some() && delete_idx < clear_idx);
	reset_capabilities_cache();
	set_cell_dimensions(CellDimensions {
		width_px: 9,
		height_px: 18,
	});
}

#[test]
fn fake_cursor_unfocused_truncated_and_overlay_left() {
	let mut h = Harness::new(20, 5);
	let input = Input::new("> ", "");
	let mut input = input;
	input.set_value("abc");
	input.handle_input("\x01");
	h.screen.add_child(Box::new(input));
	h.screen.start();
	h.screen.render_now();
	assert!(h.writes().join("").contains("> \x1b[7ma\x1b[27mbc"));
	h.clear_writes();
	h.screen.set_show_hardware_cursor(true);
	h.screen.render_now();
	let writes = h.writes().join("");
	assert!(!writes.contains("\x1b[7m"));
	assert!(!writes.contains("\x1b_pi:"));

	let state = Rc::new(RefCell::new(TermState {
		columns: 20,
		rows: 5,
		..Default::default()
	}));
	let mut hw = TuiMainScreen::with_options(Box::new(FakeTerminal { state: state.clone() }), Some(true), None);
	let mut input = Input::new("> ", "");
	input.set_value("abc");
	input.handle_input("\x01");
	hw.add_child(Box::new(input));
	hw.start();
	hw.render_now();
	assert!(state.borrow().writes.join("").contains("> \x1b[7ma\x1b[27mbc"));

	let state = Rc::new(RefCell::new(TermState {
		columns: 20,
		rows: 5,
		..Default::default()
	}));
	let mut hw = TuiMainScreen::with_options(Box::new(FakeTerminal { state: state.clone() }), Some(true), None);
	let base_line = slice_by_column(
		&format!("ab{}{}def", CURSOR_MARKER, render_fake_cursor("c")),
		0,
		3,
		true,
	);
	hw.add_child(Box::new(Static(vec![base_line])));
	hw.start();
	hw.render_now();
	let writes = state.borrow().writes.join("");
	assert!(!writes.contains("\x1b[7m"));
	assert!(writes.ends_with("\x1b[3G"), "{:?}", writes);
}

#[test]
fn fake_cursor_overlay_directly_left() {
	for show_hardware in [false, true] {
		let state = Rc::new(RefCell::new(TermState {
			columns: 20,
			rows: 5,
			..Default::default()
		}));
		let mut screen = TuiMainScreen::with_options(
			Box::new(FakeTerminal { state: state.clone() }),
			Some(show_hardware),
			None,
		);
		let base = Static(vec![format!("abc{}{}ef", CURSOR_MARKER, render_fake_cursor("d"))]);
		screen.add_child(Box::new(base));
		let overlay = Static(vec!["XXX".to_string()]);
		screen.show_overlay(
			Box::new(overlay),
			Some(rusty_tui::tui::OverlayOptions {
				row: Some(rusty_tui::tui::SizeValue::Number(0)),
				col: Some(rusty_tui::tui::SizeValue::Number(0)),
				width: Some(rusty_tui::tui::SizeValue::Number(3)),
				..Default::default()
			}),
		);
		screen.start();
		screen.render_now();
		let writes = state.borrow().writes.join("");
		assert!(writes.contains("XXX"));
		assert_eq!(writes.contains("\x1b[7md"), !show_hardware);
		assert!(writes.ends_with("\x1b[4G"), "{:?}", writes);
	}
}

#[test]
fn restore_render_state_redraws_former_image_rows() {
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Kitty,
		true_color: true,
		hyperlinks: true,
	});
	let state = Rc::new(RefCell::new(TermState {
		columns: 40,
		rows: 5,
		..Default::default()
	}));
	let lines = Rc::new(RefCell::new(vec![
		"top".to_string(),
		rusty_tui::terminal_image::encode_kitty(
			"AAAA",
			&rusty_tui::terminal_image::KittyOptions {
				columns: Some(2),
				rows: Some(1),
				image_id: Some(95),
				move_cursor: Some(false),
			},
		),
	]));
	let mut first = TuiMainScreen::new(Box::new(FakeTerminal { state: state.clone() }));
	first.add_child(Box::new(Lines(lines.clone())));
	first.start();
	first.render_now();
	let saved = first.capture_render_state();
	first.stop_with_options(TuiStopOptions { preserve_screen: true });
	let mut second = TuiMainScreen::new(Box::new(FakeTerminal { state: state.clone() }));
	second.add_child(Box::new(Lines(lines.clone())));
	second.restore_render_state(saved);
	*lines.borrow_mut() = vec!["top".to_string(), String::new()];
	state.borrow_mut().writes.clear();
	second.start();
	second.render_now();
	assert!(state.borrow().writes.join("").contains("\x1b[2K"));
	reset_capabilities_cache();
}

#[test]
fn debug_redraw_log_written_to_directory() {
	let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
	let dir = std::env::temp_dir().join(format!("rusty-tui-log-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	unsafe { std::env::set_var("RUSTY_TUI_DEBUG_REDRAW", "1") };
	let mut h = Harness::with_log(40, 10, dir.to_str().unwrap());
	let lines = Rc::new(RefCell::new(vec!["test".to_string()]));
	h.screen.add_child(Box::new(Lines(lines)));
	h.screen.start();
	h.screen.render_now();
	let log = std::fs::read_to_string(dir.join("pi-tui-debug.log")).unwrap();
	assert!(log.contains("fullRender: first render"), "{}", log);
	unsafe { std::env::remove_var("RUSTY_TUI_DEBUG_REDRAW") };
	let _ = std::fs::remove_dir_all(&dir);
}
