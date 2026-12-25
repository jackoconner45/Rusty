//! Ported reference cases from `packages/tui/test/layout.test.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::h_stack::HStack;
use rusty_tui::components::scroll_view::{
	ScrollView, ScrollViewOptions, ScrollViewScrollToOptions, ScrollViewScrollbar,
};
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::stack::{Basis, StackAlign, StackEntry, StackEntryOptions, StackOptions};
use rusty_tui::components::text::Text;
use rusty_tui::components::v_stack::VStack;
use rusty_tui::layout::render_layout_frame;
use rusty_tui::terminal_image::{KittyImageMetadata, KittyOptions, encode_kitty, register_kitty_image_metadata};
use rusty_tui::tui::{Component, Container};
use rusty_tui::utils::strip_terminal_sequences;

fn visible_lines(lines: &[String]) -> Vec<String> {
	lines
		.iter()
		.map(|line| strip_terminal_sequences(line).trim_end().to_string())
		.collect()
}

fn vstack(entries: Vec<StackEntry>, gap: usize) -> VStack {
	VStack::from_entries(
		entries,
		StackOptions {
			gap,
			align: StackAlign::Stretch,
		},
	)
}

fn entry(component: Box<dyn Component>, options: StackEntryOptions) -> StackEntry {
	StackEntry::with_options(component, options)
}

fn opts(basis: Basis, grow: f64, shrink: f64, min_size: f64) -> StackEntryOptions {
	StackEntryOptions {
		basis,
		grow,
		shrink,
		min_size,
		..Default::default()
	}
}

struct Lines {
	lines: Rc<RefCell<Vec<String>>>,
	render_count: Rc<RefCell<usize>>,
}

impl Component for Lines {
	fn render(&mut self, _width: usize) -> Vec<String> {
		*self.render_count.borrow_mut() += 1;
		self.lines.borrow().clone()
	}
	fn invalidate(&mut self) {}
}

#[test]
fn vertical_grow_shrink_min_size_and_gaps() {
	let mut stack = vstack(
		vec![
			entry(
				Box::new(Text::with_padding("top", 0, 0)),
				opts(Basis::Fixed(1.0), 0.0, 0.0, 0.0),
			),
			entry(
				Box::new(Text::with_padding("body", 0, 0)),
				opts(Basis::Fixed(0.0), 1.0, 1.0, 0.0),
			),
		],
		0,
	);
	let frame = render_layout_frame(&mut stack, 10, 4, Rc::new(|| {}), None);
	let heights: Vec<i64> = frame.root.children.iter().map(|c| c.rect.height).collect();
	assert_eq!(heights, vec![1, 3]);
	assert_eq!(visible_lines(&frame.lines), vec!["top", "body", "", ""]);

	let mut stack = vstack(
		vec![
			entry(
				Box::new(Text::with_padding("a1\na2\na3", 0, 0)),
				StackEntryOptions {
					shrink: 1.0,
					min_size: 1.0,
					..Default::default()
				},
			),
			entry(
				Box::new(Text::with_padding("b1\nb2\nb3", 0, 0)),
				StackEntryOptions {
					shrink: 0.0,
					..Default::default()
				},
			),
		],
		0,
	);
	let frame = render_layout_frame(&mut stack, 10, 4, Rc::new(|| {}), None);
	let heights: Vec<i64> = frame.root.children.iter().map(|c| c.rect.height).collect();
	assert_eq!(heights, vec![1, 3]);
	assert_eq!(visible_lines(&frame.lines), vec!["a1", "b1", "b2", "b3"]);

	let dock = vstack(
		vec![
			entry(
				Box::new(Text::with_padding("top1\ntop2\ntop3", 0, 0)),
				StackEntryOptions::default(),
			),
			entry(
				Box::new(Text::with_padding("selector", 0, 0)),
				StackEntryOptions {
					min_size: 3.0,
					..Default::default()
				},
			),
			entry(
				Box::new(Text::with_padding("below", 0, 0)),
				StackEntryOptions::default(),
			),
			entry(
				Box::new(Text::with_padding("footer", 0, 0)),
				StackEntryOptions {
					min_size: 1.0,
					..Default::default()
				},
			),
		],
		0,
	);
	let mut root = vstack(
		vec![
			entry(
				Box::new(Text::with_padding("body", 0, 0)),
				opts(Basis::Fixed(0.0), 1.0, 1.0, 1.0),
			),
			entry(Box::new(dock), opts(Basis::Auto, 0.0, 1.0, 1.0)),
		],
		0,
	);
	let frame = render_layout_frame(&mut root, 10, 9, Rc::new(|| {}), None);
	assert_eq!(
		visible_lines(&frame.lines),
		vec!["body", "top1", "top2", "top3", "selector", "", "", "below", "footer"]
	);

	let mut hidden_stack = vstack(
		vec![
			entry(Box::new(Text::with_padding("one", 0, 0)), StackEntryOptions::default()),
			entry(
				Box::new(Text::with_padding("hidden", 0, 0)),
				StackEntryOptions {
					visible: Some(Box::new(|_| false)),
					..Default::default()
				},
			),
			entry(Box::new(Text::with_padding("two", 0, 0)), StackEntryOptions::default()),
		],
		1,
	);
	assert_eq!(visible_lines(&hidden_stack.render(10)), vec!["one", "", "two"]);
}

