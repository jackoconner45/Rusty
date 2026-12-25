use rusty_tui::components::r#box::{BgFn, Box as TuiBox};
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::components::truncated_text::TruncatedText;
use rusty_tui::tui::{Component, Container, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};
use rusty_tui::utils::visible_width;
use std::cell::RefCell;
use std::rc::Rc;

fn wheel_at(y: i32, width: i32, height: i32) -> TuiMouseEvent {
	TuiMouseEvent {
		event_type: TuiMouseEventType::Wheel,
		button: TuiMouseButton::None,
		x: 0,
		y,
		screen_x: 0,
		screen_y: y,
		width,
		height,
		shift: false,
		alt: false,
		ctrl: false,
		wheel_delta: Some(1),
		click_count: None,
	}
}

fn trim_lines(lines: &[String]) -> Vec<String> {
	lines.iter().map(|l| l.trim_end().to_string()).collect()
}

#[derive(Clone)]
struct SharedText(Rc<RefCell<Text>>);

impl SharedText {
	fn new(text: &str) -> Self {
		Self(Rc::new(RefCell::new(Text::with_padding(text, 0, 0))))
	}
	fn set_text(&self, text: &str) {
		self.0.borrow_mut().set_text(text);
	}
}

impl Component for SharedText {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.0.borrow_mut().render(width)
	}
	fn invalidate(&mut self) {
		self.0.borrow_mut().invalidate();
	}
}

#[derive(Clone)]
struct SharedContainer(Rc<RefCell<Container>>);

impl SharedContainer {
	fn new() -> Self {
		Self(Rc::new(RefCell::new(Container::new())))
	}
	fn add_child(&self, child: Box<dyn Component>) {
		self.0.borrow_mut().add_child(child);
	}
	fn render(&self, width: usize) -> Vec<String> {
		self.0.borrow_mut().render(width)
	}
}

impl Component for SharedContainer {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.0.borrow_mut().render(width)
	}
	fn invalidate(&mut self) {
		self.0.borrow_mut().invalidate();
	}
}

struct Fixed {
	name: &'static str,
	lines: usize,
	hits: Rc<RefCell<Vec<&'static str>>>,
}

impl Component for Fixed {
	fn invalidate(&mut self) {}
	fn render(&mut self, _width: usize) -> Vec<String> {
		vec![self.name.to_string(); self.lines]
	}
	fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.hits.borrow_mut().push(self.name);
		Some(TuiMouseEventResult::handled())
	}
}

