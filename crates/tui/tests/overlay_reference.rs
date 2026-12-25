//! Ported reference cases from `packages/tui/test/overlay-*.test.ts`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rusty_tui::terminal::Terminal;
use rusty_tui::tui::{Component, OverlayOptions, OverlayUnfocusOptions, composite_tui_line};
use rusty_tui::tui_main_screen::TuiMainScreen;
use rusty_tui::utils::{extract_segments, slice_by_column, strip_terminal_sequences, visible_width};

#[derive(Default)]
struct TermState {
	output: String,
	columns: usize,
	rows: usize,
	on_input: Option<Box<dyn FnMut(String)>>,
	on_resize: Option<Box<dyn Fn()>>,
	cursor_visible: bool,
}

struct FakeTerminal(Rc<RefCell<TermState>>);
impl Terminal for FakeTerminal {
	fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
		let mut s = self.0.borrow_mut();
		s.on_input = Some(on_input);
		s.on_resize = Some(on_resize);
	}
	fn stop(&mut self) {}
	fn restore_on_exit(&mut self, _before: &str, _after: &str) {}
	fn drain_input(&mut self) {}
	fn write(&mut self, data: &str) {
		self.0.borrow_mut().output.push_str(data);
	}
	fn columns(&self) -> usize {
		self.0.borrow().columns
	}
	fn rows(&self) -> usize {
		self.0.borrow().rows
	}
	fn kitty_protocol_active(&self) -> bool {
		false
	}
	fn move_by(&mut self, _lines: i32) {}
	fn hide_cursor(&mut self) {
		self.0.borrow_mut().cursor_visible = false;
	}
	fn show_cursor(&mut self) {
		self.0.borrow_mut().cursor_visible = true;
	}
	fn clear_line(&mut self) {}
	fn clear_from_cursor(&mut self) {}
	fn clear_screen(&mut self) {}
	fn set_title(&mut self, _title: &str) {}
	fn set_progress(&mut self, _active: bool) {}
	fn set_program_status(&mut self, _status: rusty_tui::program_status::ProgramStatus) {}
}

fn new_screen(columns: usize, rows: usize) -> (TuiMainScreen, Rc<RefCell<TermState>>) {
	let state = Rc::new(RefCell::new(TermState {
		columns,
		rows,
		cursor_visible: true,
		..Default::default()
	}));
	let terminal = FakeTerminal(state.clone());
	(TuiMainScreen::new(Box::new(terminal)), state)
}

fn last_frame(output: &str) -> Vec<String> {
	let frame = output.rsplit("\x1b[2J\x1b[H\x1b[3J").next().unwrap_or(output);
	let frame = frame.trim_start_matches("\x1b[?2026h");
	let frame = frame.trim_end_matches("\x1b[?2026l");
	frame
		.split("\r\n")
		.map(|line| strip_terminal_sequences(line).trim_end().to_string())
		.collect()
}

struct Static(Vec<String>);
impl Component for Static {
	fn render(&mut self, _width: usize) -> Vec<String> {
		self.0.clone()
	}
	fn invalidate(&mut self) {}
}

struct FocusableOverlay {
	focused: Rc<Cell<bool>>,
	inputs: Rc<RefCell<Vec<String>>>,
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
		self.focused.set(focused);
	}
	fn focused(&self) -> bool {
		self.focused.get()
	}
	fn handle_input(&mut self, data: &str) {
		self.inputs.borrow_mut().push(data.to_string());
	}
}

type OverlayParts = (Box<FocusableOverlay>, Rc<Cell<bool>>, Rc<RefCell<Vec<String>>>);

fn overlay(lines: &str) -> OverlayParts {
	let focused = Rc::new(Cell::new(false));
	let inputs = Rc::new(RefCell::new(Vec::new()));
	(
		Box::new(FocusableOverlay {
			focused: focused.clone(),
			inputs: inputs.clone(),
			lines: lines.split('\n').map(|s| s.to_string()).collect(),
		}),
		focused,
		inputs,
	)
}