#[test]
fn reuses_frame_output_widths_and_fixed_basis_measurement() {
	let widths = Rc::new(RefCell::new(Vec::<usize>::new()));
	struct WidthRecorder(Rc<RefCell<Vec<usize>>>);
	impl Component for WidthRecorder {
		fn render(&mut self, width: usize) -> Vec<String> {
			self.0.borrow_mut().push(width);
			vec!["line".to_string()]
		}
		fn invalidate(&mut self) {}
	}
	let mut component = WidthRecorder(widths.clone());
	let first = render_layout_frame(&mut component, 10, 2, Rc::new(|| {}), None);
	let reused = render_layout_frame(&mut component, 10, 2, Rc::new(|| {}), Some(&first.render_cache));
	assert_eq!(*widths.borrow(), vec![10]);
	let narrower = render_layout_frame(&mut component, 8, 2, Rc::new(|| {}), Some(&reused.render_cache));
	assert_eq!(*widths.borrow(), vec![10, 8]);
	assert_eq!(narrower.render_cache.len(), 1);
	render_layout_frame(&mut component, 10, 2, Rc::new(|| {}), Some(&narrower.render_cache));
	assert_eq!(*widths.borrow(), vec![10, 8, 10]);

	let lines = Rc::new(RefCell::new(vec![
		"one".to_string(),
		"two".to_string(),
		"three".to_string(),
	]));
	let renders = Rc::new(RefCell::new(0));
	let transcript = ScrollView::new(
		Box::new(Lines {
			lines,
			render_count: renders.clone(),
		}),
		ScrollViewOptions::default(),
	);
	let mut root = vstack(
		vec![
			entry(Box::new(transcript), opts(Basis::Fixed(0.0), 1.0, 1.0, 0.0)),
			entry(
				Box::new(Text::with_padding("dock", 0, 0)),
				opts(Basis::Auto, 0.0, 1.0, 0.0),
			),
		],
		0,
	);
	render_layout_frame(&mut root, 10, 3, Rc::new(|| {}), None);
	assert_eq!(*renders.borrow(), 1);
}

#[test]
fn crops_kitty_image_at_scroll_lower_boundary() {
	let image_id = 124;
	let image_line = encode_kitty(
		"AAAA",
		&KittyOptions {
			columns: Some(2),
			rows: Some(3),
			image_id: Some(image_id),
			move_cursor: Some(false),
		},
	);
	register_kitty_image_metadata(KittyImageMetadata {
		image_id,
		columns: 2,
		rows: 3,
		width_px: 100,
		height_px: 100,
	});
	let lines = Rc::new(RefCell::new(vec![
		"one".to_string(),
		"two".to_string(),
		image_line,
		String::new(),
		String::new(),
	]));
	let transcript = ScrollView::new(
		Box::new(Lines {
			lines,
			render_count: Rc::new(RefCell::new(0)),
		}),
		ScrollViewOptions::default(),
	);
	let mut root = vstack(
		vec![
			entry(Box::new(transcript), opts(Basis::Fixed(0.0), 1.0, 1.0, 0.0)),
			entry(
				Box::new(Text::with_padding("dock", 0, 0)),
				opts(Basis::Auto, 0.0, 1.0, 0.0),
			),
		],
		0,
	);
	let frame = render_layout_frame(&mut root, 20, 4, Rc::new(|| {}), None);
	assert!(frame.lines[2].contains("y=0,h=34,r=1"), "{:?}", frame.lines[2]);
}