#[test]
fn container_reference_behavior() {
	let text = SharedText::new("hello");
	let mut inner = Container::new();
	inner.add_child(Box::new(text.clone()));
	inner.add_child(Box::new(Spacer::new(1.0)));
	let mut outer = Container::new();
	outer.add_child(Box::new(inner));
	let first = outer.render(20);
	assert_eq!(outer.render(20), first);
	text.set_text("changed");
	let changed = outer.render(20);
	assert_ne!(changed, first);
	assert_eq!(trim_lines(&changed), vec!["changed", ""]);
	assert_eq!(trim_lines(&first), vec!["hello", ""]);

	let mut container = Container::new();
	container.add_child(Box::new(Text::with_padding("a", 0, 0)));
	let first = container.render(20);
	container.add_child(Box::new(Text::with_padding("b", 0, 0)));
	assert_eq!(trim_lines(&container.render(20)), vec!["a", "b"]);
	assert_ne!(container.render(10), first);

	let text = SharedText::new("boxed");
	let mut boxed = TuiBox::new(1, 0);
	boxed.add_child(Box::new(text.clone()));
	let first = boxed.render(20);
	assert_eq!(boxed.render(20), first);
	text.set_text("next");
	assert_ne!(boxed.render(20), first);

	let head = SharedText::new("head");
	let tail = SharedText::new("tail");
	let mut container = Container::new();
	container.add_child(Box::new(head.clone()));
	container.add_child(Box::new(tail.clone()));
	container.render(20);
	tail.set_text("changed");
	assert_eq!(trim_lines(&container.render(20)), vec!["head", "changed"]);
	head.set_text("first\nsecond");
	assert_eq!(trim_lines(&container.render(20)), vec!["first", "second", "changed"]);

	let rows = |lines: f64| Spacer::new(lines).render(10).len();
	assert_eq!(
		vec![rows(0.0), rows(-1.0), rows(f64::NAN), rows(1.5), rows(2.0)],
		vec![0, 0, 0, 2, 2]
	);
	let mut spacer = Spacer::new(2.0);
	assert_eq!(spacer.render(10).len(), 2);
	assert_eq!(spacer.render(20).len(), 2);
	spacer.set_lines(3.0);
	assert_eq!(spacer.render(10).len(), 3);

	let calls = Rc::new(RefCell::new(0));
	let calls_clone = calls.clone();
	let bg: BgFn = Box::new(move |text| {
		*calls_clone.borrow_mut() += 1;
		format!("[{}]", text)
	});
	let mut boxed = TuiBox::new(1, 0);
	boxed.set_bg_fn(Some(bg));
	boxed.add_child(Box::new(Text::with_padding("boxed", 0, 0)));
	let first = boxed.render(20);
	let calls_after_first = *calls.borrow();
	assert_eq!(boxed.render(20), first);
	assert_eq!(*calls.borrow(), calls_after_first);

	let color = Rc::new(RefCell::new("red"));
	let color_clone = color.clone();
	let bg: BgFn = Box::new(move |text| format!("<{}>{}", color_clone.borrow(), text));
	let mut boxed = TuiBox::new(0, 0);
	boxed.set_bg_fn(Some(bg));
	boxed.add_child(Box::new(Text::with_padding("x", 0, 0)));
	assert!(boxed.render(10)[0].starts_with("<red>"));
	*color.borrow_mut() = "blue";
	assert!(boxed.render(10)[0].starts_with("<red>"));
	boxed.invalidate();
	assert!(boxed.render(10)[0].starts_with("<blue>"));
	*color.borrow_mut() = "yellow";
	let color_clone = color.clone();
	let bg2: BgFn = Box::new(move |text| format!("<{}>{}", color_clone.borrow(), text));
	boxed.set_bg_fn(Some(bg2));
	assert!(boxed.render(10)[0].starts_with("<yellow>"));
	boxed.set_bg_fn(Some(Box::new(|text| format!("<green>{}", text))));
	assert!(boxed.render(10)[0].starts_with("<green>"));

	let message = SharedText::new("message");
	let chat = SharedContainer::new();
	chat.add_child(Box::new(message.clone()));
	let document = SharedContainer::new();
	document.add_child(Box::new(Text::with_padding("header", 0, 0)));
	document.add_child(Box::new(chat.clone()));
	let first = document.render(20);
	message.set_text("changed");
	let changed = document.render(20);
	assert_eq!(trim_lines(&first), vec!["header", "message"]);
	assert_eq!(trim_lines(&changed), vec!["header", "changed"]);
	assert_eq!(trim_lines(&chat.render(20)), vec!["changed"]);

	let chat = SharedContainer::new();
	chat.add_child(Box::new(Text::with_padding("message", 0, 0)));
	let document = SharedContainer::new();
	document.add_child(Box::new(chat.clone()));
	document.add_child(Box::new(Spacer::new(1.0)));
	let first = document.render(20);
	assert_eq!(document.render(20), first);
	chat.add_child(Box::new(Text::with_padding("next", 0, 0)));
	assert_eq!(trim_lines(&document.render(20)), vec!["message", "next", ""]);

	let hits = Rc::new(RefCell::new(Vec::new()));
	let mut inner = Container::new();
	inner.add_child(Box::new(Fixed {
		name: "a",
		lines: 1,
		hits: hits.clone(),
	}));
	inner.add_child(Box::new(Fixed {
		name: "b",
		lines: 1,
		hits: hits.clone(),
	}));
	let mut outer = Container::new();
	outer.add_child(Box::new(Fixed {
		name: "top",
		lines: 1,
		hits: hits.clone(),
	}));
	outer.add_child(Box::new(inner));
	outer.render(20);
	outer.handle_mouse(&wheel_at(2, 20, 3));
	outer.handle_mouse(&wheel_at(0, 20, 3));
	assert_eq!(*hits.borrow(), vec!["b", "top"]);

	let hits = Rc::new(RefCell::new(Vec::new()));
	let mut container = Container::new();
	container.add_child(Box::new(Fixed {
		name: "first",
		lines: 2,
		hits: hits.clone(),
	}));
	container.add_child(Box::new(Fixed {
		name: "second",
		lines: 1,
		hits: hits.clone(),
	}));
	container.render(20);
	container.handle_mouse(&wheel_at(2, 20, 3));
	container.handle_mouse(&wheel_at(1, 20, 3));
	assert_eq!(*hits.borrow(), vec!["second", "first"]);
}