fn render_full(screen: &mut TuiMainScreen, state: &Rc<RefCell<TermState>>) -> Vec<String> {
	screen.request_render(true);
	last_frame(&state.borrow().output)
}

#[test]
fn overlay_cjk_boundary_regression() {
	let segments = extract_segments("abcd让EFGH", 5, 9, 11, true);
	assert_eq!(segments.before, "abcd");
	assert_eq!(segments.before_width, 4);
	assert_eq!(visible_width(&segments.before), segments.before_width);
	assert_eq!(segments.after, "H");
	assert_eq!(segments.after_width, 1);

	let ascii = extract_segments("abcdG EFGH", 5, 9, 11, true);
	assert_eq!(ascii.before, "abcdG");
	assert_eq!(ascii.before_width, 5);
	assert_eq!(visible_width(&ascii.before), ascii.before_width);

	let out = composite_tui_line("abcd让EFGH", "│XX│", 5, 4, 20);
	let prefix = slice_by_column(&out, 0, 5, true);
	let overlay = slice_by_column(&out, 5, 4, true);
	assert!(!out.contains('让'));
	assert_eq!(visible_width(&out), 20);
	assert_eq!(visible_width(&prefix), 5);
	assert_eq!(visible_width(&overlay), 4);
	assert!(overlay.contains("│XX│"));

	let out = composite_tui_line("abcd让EFGH", "│XX│", 4, 4, 20);
	let overlay = slice_by_column(&out, 4, 4, true);
	assert!(!out.contains('让'));
	assert_eq!(visible_width(&out), 20);
	assert_eq!(visible_width(&overlay), 4);
	assert!(overlay.contains("│XX│"));
}

#[test]
fn overlay_renders_with_content_shorter_than_terminal() {
	let (mut screen, state) = new_screen(80, 24);
	screen.add_child(Box::new(Static(vec![
		"Line 1".to_string(),
		"Line 2".to_string(),
		"Line 3".to_string(),
	])));
	screen.show_overlay(
		Box::new(Static(vec![
			"OVERLAY_TOP".to_string(),
			"OVERLAY_MID".to_string(),
			"OVERLAY_BOT".to_string(),
		])),
		None,
	);
	screen.start();
	let frame = render_full(&mut screen, &state);
	let top = frame
		.iter()
		.position(|line| line.contains("OVERLAY_TOP"))
		.unwrap_or_else(|| panic!("overlay missing from frame: {:?}", frame));
	assert!(frame.iter().any(|line| line.contains("OVERLAY_MID")), "{:?}", frame);
	assert!(frame.iter().any(|line| line.contains("OVERLAY_BOT")), "{:?}", frame);
	assert!(
		(9..=11).contains(&top),
		"expected centered overlay, got row {}: {:?}",
		top,
		frame
	);
	screen.stop();
}

#[test]
fn non_capturing_preserves_focus_and_focus_unfocus_restores() {
	let (mut screen, state) = new_screen(80, 24);
	let (editor, editor_focus, editor_inputs) = overlay("EDITOR");
	screen.add_child(editor);
	screen.set_focus(Some(0));
	let (overlay_comp, overlay_focus, overlay_inputs) = overlay("OVERLAY");
	let handle = screen.show_overlay(
		overlay_comp,
		Some(OverlayOptions {
			non_capturing: Some(true),
			..Default::default()
		}),
	);
	screen.start();
	assert!(editor_focus.get());
	assert!(!overlay_focus.get());
	assert!(!handle.is_focused());
	handle.focus();
	assert!(overlay_focus.get());
	assert!(!editor_focus.get());
	assert!(handle.is_focused());
	handle.unfocus();
	assert!(editor_focus.get());
	assert!(!overlay_focus.get());
	assert!(!handle.is_focused());
	screen.handle_input("x");
	assert_eq!(&*editor_inputs.borrow(), &["x".to_string()]);
	handle.set_hidden(true);
	handle.set_hidden(false);
	assert!(editor_focus.get());
	assert!(!overlay_focus.get());
	handle.hide();
	assert!(editor_focus.get());
	let _ = render_full(&mut screen, &state);
	let _ = overlay_inputs;
}