#[test]
fn horizontal_allocations_and_zero_width_children() {
	let mut stack = HStack::from_entries(
		vec![
			entry(
				Box::new(Text::with_padding("left", 0, 0)),
				opts(Basis::Fixed(6.0), 0.0, 0.0, 0.0),
			),
			entry(
				Box::new(Text::with_padding("right", 0, 0)),
				opts(Basis::Fixed(6.0), 0.0, 0.0, 0.0),
			),
		],
		StackOptions::default(),
	);
	let frame = render_layout_frame(&mut stack, 12, 1, Rc::new(|| {}), None);
	assert_eq!(visible_lines(&frame.lines), vec!["left  right"]);

	let mut stack = HStack::from_entries(
		vec![
			entry(
				Box::new(Text::with_padding("hidden", 0, 0)),
				opts(Basis::Fixed(0.0), 0.0, 0.0, 0.0),
			),
			entry(
				Box::new(Text::with_padding("shown", 0, 0)),
				opts(Basis::Fixed(0.0), 1.0, 1.0, 0.0),
			),
		],
		StackOptions {
			gap: 0,
			align: StackAlign::Start,
		},
	);
	let frame = render_layout_frame(&mut stack, 5, 1, Rc::new(|| {}), None);
	assert_eq!(visible_lines(&frame.lines), vec!["shown"]);
}

#[test]
fn scroll_view_anchor_top_message_cases() {
	let words = "one two three four five six seven eight nine ten";
	let messages: Vec<String> = (1..=10).map(|index| format!("message {} {}", index, words)).collect();
	let mut document = Container::new();
	for message in &messages {
		document.add_child(Box::new(Text::with_padding(message.clone(), 0, 0)));
	}
	let mut scroll = ScrollView::new(
		Box::new(document),
		ScrollViewOptions {
			follow: rusty_tui::components::scroll_view::ScrollViewFollow::End,
			primary: true,
			..Default::default()
		},
	);
	let top_line = |scroll: &mut ScrollView, width: usize| -> String {
		let frame = render_layout_frame(scroll, width, 4, Rc::new(|| {}), None);
		strip_terminal_sequences(&frame.lines[0]).trim_end().to_string()
	};
	let row_of = |messages: &[String], width: usize, index: usize| -> i64 {
		messages[..index]
			.iter()
			.map(|m| Text::with_padding(m.clone(), 0, 0).render(width).len() as i64)
			.sum()
	};
	let _ = top_line(&mut scroll, 30);
	let target_row = row_of(&messages, 30, 3);
	scroll.scroll_to(target_row, ScrollViewScrollToOptions::default());
	assert_eq!(scroll.scroll_top(), target_row, "target_row={}", target_row);
	assert_eq!(top_line(&mut scroll, 30), "message 4 one two three four");
	assert_eq!(top_line(&mut scroll, 15), "message 4 one");
	assert_eq!(
		top_line(&mut scroll, 60),
		"message 4 one two three four five six seven eight nine ten"
	);
	assert!(!scroll.is_following_end());
	top_line(&mut scroll, 15);
	scroll.scroll_to(row_of(&messages, 15, 2) + 2, ScrollViewScrollToOptions::default());
	assert_eq!(top_line(&mut scroll, 15), "five six seven");
	assert_eq!(top_line(&mut scroll, 30), "five six seven eight nine ten");
	assert_eq!(top_line(&mut scroll, 15), "five six seven");

	struct Ruled;
	impl Component for Ruled {
		fn render(&mut self, width: usize) -> Vec<String> {
			let mut out = vec!["─".repeat(width)];
			out.extend(Text::with_padding("one two three four five six seven eight nine ten", 0, 0).render(width));
			out
		}
		fn invalidate(&mut self) {}
	}
	let mut ruled_document = Container::new();
	ruled_document.add_child(Box::new(Ruled));
	for index in 0..6 {
		ruled_document.add_child(Box::new(Text::with_padding(
			format!("message {} {}", index + 2, words),
			0,
			0,
		)));
	}
	let mut ruled_scroll = ScrollView::new(
		Box::new(ruled_document),
		ScrollViewOptions {
			follow: rusty_tui::components::scroll_view::ScrollViewFollow::End,
			primary: true,
			..Default::default()
		},
	);
	let top_line_ruled = |scroll: &mut ScrollView, width: usize| -> String {
		let frame = render_layout_frame(scroll, width, 4, Rc::new(|| {}), None);
		strip_terminal_sequences(&frame.lines[0]).trim_end().to_string()
	};
	top_line_ruled(&mut ruled_scroll, 15);
	ruled_scroll.scroll_to(2, ScrollViewScrollToOptions::default());
	assert_eq!(top_line_ruled(&mut ruled_scroll, 15), "four five six");
	assert_eq!(top_line_ruled(&mut ruled_scroll, 30), "one two three four five six");
}

