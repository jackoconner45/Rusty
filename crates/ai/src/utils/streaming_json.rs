//! Port of `packages/ai/src/utils/streaming-json.ts`.
//!
//! Incremental, tolerant parsing of JSON text that arrives in pieces, such as streamed tool-call
//! arguments. `snapshot()` returns the value of the text read so far and never changes afterwards;
//! copies of the open path are paid for with append credit, exactly as in the reference.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use serde_json::{Map, Value};

use crate::types::{JsonObject, ToolCall};
use crate::utils::json_parse::parse_tool_call_arguments;

pub type JsonPath = Vec<PathSegment>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathSegment {
	Key(String),
	Index(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum JsonChange {
	Set { path: JsonPath, value: Value },
	Append { path: JsonPath, text: String },
}

#[derive(Clone, Debug, PartialEq)]
enum OpenChange {
	Set { path: JsonPath, value: Value },
	Append { path: JsonPath, text: String },
}

impl OpenChange {
	fn into_change(self) -> JsonChange {
		match self {
			OpenChange::Set { path, value } => JsonChange::Set { path, value },
			OpenChange::Append { path, text } => JsonChange::Append { path, text },
		}
	}
}

#[derive(Clone, Debug)]
enum Container {
	Object(Map<String, Value>),
	Array(Vec<Value>),
}

#[derive(Clone, Debug)]
enum Slot {
	Root,
	Member(String),
	Element(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
	Key,
	Colon,
	Value,
	Comma,
}

#[derive(Clone, Debug)]
struct Frame {
	container: Container,
	slot: Option<Slot>,
	path: Option<JsonPath>,
	reports_inside: bool,
	size: usize,
	key: Option<String>,
	phase: Phase,
}

#[derive(Clone, Debug)]
struct OpenString {
	target: StringTarget,
	slot: Option<Slot>,
	text: String,
	escape: String,
	path: Option<JsonPath>,
	change: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StringTarget {
	Key,
	Value,
}

// Changes are reported at most this deep, so a path costs O(1) to build.
const MAX_REPORTED_DEPTH: usize = 32;
// Copy credit per append and per appended character. The floor keeps small documents fresh.
const CREDIT_PER_APPEND: usize = 256;
const CREDIT_PER_CHARACTER: usize = 8;
// An unterminated number longer than this is not shown until it ends.
const MAX_PENDING_SCALAR_LENGTH: usize = 64;

const SIMPLE_ESCAPES: &[(char, char)] = &[
	('"', '"'),
	('\\', '\\'),
	('/', '/'),
	('b', '\u{0008}'),
	('f', '\u{000c}'),
	('n', '\n'),
	('r', '\r'),
	('t', '\t'),
];

/// Incremental, tolerant JSON parser; see the reference module comment for its rules and costs.
#[derive(Debug, Default)]
pub struct StreamingJsonParser {
	root: Option<Value>,
	done: bool,
	stack: Vec<Frame>,
	string: Option<OpenString>,
	scalar: String,
	scalar_slot: Option<Slot>,
	path_cost: usize,
	credit: usize,
	dirty: bool,
	snapshot: Option<Value>,
	changes: Vec<OpenChange>,
}

impl StreamingJsonParser {
	/// Read the next piece of text; returns the changes it made, in order.
	pub fn append(&mut self, text: &str) -> Vec<JsonChange> {
		self.credit += CREDIT_PER_APPEND + CREDIT_PER_CHARACTER * text.len();
		self.changes.clear();
		if let Some(open) = self.string.as_mut() {
			open.change = None;
		}
		let chars: Vec<char> = text.chars().collect();
		let mut index = 0;
		while index < chars.len() && !self.done {
			if self.string.is_some() {
				index = self.read_string(&chars, index);
			} else if !self.scalar.is_empty() {
				index = self.read_scalar(&chars, index);
			} else {
				self.structural(chars[index]);
				index += 1;
			}
		}
		std::mem::take(&mut self.changes)
			.into_iter()
			.map(OpenChange::into_change)
			.collect()
	}

	/// The value of the text read so far.
	pub fn snapshot(&mut self) -> Option<Value> {
		if !self.dirty {
			return self.snapshot.clone();
		}
		let pending = self.pending_scalar();
		let cost = self.path_cost + usize::from(pending.is_some());
		if cost > self.credit {
			return self.snapshot.clone();
		}
		self.credit -= cost;
		self.dirty = false;
		self.snapshot = self.copy_open_path(pending);
		self.snapshot.clone()
	}

	fn read_string(&mut self, chars: &[char], start: usize) -> usize {
		let mut run_start = start;
		let mut index = start;
		while index < chars.len() {
			let char = chars[index];
			let has_escape = self.string.as_ref().is_some_and(|open| !open.escape.is_empty());
			if has_escape && self.continue_escape(char) {
				index += 1;
				run_start = index;
				continue;
			}
			if char == '"' {
				if index > run_start {
					let text: String = chars[run_start..index].iter().collect();
					self.append_string(&text);
				}
				self.end_string();
				return index + 1;
			}
			if char == '\\' {
				if index > run_start {
					let text: String = chars[run_start..index].iter().collect();
					self.append_string(&text);
				}
				if let Some(open) = self.string.as_mut() {
					open.escape = String::from("\\");
				}
				run_start = index + 1;
			}
			index += 1;
		}
		if chars.len() > run_start {
			let text: String = chars[run_start..].iter().collect();
			self.append_string(&text);
		}
		chars.len()
	}

	fn read_scalar(&mut self, chars: &[char], start: usize) -> usize {
		let mut end = start;
		while end < chars.len() && !is_delimiter(chars[end]) {
			end += 1;
		}
		if end > start {
			self.scalar.extend(&chars[start..end]);
			if self.scalar_slot.is_some() {
				self.dirty = true;
			}
		}
		if end < chars.len() {
			self.end_scalar();
		}
		end
	}

	fn structural(&mut self, char: char) {
		match char {
			' ' | '\t' | '\n' | '\r' => {}
			'"' => self.start_string(),
			'{' => self.open_container(Container::Object(Map::new())),
			'[' => self.open_container(Container::Array(Vec::new())),
			'}' | ']' => self.close_container(),
			':' => {
				if let Some(frame) = self.stack.last_mut() {
					if matches!(frame.container, Container::Object(_)) && frame.phase == Phase::Colon {
						frame.phase = Phase::Value;
					}
				}
			}
			',' => {
				if let Some(frame) = self.stack.last_mut() {
					frame.phase = if matches!(frame.container, Container::Array(_)) {
						Phase::Value
					} else {
						Phase::Key
					};
				}
			}
			other => {
				self.scalar.clear();
				self.scalar.push(other);
				self.scalar_slot = self.value_slot();
				if self.scalar_slot.is_some() {
					self.dirty = true;
				}
			}
		}
	}

	fn value_slot(&self) -> Option<Slot> {
		let Some(frame) = self.stack.last() else {
			return if self.root.is_none() { Some(Slot::Root) } else { None };
		};
		if matches!(frame.container, Container::Array(_)) {
			let index = match &frame.container {
				Container::Array(values) => values.len(),
				Container::Object(_) => 0,
			};
			return Some(Slot::Element(index));
		}
		if (frame.phase == Phase::Value || frame.phase == Phase::Colon) && frame.key.is_some() {
			return Some(Slot::Member(frame.key.clone().unwrap_or_default()));
		}
		None
	}

	fn start_string(&mut self) {
		let is_key = self.stack.last().is_some_and(|frame| {
			matches!(frame.container, Container::Object(_)) && matches!(frame.phase, Phase::Key | Phase::Comma)
		});
		if is_key {
			self.string = Some(OpenString {
				target: StringTarget::Key,
				slot: None,
				text: String::new(),
				escape: String::new(),
				path: None,
				change: None,
			});
			return;
		}
		let slot = self.value_slot();
		let path = self.reported_path(&slot);
		self.string = Some(OpenString {
			target: StringTarget::Value,
			slot: slot.clone(),
			text: String::new(),
			escape: String::new(),
			path: path.clone(),
			change: None,
		});
		self.place(&slot, Value::String(String::new()));
		if let Some(path) = path {
			let index = self.report(OpenChange::Set {
				path,
				value: Value::String(String::new()),
			});
			if let Some(open) = self.string.as_mut() {
				open.change = Some(index);
			}
		}
	}

	fn reported_path(&self, slot: &Option<Slot>) -> Option<JsonPath> {
		let slot = slot.as_ref()?;
		match slot {
			Slot::Root => Some(Vec::new()),
			Slot::Member(key) => {
				let frame = self.stack.last()?;
				if !frame.reports_inside {
					return None;
				}
				let mut path = frame.path.clone()?;
				path.push(PathSegment::Key(key.clone()));
				Some(path)
			}
			Slot::Element(index) => {
				let frame = self.stack.last()?;
				if !frame.reports_inside {
					return None;
				}
				let mut path = frame.path.clone()?;
				path.push(PathSegment::Index(*index));
				Some(path)
			}
		}
	}

	fn report(&mut self, change: OpenChange) -> usize {
		self.changes.push(change);
		self.changes.len() - 1
	}

	fn continue_escape(&mut self, char: char) -> bool {
		let is_backslash = self.string.as_ref().is_some_and(|open| open.escape == "\\");
		if is_backslash {
			if let Some((_, decoded)) = SIMPLE_ESCAPES.iter().find(|(source, _)| *source == char) {
				if let Some(open) = self.string.as_mut() {
					open.escape.clear();
				}
				let text = decoded.to_string();
				self.append_string(&text);
				return true;
			}
			if char == 'u' {
				if let Some(open) = self.string.as_mut() {
					open.escape = String::from("\\u");
				}
				return true;
			}
			if let Some(open) = self.string.as_mut() {
				open.escape.clear();
			}
			self.append_string("\\");
			return false;
		}
		if char.is_ascii_hexdigit() {
			let complete = if let Some(open) = self.string.as_mut() {
				open.escape.push(char);
				open.escape.len() >= 6
			} else {
				false
			};
			if !complete {
				return true;
			}
			let literal = self.string.as_ref().map(|open| open.escape.clone()).unwrap_or_default();
			let decoded = u32::from_str_radix(&literal[2..], 16).ok().and_then(char::from_u32);
			if let Some(open) = self.string.as_mut() {
				open.escape.clear();
			}
			if let Some(decoded) = decoded {
				self.append_string(&decoded.to_string());
			}
			return true;
		}
		let literal = self.string.as_ref().map(|open| open.escape.clone()).unwrap_or_default();
		if let Some(open) = self.string.as_mut() {
			open.escape.clear();
		}
		self.append_string(&literal);
		false
	}

	fn append_string(&mut self, text: &str) {
		let (target, slot, path, change) = {
			let Some(open) = self.string.as_mut() else { return };
			open.text.push_str(text);
			(open.target, open.slot.clone(), open.path.clone(), open.change)
		};
		if target != StringTarget::Value {
			return;
		}
		let full = self.string.as_ref().map(|open| open.text.clone()).unwrap_or_default();
		self.place(&slot, Value::String(full.clone()));
		let Some(path) = path else { return };
		if let Some(index) = change {
			if index + 1 == self.changes.len() {
				match &mut self.changes[index] {
					OpenChange::Set { value, .. } => *value = Value::String(full),
					OpenChange::Append { text: existing, .. } => existing.push_str(text),
				}
				return;
			}
		}
		let index = self.report(OpenChange::Append {
			path,
			text: text.to_string(),
		});
		if let Some(open) = self.string.as_mut() {
			open.change = Some(index);
		}
	}

	fn end_string(&mut self) {
		let Some(open) = self.string.take() else { return };
		if open.target == StringTarget::Key {
			if let Some(frame) = self.stack.last_mut() {
				frame.key = Some(open.text);
				frame.phase = Phase::Colon;
			}
			return;
		}
		self.value_ended();
	}

	fn end_scalar(&mut self) {
		let token = std::mem::take(&mut self.scalar);
		let slot = self.scalar_slot.take();
		if let Some(value) = scalar_value(&token) {
			self.place(&slot, value.clone());
			if let Some(path) = self.reported_path(&slot) {
				self.report(OpenChange::Set { path, value });
			}
		}
		self.value_ended();
	}

	fn pending_scalar(&self) -> Option<(Slot, Value)> {
		let slot = self.scalar_slot.clone()?;
		if self.scalar.is_empty() || self.scalar.len() > MAX_PENDING_SCALAR_LENGTH {
			return None;
		}
		pending_scalar_value(&self.scalar).map(|value| (slot, value))
	}

	fn open_container(&mut self, container: Container) {
		let slot = self.value_slot();
		let path = self.reported_path(&slot);
		let initial = match &container {
			Container::Object(_) => Value::Object(Map::new()),
			Container::Array(_) => Value::Array(Vec::new()),
		};
		self.place(&slot, initial);
		let phase = if matches!(container, Container::Array(_)) {
			Phase::Value
		} else {
			Phase::Key
		};
		self.stack.push(Frame {
			container,
			slot,
			path: path.clone(),
			reports_inside: path.as_ref().is_some_and(|path| path.len() < MAX_REPORTED_DEPTH),
			size: 0,
			key: None,
			phase,
		});
		self.path_cost += 1;
		self.dirty = true;
		if let Some(path) = path {
			let empty = match self.stack.last().map(|frame| &frame.container) {
				Some(Container::Object(_)) | None => Value::Object(Map::new()),
				Some(Container::Array(_)) => Value::Array(Vec::new()),
			};
			self.report(OpenChange::Set { path, value: empty });
		}
	}

	fn close_container(&mut self) {
		let Some(frame) = self.stack.pop() else { return };
		self.path_cost -= frame.size + 1;
		self.dirty = true;
		let value = container_value(&frame.container);
		match &frame.slot {
			Some(Slot::Root) => self.root = Some(value),
			slot => self.place(slot, value),
		}
		if let Some(path) = frame.path.clone() {
			if !frame.reports_inside {
				let value = container_value(&frame.container);
				self.report(OpenChange::Set { path, value });
			}
		}
		self.value_ended();
	}

	fn value_ended(&mut self) {
		if self.stack.is_empty() {
			if self.root.is_some() {
				self.done = true;
			}
			return;
		}
		if let Some(frame) = self.stack.last_mut() {
			frame.phase = Phase::Comma;
		}
	}

	fn place(&mut self, slot: &Option<Slot>, value: Value) {
		let Some(slot) = slot else { return };
		self.dirty = true;
		match slot {
			Slot::Root => {
				self.root = Some(value);
			}
			Slot::Member(key) => {
				if let Some(frame) = self.stack.last_mut() {
					match &mut frame.container {
						Container::Object(members) => {
							if !members.contains_key(key) {
								frame.size += 1;
								self.path_cost += 1;
							}
							members.insert(key.clone(), value);
						}
						Container::Array(_) => {}
					}
				}
			}
			Slot::Element(index) => {
				if let Some(frame) = self.stack.last_mut() {
					if let Container::Array(elements) = &mut frame.container {
						if *index == elements.len() {
							frame.size += 1;
							self.path_cost += 1;
							elements.push(value);
						} else if let Some(existing) = elements.get_mut(*index) {
							*existing = value;
						}
					}
				}
			}
		}
	}

	fn copy_open_path(&self, pending: Option<(Slot, Value)>) -> Option<Value> {
		if self.stack.is_empty() {
			return match pending {
				Some((Slot::Root, value)) => Some(value),
				_ => self.root.clone(),
			};
		}
		let mut child: Option<Value> = None;
		let mut child_slot: Option<Slot> = None;
		for depth in (0..self.stack.len()).rev() {
			let frame = &self.stack[depth];
			let mut copy = frame.container.clone();
			if depth == self.stack.len() - 1 {
				if let Some((slot, value)) = &pending {
					set_slot(&mut copy, slot, value.clone());
				}
			}
			if let (Some(child_value), Some(slot)) = (&child, &child_slot) {
				set_slot(&mut copy, slot, child_value.clone());
			}
			child = Some(container_value(&copy));
			child_slot = frame.slot.clone();
		}
		match child_slot {
			Some(Slot::Root) => child,
			_ => self.root.clone(),
		}
	}
}

fn set_slot(container: &mut Container, slot: &Slot, value: Value) {
	match (container, slot) {
		(Container::Array(values), Slot::Element(index)) => {
			if *index < values.len() {
				values[*index] = value;
			} else if *index == values.len() {
				values.push(value);
			}
		}
		(Container::Object(members), Slot::Member(key)) => {
			members.insert(key.clone(), value);
		}
		_ => {}
	}
}

fn container_value(container: &Container) -> Value {
	match container {
		Container::Object(members) => Value::Object(members.clone()),
		Container::Array(values) => Value::Array(values.clone()),
	}
}

fn is_delimiter(char: char) -> bool {
	matches!(char, ' ' | '\t' | '\n' | '\r' | ',' | ':' | '{' | '}' | '[' | ']' | '"')
}

/// The value of a complete number or literal token; `None` for anything else.
fn scalar_value(token: &str) -> Option<Value> {
	match token {
		"true" => return Some(Value::Bool(true)),
		"false" => return Some(Value::Bool(false)),
		"null" => return Some(Value::Null),
		_ => {}
	}
	serde_json::from_str::<Value>(token)
		.ok()
		.filter(|value| value.is_number())
}

/// The value an unterminated number or literal token shows.
fn pending_scalar_value(token: &str) -> Option<Value> {
	for (literal, value) in [("true", true), ("false", false)] {
		if literal.starts_with(token) && token.len() <= literal.len() {
			return Some(Value::Bool(value));
		}
	}
	if "null".starts_with(token) {
		return Some(Value::Null);
	}
	if let Ok(value) = serde_json::from_str::<Value>(token) {
		if value.is_number() {
			return Some(value);
		}
	}
	// An exponent without digits shows the mantissa.
	let trimmed = token.trim_end_matches(['e', 'E', '+', '-']);
	if trimmed.len() < token.len() {
		if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
			if value.is_number() {
				return Some(value);
			}
		}
	}
	None
}

/// The arguments of one streaming tool call.
#[derive(Debug, Default)]
pub struct ToolCallArgumentsStream {
	text: String,
	parser: StreamingJsonParser,
	snapshot: Option<Value>,
	arguments: JsonObject,
}

impl ToolCallArgumentsStream {
	/// The raw argument text received so far.
	pub fn text(&self) -> &str {
		&self.text
	}

	/// Append a piece of argument text; returns the partial arguments.
	pub fn append(&mut self, delta: &str) -> JsonObject {
		self.text.push_str(delta);
		self.parser.append(delta);
		self.partial()
	}

	/// Take the provider's complete argument text.
	pub fn replace(&mut self, text: &str) -> (Option<String>, JsonObject) {
		if text.starts_with(&self.text) {
			let delta = text[self.text.len()..].to_string();
			let arguments = if delta.is_empty() {
				self.partial()
			} else {
				self.append(&delta)
			};
			return (Some(delta), arguments);
		}
		self.text.clear();
		self.parser = StreamingJsonParser::default();
		(None, self.append(text))
	}

	/// The final arguments: one full parse of the complete text.
	pub fn finish(&self) -> (JsonObject, Option<String>) {
		parse_tool_call_arguments(Some(&self.text))
	}

	fn partial(&mut self) -> JsonObject {
		let snapshot = self.parser.snapshot();
		if snapshot == self.snapshot {
			return self.arguments.clone();
		}
		self.snapshot = snapshot.clone();
		self.arguments = match snapshot {
			Some(Value::Object(map)) => map,
			_ => JsonObject::new(),
		};
		self.arguments.clone()
	}
}

/// Final arguments of a finished call, as a `ToolCall` content fragment.
pub fn finish_tool_call(stream: &ToolCallArgumentsStream, tool_call: &mut ToolCall) {
	let (arguments, error) = stream.finish();
	tool_call.arguments = arguments;
	tool_call.arguments_error = error;
}