#[test]
fn hide_focused_and_stacked_overlay_focus_restore() {
	let (mut screen, state) = new_screen(80, 24);
	let (editor, editor_focus, editor_inputs) = overlay("EDITOR");
	screen.add_child(editor);
	screen.set_focus(Some(0));
	let (parent, parent_focus, _parent_inputs) = overlay("PARENT");
	let parent_handle = screen.show_overlay(parent, None);
	let (child, child_focus, _child_inputs) = overlay("CHILD");
	let child_handle = screen.show_overlay(child, None);
	screen.start();
	assert!(child_focus.get());
	child_handle.hide();
	assert!(parent_focus.get());
	assert!(parent_handle.is_focused());
	parent_handle.hide();
	assert!(editor_focus.get());
	screen.handle_input("y");
	assert_eq!(&*editor_inputs.borrow(), &["y".to_string()]);
	let _ = render_full(&mut screen, &state);
}

#[test]
fn noop_focus_guards_and_hidden_overlay() {
	let (mut screen, _state) = new_screen(40, 8);
	let (editor, _editor_focus, editor_inputs) = overlay("EDITOR");
	screen.add_child(editor);
	screen.set_focus(Some(0));
	let (overlay_comp, overlay_focus, overlay_inputs) = overlay("OVERLAY");
	let handle = screen.show_overlay(
		overlay_comp,
		Some(OverlayOptions {
			non_capturing: Some(true),
			..Default::default()
		}),
	);
	screen.start();
	handle.set_hidden(true);
	handle.focus();
	assert!(!overlay_focus.get());
	assert!(!handle.is_focused());
	handle.set_hidden(false);
	handle.hide();
	handle.focus();
	assert!(!overlay_focus.get());
	handle.unfocus();
	assert!(editor_inputs.borrow().is_empty());
	screen.handle_input("z");
	assert_eq!(&*editor_inputs.borrow(), &["z".to_string()]);
	let _ = overlay_inputs;
}

#[test]
fn explicit_unfocus_target_and_null_target() {
	let (mut screen, _state) = new_screen(40, 8);
	let (editor, editor_focus, editor_inputs) = overlay("EDITOR");
	screen.add_child(editor);
	screen.set_focus(Some(0));
	let editor_id = screen.child_ids()[0];
	let (overlay1, focus1, inputs1) = overlay("ONE");
	let h1 = screen.show_overlay(overlay1, None);
	screen.show_overlay(
		Box::new(FocusableOverlay {
			focused: Rc::new(Cell::new(false)),
			inputs: Rc::new(RefCell::new(Vec::new())),
			lines: vec!["TWO".to_string()],
		}),
		None,
	);
	screen.start();
	assert!(!h1.is_focused());
	h1.focus();
	assert!(focus1.get());
	h1.unfocus_with_options(OverlayUnfocusOptions {
		target: Some(editor_id),
	});
	assert!(editor_focus.get());
	assert!(!focus1.get());
	screen.handle_input("q");
	assert_eq!(&*editor_inputs.borrow(), &["q".to_string()]);
	let _ = inputs1;

	// Explicit null unfocus clears focus and does not restore overlays.
	let (mut screen, _state) = new_screen(40, 8);
	let (editor, editor_focus, editor_inputs) = overlay("EDITOR");
	screen.add_child(editor);
	screen.set_focus(Some(0));
	let (overlay_comp, overlay_focus, _) = overlay("OVERLAY");
	let handle = screen.show_overlay(overlay_comp, None);
	screen.start();
	assert!(overlay_focus.get());
	handle.unfocus_with_options(OverlayUnfocusOptions { target: None });
	assert!(!overlay_focus.get());
	assert!(!editor_focus.get());
	screen.handle_input("k");
	assert!(editor_inputs.borrow().is_empty());
}