#[test]
fn scroll_geometry_follow_and_nested_views() {
	let mut scroll = ScrollView::new(
		Box::new(Text::with_padding("1\n2\n3\n4\n5\n6", 0, 0)),
		ScrollViewOptions {
			follow: rusty_tui::components::scroll_view::ScrollViewFollow::End,
			primary: true,
			..Default::default()
		},
	);
	render_layout_frame(&mut scroll, 10, 3, Rc::new(|| {}), None);
	assert_eq!(scroll.scroll_top(), 3);
	assert!(scroll.is_following_end());
	assert_eq!(scroll.scroll_by(-2), 0);
	assert_eq!(scroll.scroll_top(), 1);
	assert!(!scroll.is_following_end());
	assert_eq!(scroll.scroll_by(-3), -2);
	assert_eq!(scroll.scroll_top(), 0);
	assert_eq!(scroll.scroll_by(10), 7);
	assert_eq!(scroll.scroll_top(), 3);
	assert!(scroll.is_following_end());

	let inner = ScrollView::new(
		Box::new(Text::with_padding("1\n2\n3\n4\n5\n6", 0, 0)),
		ScrollViewOptions::default(),
	);
	let mut outer = ScrollView::new(
		Box::new(vstack(
			vec![
				entry(Box::new(inner), opts(Basis::Fixed(2.0), 0.0, 1.0, 0.0)),
				entry(Box::new(Text::with_padding("tail", 0, 0)), StackEntryOptions::default()),
			],
			0,
		)),
		ScrollViewOptions::default(),
	);
	render_layout_frame(&mut outer, 10, 2, Rc::new(|| {}), None);
	assert_eq!(outer.scroll_by(10), 9);
	assert_eq!(outer.scroll_top(), 1);

	let text = Text::with_padding("one", 0, 0);
	let mut root = vstack(vec![entry(Box::new(text), StackEntryOptions::default())], 0);
	let first = render_layout_frame(&mut root, 10, 4, Rc::new(|| {}), None);
	assert_eq!(first.root.children[0].lines.as_ref().unwrap().len(), 1);
}