#[test]
fn text_reference_behavior() {
	let mut text = Text::with_padding("hello world", 0, 0);
	let lines = text.render(5);
	text.set_text("hello world");
	assert_eq!(text.render(5), lines);
}

#[test]
fn truncated_text_reference_behavior() {
	let mut text = TruncatedText::with_padding("Hello world", 1, 0);
	let lines = text.render(50);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 50);

	let mut text = TruncatedText::with_padding("Hello", 0, 2);
	let lines = text.render(40);
	assert_eq!(lines.len(), 5);
	for line in &lines {
		assert_eq!(visible_width(line), 40);
	}

	let long = "This is a very long piece of text that will definitely exceed the available width";
	let mut text = TruncatedText::with_padding(long, 1, 0);
	let lines = text.render(30);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 30);
	let stripped = strip_sgr(&lines[0]);
	assert!(stripped.contains("..."), "{:?}", stripped);

	let styled = "\x1b[31mHello\x1b[39m \x1b[34mworld\x1b[39m";
	let mut text = TruncatedText::with_padding(styled, 1, 0);
	let lines = text.render(40);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 40);
	assert!(lines[0].contains("\x1b["));

	let styled = format!(
		"\x1b[31m{}\x1b[39m",
		"This is a very long red text that will be truncated"
	);
	let mut text = TruncatedText::with_padding(styled, 1, 0);
	let lines = text.render(20);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 20);
	assert!(lines[0].contains("\x1b[0m..."), "{:?}", lines[0]);

	let mut text = TruncatedText::with_padding("Hello world", 1, 0);
	let lines = text.render(30);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 30);
	assert!(!strip_sgr(&lines[0]).contains("..."));

	let mut text = TruncatedText::with_padding("", 1, 0);
	let lines = text.render(30);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 30);

	let mut text = TruncatedText::with_padding("First line\nSecond line\nThird line", 1, 0);
	let lines = text.render(40);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 40);
	let stripped = strip_sgr(&lines[0]).trim().to_string();
	assert!(stripped.contains("First line"));
	assert!(!stripped.contains("Second line"));
	assert!(!stripped.contains("Third line"));

	let long = "This is a very long first line that needs truncation\nSecond line";
	let mut text = TruncatedText::with_padding(long, 1, 0);
	let lines = text.render(25);
	assert_eq!(lines.len(), 1);
	assert_eq!(visible_width(&lines[0]), 25);
	let stripped = strip_sgr(&lines[0]);
	assert!(stripped.contains("..."));
	assert!(!stripped.contains("Second line"));
}

fn strip_sgr(s: &str) -> String {
	let mut out = String::new();
	let mut rest = s;
	while let Some(pos) = rest.find("\x1b[") {
		out.push_str(&rest[..pos]);
		rest = &rest[pos + 2..];
		if let Some(end) = rest.find(|c: char| c.is_ascii_alphabetic()) {
			rest = &rest[end + 1..];
		} else {
			break;
		}
	}
	out.push_str(rest);
	out
}