#[test]
fn hiding_non_capturing_top_keeps_focus_and_returns_cursor() {
	let (mut screen, state) = new_screen(80, 24);
	screen.add_child(Box::new(Static(Vec::new())));
	let (handle, _focus, _inputs) = {
		let (comp, focus, inputs) = overlay("OVERLAY");
		let handle = screen.show_overlay(comp, None);
		(handle, focus, inputs)
	};
	screen.start();
	screen.stop();
	handle.hide();
	assert!(state.borrow().cursor_visible);
}

#[test]
fn overlay_rendering_order_and_focus_bumps_top() {
	let (mut screen, state) = new_screen(80, 10);
	screen.add_child(Box::new(Static(Vec::new())));
	let (first, _first_focus, _) = overlay("FIRST");
	let first_handle = screen.show_overlay(
		first,
		Some(OverlayOptions {
			anchor: Some(rusty_tui::tui::OverlayAnchor::TopLeft),
			width: Some(rusty_tui::tui::SizeValue::Number(10)),
			..Default::default()
		}),
	);
	let (second, _second_focus, _) = overlay("SECOND");
	let _second_handle = screen.show_overlay(
		second,
		Some(OverlayOptions {
			anchor: Some(rusty_tui::tui::OverlayAnchor::TopLeft),
			width: Some(rusty_tui::tui::SizeValue::Number(10)),
			..Default::default()
		}),
	);
	screen.start();
	let lines = render_full(&mut screen, &state);
	assert!(lines[0].contains("SECOND"), "{:?}", lines[0]);
	first_handle.focus();
	let lines = render_full(&mut screen, &state);
	assert!(lines[0].contains("FIRST"), "{:?}", lines[0]);
}

#[test]
fn overlay_options_truncation_margins_and_offsets() {
	struct Wide;
	impl Component for Wide {
		fn render(&mut self, _width: usize) -> Vec<String> {
			vec!["X".repeat(100)]
		}
		fn invalidate(&mut self) {}
	}
	let (mut screen, state) = new_screen(80, 24);
	screen.add_child(Box::new(Static(Vec::new())));
	screen.show_overlay(
		Box::new(Wide),
		Some(OverlayOptions {
			width: Some(rusty_tui::tui::SizeValue::Number(20)),
			anchor: Some(rusty_tui::tui::OverlayAnchor::TopLeft),
			margin: Some(rusty_tui::tui::OverlayMarginSpec::Number(5)),
			offset_x: Some(3),
			offset_y: Some(2),
			..Default::default()
		}),
	);
	screen.start();
	let lines = render_full(&mut screen, &state);
	assert!(lines[0].is_empty());
	// row = margin 5 + offset 2; col = margin 5 + offset 3 = 8.
	assert!(lines[7].starts_with("        "), "{:?}", lines[7]);
	assert!(!lines[7].trim().is_empty());
	assert!(visible_width(&lines[7]) <= 80);

	let (mut screen, state) = new_screen(80, 24);
	screen.add_child(Box::new(Static(Vec::new())));
	screen.show_overlay(
		Box::new(Static(vec!["L1".to_string(), "L2".to_string(), "L3".to_string()])),
		Some(OverlayOptions {
			max_height: Some(rusty_tui::tui::SizeValue::Number(2)),
			..Default::default()
		}),
	);
	screen.start();
	let lines = render_full(&mut screen, &state);
	let text = lines.join("\n");
	assert!(text.contains("L1") && text.contains("L2"));
	assert!(!text.contains("L3"));
}

mod overlay_images {
	use super::*;
	use rusty_tui::terminal_image::{
		ImageLineExtent, ImageProtocol, Iterm2Options, KittyImageMetadata, KittyOptions, TerminalCapabilities,
		delete_kitty_image, encode_iterm2, encode_kitty, get_image_line_extent, register_kitty_image_metadata,
		reset_capabilities_cache, set_capabilities,
	};
	use rusty_tui::tui::{OverlayAnchor, SizeValue};
	use rusty_tui::tui_alt_screen::TuiAltScreen;
	use std::sync::Mutex;

	static IMAGE_LOCK: Mutex<()> = Mutex::new(());