#[test]
fn scrollbar_geometry_styles_and_runtime_reservation() {
	let source_lines = [
		"abcd界", "abcde2", "abcde3", "abcde4", "abcde5", "abcde6", "abcde7", "abcde8",
	];
	let content_background = "\x1b[42m";
	let track_color = "\x1b[38;5;2m";
	let thumb_color = "\x1b[38;5;1m";
	let mut content = Text::with_padding(source_lines.join("\n"), 0, 0);
	let bg_capture = content_background.to_string();
	content.set_custom_bg_fn(Some(Box::new(move |text| format!("{}{}\x1b[49m", bg_capture, text))));
	let mut scroll = ScrollView::new(
		Box::new(content),
		ScrollViewOptions {
			scrollbar: ScrollViewScrollbar::Auto,
			scrollbar_track_style: Some(Box::new({
				let color = track_color.to_string();
				move |text| format!("{}{}\x1b[39m", color, text)
			})),
			scrollbar_thumb_style: Some(Box::new({
				let color = thumb_color.to_string();
				move |text| format!("{}{}\x1b[39m", color, text)
			})),
			scrollbar_hide_delay_ms: Some(10),
			..Default::default()
		},
	);
	let mut frame = render_layout_frame(&mut scroll, 6, 4, Rc::new(|| {}), None);
	assert_eq!(visible_lines(&frame.lines)[..4], source_lines[..4]);
	scroll.scroll_by(2);
	frame = render_layout_frame(&mut scroll, 6, 4, Rc::new(|| {}), None);
	let visible = visible_lines(&frame.lines);
	assert_eq!(visible, vec!["abcde│", "abcde┃", "abcde┃", "abcde│"]);
	assert_eq!(
		frame.lines.iter().map(|l| l.contains(track_color)).collect::<Vec<_>>(),
		vec![true, false, false, true]
	);
	assert_eq!(
		frame.lines.iter().map(|l| l.contains(thumb_color)).collect::<Vec<_>>(),
		vec![false, true, true, false]
	);
	scroll.set_scrollbar_active(true);
	frame = render_layout_frame(&mut scroll, 6, 4, Rc::new(|| {}), None);
	assert_eq!(
		visible_lines(&frame.lines),
		vec!["abcde│", "abcde█", "abcde█", "abcde│"]
	);
	scroll.set_scrollbar_active(false);
	scroll.handle_scrollbar_hide_timeout();
	frame = render_layout_frame(&mut scroll, 6, 4, Rc::new(|| {}), None);
	assert_eq!(visible_lines(&frame.lines), source_lines[2..6].to_vec());
	scroll.scroll_to_end();
	frame = render_layout_frame(&mut scroll, 6, 4, Rc::new(|| {}), None);
	assert_eq!(
		visible_lines(&frame.lines),
		vec!["abcde│", "abcde│", "abcde┃", "abcde┃"]
	);
	scroll.scroll_to_start();
	frame = render_layout_frame(&mut scroll, 6, 4, Rc::new(|| {}), None);
	assert_eq!(visible_lines(&frame.lines)[0], "abcd ┃");

	let mut fitting = ScrollView::new(
		Box::new(Text::with_padding("1\n2", 0, 0)),
		ScrollViewOptions {
			scrollbar: ScrollViewScrollbar::Auto,
			..Default::default()
		},
	);
	render_layout_frame(&mut fitting, 6, 4, Rc::new(|| {}), None);
	fitting.scroll_by(1);
	let frame = render_layout_frame(&mut fitting, 6, 4, Rc::new(|| {}), None);
	assert!(
		visible_lines(&frame.lines)
			.iter()
			.all(|l| !l.contains('│') && !l.contains('┃'))
	);

	let mut always_fitting = ScrollView::new(
		Box::new(Text::with_padding("1\n2", 0, 0)),
		ScrollViewOptions {
			scrollbar: ScrollViewScrollbar::Always,
			..Default::default()
		},
	);
	let frame = render_layout_frame(&mut always_fitting, 6, 4, Rc::new(|| {}), None);
	assert_eq!(frame.root.children[0].rect.width, 5);
	assert!(visible_lines(&frame.lines).iter().all(|l| l.ends_with('┃')));

	let runtime = ScrollView::new(
		Box::new(Text::with_padding("123456", 0, 0)),
		ScrollViewOptions {
			scrollbar: ScrollViewScrollbar::Always,
			..Default::default()
		},
	);
	let mut stack = HStack::from_entries(
		vec![entry(Box::new(runtime), StackEntryOptions::default())],
		StackOptions {
			gap: 0,
			align: StackAlign::Start,
		},
	);
	let frame = render_layout_frame(&mut stack, 6, 2, Rc::new(|| {}), None);
	assert_eq!(visible_lines(&frame.lines), vec!["12345┃", "6    ┃"]);
	let _ = StackAlign::Start;
	let _ = Spacer::new(1.0);
	let _ = ScrollViewScrollToOptions::default();
	let _ = ScrollViewScrollbar::Hidden;
}
