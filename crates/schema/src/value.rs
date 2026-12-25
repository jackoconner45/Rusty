//! The runtime value model: JSON values plus the three extensions pi's validator handles that never pass through
//! JSON (`bytes`, `bigint`, `undefined`, as TypeBox's `Type.Uint8Array`/`Type.BigInt`/`Type.Undefined`).
//!
//! JavaScript distinguishes these from every JSON value; Rust's `serde_json::Value` cannot, so values are checked
//! through this enum. Objects keep insertion order, as JavaScript objects do, so error messages that list values
//! match the reference byte for byte.

use std::fmt;

use indexmap::IndexMap;
use serde_json::{Map as JsonMap, Number as JsonNumber, Value as JsonValue};

pub type Object = IndexMap<String, Value>;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
	#[default]
	Undefined,
	Null,
	Bool(bool),
	Number(f64),
	BigInt(i128),
	String(String),
	Array(Vec<Value>),
	Object(Object),
	Bytes(Vec<u8>),
}

impl Value {
	pub fn object() -> Object {
		Object::new()
	}

	pub fn as_object(&self) -> Option<&Object> {
		match self {
			Value::Object(object) => Some(object),
			_ => None,
		}
	}

	pub fn as_object_mut(&mut self) -> Option<&mut Object> {
		match self {
			Value::Object(object) => Some(object),
			_ => None,
		}
	}

	pub fn as_array(&self) -> Option<&Vec<Value>> {
		match self {
			Value::Array(array) => Some(array),
			_ => None,
		}
	}

	pub fn as_str(&self) -> Option<&str> {
		match self {
			Value::String(string) => Some(string),
			_ => None,
		}
	}

	pub fn get(&self, key: &str) -> Option<&Value> {
		self.as_object().and_then(|object| object.get(key))
	}

	pub fn has(&self, key: &str) -> bool {
		self.as_object().is_some_and(|object| object.contains_key(key))
	}

	/// Whether `v` is a JSON object: not null, an array or bytes.
	pub fn is_object(&self) -> bool {
		matches!(self, Value::Object(_))
	}

	pub fn is_array(&self) -> bool {
		matches!(self, Value::Array(_))
	}

	pub fn is_bytes(&self) -> bool {
		matches!(self, Value::Bytes(_))
	}

	pub fn is_string(&self) -> bool {
		matches!(self, Value::String(_))
	}

	/// A finite number, as TypeBox's `number` type is.
	pub fn is_number(&self) -> bool {
		matches!(self, Value::Number(n) if n.is_finite())
	}

	pub fn is_integer(&self) -> bool {
		matches!(self, Value::Number(n) if n.fract() == 0.0)
	}

	/// The name of the type as error messages and `typeof` use it.
	pub fn type_name(&self) -> &'static str {
		match self {
			Value::Null => "null",
			Value::Bool(_) => "boolean",
			Value::Number(n) if n.fract() == 0.0 => "integer",
			Value::Number(n) if !n.is_finite() => {
				if n.is_nan() {
					"NaN"
				} else if n.is_sign_positive() {
					"Infinity"
				} else {
					"-Infinity"
				}
			}
			Value::Number(_) => "number",
			Value::BigInt(_) => "bigint",
			Value::String(_) => "string",
			Value::Array(_) => "array",
			Value::Object(_) => "object",
			Value::Bytes(_) => "bytes",
			Value::Undefined => "undefined",
		}
	}

	/// The value as JSON, for messages and for values that leave the validator. The extensions have no JSON form:
	/// `undefined` becomes null, a bigint its number and bytes their byte array.
	pub fn to_json(&self) -> JsonValue {
		match self {
			Value::Undefined | Value::Null => JsonValue::Null,
			Value::Bool(b) => JsonValue::Bool(*b),
			Value::Number(n) => JsonNumber::from_f64(*n).map_or(JsonValue::Null, JsonValue::Number),
			Value::BigInt(n) => JsonNumber::from_f64(*n as f64).map_or(JsonValue::Null, JsonValue::Number),
			Value::String(s) => JsonValue::String(s.clone()),
			Value::Array(items) => JsonValue::Array(items.iter().map(Value::to_json).collect()),
			Value::Object(object) => {
				let mut map = JsonMap::new();
				for (key, value) in object {
					map.insert(key.clone(), value.to_json());
				}
				JsonValue::Object(map)
			}
			Value::Bytes(bytes) => JsonValue::Array(bytes.iter().map(|b| JsonValue::Number((*b).into())).collect()),
		}
	}

	/// The compact JSON text of the value, as `JSON.stringify` writes it.
	pub fn json_text(&self) -> String {
		let mut out = String::new();
		write_json(self, &mut out);
		out
	}
}