	fn capture_terminal(columns: usize, rows: usize) -> (Rc<RefCell<TermState>>, FakeTerminal) {
		let state = Rc::new(RefCell::new(TermState {
			columns,
			rows,
			cursor_visible: true,
			..Default::default()
		}));
		let terminal = FakeTerminal(state.clone());
		(state, terminal)
	}

	fn panel() -> Static {
		Static(vec!["PANEL".to_string()])
	}

	fn clear_output(state: &Rc<RefCell<TermState>>) {
		state.borrow_mut().output.clear();
	}

	fn image_options(row: i64, col: i64, width: usize) -> OverlayOptions {
		OverlayOptions {
			row: Some(SizeValue::Number(row)),
			col: Some(SizeValue::Number(col)),
			width: Some(SizeValue::Number(width as i64)),
			anchor: Some(OverlayAnchor::TopLeft),
			..Default::default()
		}
	}

	#[test]
	fn reads_cells_covered_by_image_lines() {
		let kitty = format!(
			"  {}",
			encode_kitty(
				"AAAA",
				&KittyOptions {
					columns: Some(6),
					rows: Some(3),
					image_id: Some(11590),
					move_cursor: Some(false),
				}
			)
		);
		assert_eq!(
			get_image_line_extent(&kitty),
			Some(ImageLineExtent {
				first_row: 0,
				last_row: 2,
				start_col: 2,
				end_col: 8
			})
		);
		let iterm2 = format!(
			"\x1b[2A{}",
			encode_iterm2(
				"AAAA",
				&Iterm2Options {
					width: Some("5".to_string()),
					height: Some("auto".to_string()),
					..Default::default()
				}
			)
		);
		assert_eq!(
			get_image_line_extent(&iterm2),
			Some(ImageLineExtent {
				first_row: -2,
				last_row: 0,
				start_col: 0,
				end_col: 5
			})
		);
		let auto_width = encode_iterm2(
			"AAAA",
			&Iterm2Options {
				width: Some("50%".to_string()),
				height: Some("auto".to_string()),
				..Default::default()
			},
		);
		assert_eq!(get_image_line_extent(&auto_width).unwrap().end_col, usize::MAX);
		assert!(get_image_line_extent("plain text").is_none());
	}

	#[test]
	fn main_screen_deletes_covered_kitty_and_redraws_after_hide() {
		let _guard = IMAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});
		let image = encode_kitty(
			"AAAA",
			&KittyOptions {
				columns: Some(4),
				rows: Some(4),
				image_id: Some(11584),
				move_cursor: Some(false),
			},
		);
		let (_state, terminal) = capture_terminal(20, 6);
		let state = _state.clone();
		let mut tui = TuiMainScreen::new(Box::new(terminal));
		tui.add_child(Box::new(Static(vec![
			"top".to_string(),
			image.clone(),
			String::new(),
			String::new(),
			String::new(),
			"bottom".to_string(),
		])));
		tui.start();
		tui.request_render(true);

		clear_output(&state);
		let overlay = tui.show_overlay(Box::new(panel()), Some(image_options(3, 2, 8)));
		tui.request_render(false);
		let writes = state.borrow().output.clone();
		assert!(writes.contains(&delete_kitty_image(11584)), "{:?}", writes);
		assert!(!writes.contains("\x1b_Ga=T"), "{:?}", writes);
		assert!(writes.contains("PANEL"), "{:?}", writes);

		clear_output(&state);
		overlay.hide();
		tui.request_render(false);
		let writes = state.borrow().output.clone();
		assert!(writes.contains(&image), "{:?}", writes);
		tui.stop();
		reset_capabilities_cache();
	}

	#[test]
	fn main_screen_keeps_images_outside_overlay_and_beside_it() {
		let _guard = IMAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});
		let image = encode_kitty(
			"AAAA",
			&KittyOptions {
				columns: Some(4),
				rows: Some(2),
				image_id: Some(11585),
				move_cursor: Some(false),
			},
		);
		let (state, terminal) = capture_terminal(20, 6);
		let mut tui = TuiMainScreen::new(Box::new(terminal));
		tui.add_child(Box::new(Static(vec![
			image.clone(),
			String::new(),
			"text".to_string(),
			String::new(),
			String::new(),
			String::new(),
		])));
		tui.start();
		tui.request_render(true);
		clear_output(&state);
		tui.show_overlay(Box::new(panel()), Some(image_options(4, 0, 8)));
		tui.request_render(false);
		let writes = state.borrow().output.clone();
		assert!(!writes.contains(&delete_kitty_image(11585)), "{:?}", writes);
		assert!(writes.contains("PANEL"));
		tui.stop();
		reset_capabilities_cache();

		let image = encode_kitty(
			"AAAA",
			&KittyOptions {
				columns: Some(4),
				rows: Some(4),
				image_id: Some(11588),
				move_cursor: Some(false),
			},
		);
		let (state, terminal) = capture_terminal(20, 6);
		let mut tui = TuiMainScreen::new(Box::new(terminal));
		tui.add_child(Box::new(Static(vec![
			"top".to_string(),
			image.clone(),
			String::new(),
			String::new(),
			String::new(),
			"bottom".to_string(),
		])));
		tui.start();
		tui.request_render(true);
		clear_output(&state);
		tui.show_overlay(
			Box::new(Static(vec!["SIDE".to_string(); 6])),
			Some(image_options(0, 10, 8)),
		);
		tui.request_render(false);
		let writes = state.borrow().output.clone();
		assert!(
			writes.rfind(&image).unwrap_or(0) > writes.rfind(&delete_kitty_image(11588)).unwrap_or(0),
			"{:?}",
			writes
		);
		assert!(writes.contains("SIDE"));
		tui.stop();
		reset_capabilities_cache();
	}

	#[test]
	fn main_screen_hides_unknown_width_nested_and_iterm2_images() {
		let _guard = IMAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});
		let image = encode_kitty(
			"AAAA",
			&KittyOptions {
				rows: Some(2),
				image_id: Some(11589),
				move_cursor: Some(false),
				..Default::default()
			},
		);
		let (state, terminal) = capture_terminal(20, 6);
		let mut tui = TuiMainScreen::new(Box::new(terminal));
		tui.add_child(Box::new(Static(vec![
			"top".to_string(),
			image,
			String::new(),
			String::new(),
			String::new(),
			String::new(),
		])));
		tui.start();
		tui.request_render(true);
		clear_output(&state);
		tui.show_overlay(Box::new(panel()), Some(image_options(2, 15, 5)));
		tui.request_render(false);
		assert!(state.borrow().output.contains(&delete_kitty_image(11589)));
		tui.stop();
		reset_capabilities_cache();

		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});
		let image = encode_kitty(
			"AAAA",
			&KittyOptions {
				columns: Some(4),
				rows: Some(3),
				image_id: Some(11587),
				move_cursor: Some(false),
			},
		);
		let (state, terminal) = capture_terminal(20, 6);
		let mut tui = TuiMainScreen::new(Box::new(terminal));
		tui.add_child(Box::new(Static(vec![String::new(); 6])));
		tui.start();
		tui.request_render(true);
		tui.show_overlay(
			Box::new(Static(vec![image.clone(), String::new(), String::new()])),
			Some(image_options(0, 0, 10)),
		);
		tui.request_render(false);
		assert!(state.borrow().output.contains(&image));
		clear_output(&state);
		tui.show_overlay(Box::new(panel()), Some(image_options(2, 0, 8)));
		tui.request_render(false);
		let writes = state.borrow().output.clone();
		assert!(writes.contains(&delete_kitty_image(11587)), "{:?}", writes);
		assert!(writes.contains("PANEL"));
		tui.stop();
		reset_capabilities_cache();

		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Iterm2,
			true_color: true,
			hyperlinks: true,
		});
		let image = format!(
			"\x1b[2A{}",
			encode_iterm2(
				"AAAA",
				&Iterm2Options {
					width: Some("4".to_string()),
					height: Some("auto".to_string()),
					..Default::default()
				}
			)
		);
		let (state, terminal) = capture_terminal(20, 6);
		let mut tui = TuiMainScreen::new(Box::new(terminal));
		tui.add_child(Box::new(Static(vec![
			"top".to_string(),
			String::new(),
			String::new(),
			image.clone(),
			String::new(),
			"bottom".to_string(),
		])));
		tui.start();
		tui.request_render(true);
		clear_output(&state);
		let overlay = tui.show_overlay(Box::new(panel()), Some(image_options(1, 0, 8)));
		tui.request_render(false);
		let writes = state.borrow().output.clone();
		assert!(!writes.contains("\x1b]1337;File="), "{:?}", writes);
		assert!(writes.contains("PANEL"));
		clear_output(&state);
		overlay.hide();
		tui.request_render(false);
		assert!(state.borrow().output.contains(&image));
		tui.stop();
		reset_capabilities_cache();
	}

	#[test]
	fn alt_screen_keeps_beside_image_and_hides_covered_placement() {
		let _guard = IMAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});
		let image_id = 11591;
		let image = encode_kitty(
			"AAAA",
			&KittyOptions {
				columns: Some(4),
				rows: Some(3),
				image_id: Some(image_id),
				move_cursor: Some(false),
			},
		);
		register_kitty_image_metadata(KittyImageMetadata {
			image_id,
			columns: 4,
			rows: 3,
			width_px: 100,
			height_px: 100,
		});
		let (state, terminal) = capture_terminal(20, 6);
		let mut alt = TuiAltScreen::new(Box::new(terminal));
		alt.set_layout_root(Some(Box::new(Static(vec![
			"top".to_string(),
			image.clone(),
			String::new(),
			String::new(),
			"after".to_string(),
			String::new(),
		]))));
		alt.start();
		alt.request_render(true);
		clear_output(&state);
		alt.show_overlay(
			Box::new(Static(vec!["SIDE".to_string(); 4])),
			Some(image_options(1, 10, 8)),
		);
		alt.request_render(true);
		let writes = state.borrow().output.clone();
		assert!(writes.contains("Ga=p,q=2"), "{:?}", writes);
		assert!(writes.contains(&format!("i={}", image_id)));
		assert!(alt.get_screen_lines().iter().any(|l| l.contains("SIDE")));
		alt.stop();
		reset_capabilities_cache();
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});

		let image_id = 11586;
		let image = encode_kitty(
			"AAAA",
			&KittyOptions {
				columns: Some(4),
				rows: Some(3),
				image_id: Some(image_id),
				move_cursor: Some(false),
			},
		);
		register_kitty_image_metadata(KittyImageMetadata {
			image_id,
			columns: 4,
			rows: 3,
			width_px: 100,
			height_px: 100,
		});
		let (state, terminal) = capture_terminal(20, 6);
		let mut alt = TuiAltScreen::new(Box::new(terminal));
		alt.set_layout_root(Some(Box::new(Static(vec![
			"top".to_string(),
			image.clone(),
			String::new(),
			String::new(),
			"after".to_string(),
			String::new(),
		]))));
		alt.start();
		alt.request_render(true);
		clear_output(&state);
		let overlay = alt.show_overlay(Box::new(panel()), Some(image_options(2, 1, 8)));
		alt.request_render(true);
		let writes = state.borrow().output.clone();
		assert!(writes.contains("\x1b_Ga=d,d=a,q=2\x1b\\"), "{:?}", writes);
		assert!(!writes.contains(&format!("i={}", image_id)), "{:?}", writes);
		assert!(writes.contains("PANEL"));
		clear_output(&state);
		overlay.hide();
		alt.request_render(true);
		let writes = state.borrow().output.clone();
		assert!(writes.contains("\x1b_Ga=p,q=2"), "{:?}", writes);
		assert!(!writes.contains("\x1b_Ga=T"), "{:?}", writes);
		alt.stop();
		reset_capabilities_cache();
	}
}