impl Value {
	/// A value read from a schema keyword: `type: "bigint"` gives integer `const`/`enum`/bound JSON numbers the
	/// bigint type they stand for, since JSON has no bigint literal.
	pub fn from_schema(value: &JsonValue, schema_type: Option<&str>) -> Self {
		if schema_type == Some("bigint") {
			if let Some(number) = value.as_i64() {
				return Value::BigInt(number as i128);
			}
			if let Some(number) = value.as_u64() {
				return Value::BigInt(number as i128);
			}
		}
		Value::from(value)
	}
}

impl From<&JsonValue> for Value {
	fn from(value: &JsonValue) -> Self {
		match value {
			JsonValue::Null => Value::Null,
			JsonValue::Bool(b) => Value::Bool(*b),
			JsonValue::Number(n) => Value::Number(n.as_f64().unwrap_or(f64::NAN)),
			JsonValue::String(s) => Value::String(s.clone()),
			JsonValue::Array(items) => Value::Array(items.iter().map(Value::from).collect()),
			JsonValue::Object(map) => {
				let mut object = Object::new();
				for (key, value) in map {
					object.insert(key.clone(), Value::from(value));
				}
				Value::Object(object)
			}
		}
	}
}

impl From<JsonValue> for Value {
	fn from(value: JsonValue) -> Self {
		Value::from(&value)
	}
}

impl From<&str> for Value {
	fn from(value: &str) -> Self {
		Value::String(value.to_owned())
	}
}

impl From<String> for Value {
	fn from(value: String) -> Self {
		Value::String(value)
	}
}

impl From<bool> for Value {
	fn from(value: bool) -> Self {
		Value::Bool(value)
	}
}

impl From<f64> for Value {
	fn from(value: f64) -> Self {
		Value::Number(value)
	}
}

impl From<i64> for Value {
	fn from(value: i64) -> Self {
		Value::Number(value as f64)
	}
}

impl From<usize> for Value {
	fn from(value: usize) -> Self {
		Value::Number(value as f64)
	}
}

impl From<i128> for Value {
	fn from(value: i128) -> Self {
		Value::BigInt(value)
	}
}

impl From<Vec<Value>> for Value {
	fn from(value: Vec<Value>) -> Self {
		Value::Array(value)
	}
}

impl From<Object> for Value {
	fn from(value: Object) -> Self {
		Value::Object(value)
	}
}

fn write_json(value: &Value, out: &mut String) {
	match value {
		Value::Undefined | Value::Null => out.push_str("null"),
		Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
		Value::Number(n) => out.push_str(&js_number_string(*n)),
		Value::BigInt(n) => out.push_str(&n.to_string()),
		Value::String(s) => write_json_string(s, out),
		Value::Array(items) => {
			out.push('[');
			for (i, item) in items.iter().enumerate() {
				if i > 0 {
					out.push(',');
				}
				write_json(item, out);
			}
			out.push(']');
		}
		Value::Object(object) => {
			out.push('{');
			for (i, (key, value)) in object.iter().enumerate() {
				if i > 0 {
					out.push(',');
				}
				write_json_string(key, out);
				out.push(':');
				write_json(value, out);
			}
			out.push('}');
		}
		Value::Bytes(bytes) => {
			out.push('[');
			for (i, byte) in bytes.iter().enumerate() {
				if i > 0 {
					out.push(',');
				}
				out.push_str(&byte.to_string());
			}
			out.push(']');
		}
	}
}

fn write_json_string(s: &str, out: &mut String) {
	out.push('"');
	for c in s.chars() {
		match c {
			'"' => out.push_str("\\\""),
			'\\' => out.push_str("\\\\"),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			'\u{08}' => out.push_str("\\b"),
			'\u{0c}' => out.push_str("\\f"),
			c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
			c => out.push(c),
		}
	}
	out.push('"');
}

/// A number as JavaScript's `Number#toString` writes it, which `JSON.stringify` uses.
pub fn js_number_string(x: f64) -> String {
	if x.is_nan() {
		return "NaN".to_owned();
	}
	if x.is_infinite() {
		return if x.is_sign_positive() { "Infinity" } else { "-Infinity" }.to_owned();
	}
	if x == 0.0 {
		return "0".to_owned();
	}
	let abs = x.abs();
	if abs >= 1e21 || abs < 1e-6 {
		let formatted = format!("{x:e}");
		if let Some((mantissa, exponent)) = formatted.split_once('e') {
			let exponent: i32 = exponent.parse().unwrap_or(0);
			let sign = if exponent < 0 { '-' } else { '+' };
			return format!("{mantissa}e{sign}{}", exponent.abs());
		}
		return formatted;
	}
	if x.fract() == 0.0 && abs < 1e21 {
		return format!("{}", x as i128);
	}
	format!("{x}")
}

impl fmt::Display for Value {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.json_text())
	}
}
