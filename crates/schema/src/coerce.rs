//! Coercion: turns a loosely typed value (a model's tool call arguments, form input, query strings) into the value a
//! schema most likely meant, before it is checked. Only validators compiled with coercion have it; the check path
//! never runs it.
//!
//! Three passes, in this order:
//! 1. Optional nulls: a `null` in an optional property whose schema rejects null is dropped, as if omitted.
//! 2. Conversion rules ported from TypeBox 1.3.27's `Value.Convert`, keyed on JSON Schema structure.
//! 3. Primitive coercion by `type`, as in Ajv's `coerceTypes`.
//!
//! Every pass is copy-on-write: an object or array is copied only when one of its members changes.

use std::cell::RefCell;

use serde_json::{Map, Value as JsonValue};

use crate::checks::{compare_numeric, is_multiple, strict_equals, type_check};
use crate::compiler::Compiler;
use crate::resolver::is_schema_object;
use crate::shared::shared_regex;
use crate::types::JsonSchema;
use crate::value::{Object, Value, js_number_string};

/// Coerces values for one compiled schema.
pub struct Coercer {
	compiler: Compiler,
	schema: JsonSchema,
	/// The (schema node, value) pairs conversion is re-entering, as a stack. Only a `$ref` or wrapping a single
	/// value into an array pushes; a pair already on the stack leaves the value unchanged.
	entered: RefCell<Vec<(String, String)>>,
}

impl Coercer {
	pub fn new(compiler: Compiler, schema: JsonSchema) -> Self {
		Coercer {
			compiler,
			schema,
			entered: RefCell::new(Vec::new()),
		}
	}

	/// `value` coerced: a copy along the changed paths only, or `value` itself when nothing changes.
	pub fn coerce(&self, value: &Value) -> Value {
		let base = self.compiler.resolver().root_base.clone();
		let without_nulls = self.drop_optional_nulls(value, &self.schema, &base);
		let converted = self.convert_only(&without_nulls);
		self.coerce_types(&converted, &self.schema, &base)
	}

	/// Pass 2 alone, as TypeBox's `Value.Convert`.
	pub fn convert_only(&self, value: &Value) -> Value {
		let base = self.compiler.resolver().root_base.clone();
		self.entered.borrow_mut().clear();
		self.convert(&self.schema, &base, value)
	}

	fn base_of(&self, node: &JsonValue, base: &str) -> String {
		if is_schema_object(node) {
			self.compiler.resolver().base_for(node, base)
		} else {
			base.to_owned()
		}
	}

	/// `node` converted for `value` at a re-entry point: unchanged when that pair is already being converted.
	fn reenter(&self, node: &JsonValue, base: &str, value: &Value) -> Value {
		let node_key = self
			.compiler
			.resolver()
			.key_of(node)
			.map(str::to_owned)
			.unwrap_or_else(|| format!("ptr:{}", crate::resolver::pointer_of(node)));
		let value_key = value.json_text();
		{
			let entered = self.entered.borrow();
			if entered
				.iter()
				.any(|(node_id, value_id)| node_id == &node_key && value_id == &value_key)
			{
				return value.clone();
			}
		}
		self.entered.borrow_mut().push((node_key, value_key));
		let result = self.convert(node, base, value);
		self.entered.borrow_mut().pop();
		result
	}

	/// Whether `value` passes the schema `node`; `None` when `node` cannot be compiled.
	fn passes(&self, node: &JsonValue, base: &str, value: &Value) -> Option<bool> {
		self.compiler.check(node, base).ok().map(|check| check(value))
	}

	// -------------------------------------------------------------------------------------------------------------
	// Pass 1: optional nulls
	// -------------------------------------------------------------------------------------------------------------

	fn drop_optional_nulls(&self, value: &Value, schema: &JsonValue, base: &str) -> Value {
		if !is_schema_object(schema) {
			return value.clone();
		}
		let b = self.base_of(schema, base);
		if let Value::Array(items) = value {
			let mapped: Vec<Value> = items
				.iter()
				.enumerate()
				.map(|(i, item)| match item_schema_at(schema, i) {
					Some(item_schema) => self.drop_optional_nulls(item, item_schema, &b),
					None => item.clone(),
				})
				.collect();
			return Value::Array(mapped);
		}
		let Value::Object(object) = value else {
			return value.clone();
		};
		let properties = schema
			.get("properties")
			.and_then(JsonValue::as_object)
			.cloned()
			.unwrap_or_default();
		let patterns: Vec<(String, JsonValue)> = schema
			.get("patternProperties")
			.and_then(JsonValue::as_object)
			.map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
			.unwrap_or_default();
		let additional = schema
			.get("additionalProperties")
			.filter(|value| is_schema_object(value))
			.cloned();
		if patterns.is_empty() && additional.is_none() && !schema.get("properties").is_some_and(JsonValue::is_object) {
			return value.clone();
		}
		let required: Vec<String> = schema
			.get("required")
			.and_then(JsonValue::as_array)
			.map(|list| list.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect())
			.unwrap_or_default();
		let mut out: Option<Object> = None;
		for (key, property) in &properties {
			let Some(current) = object.get(key) else {
				continue;
			};
			let is_ref = property.get("$ref").is_some_and(JsonValue::is_string);
			if matches!(current, Value::Null)
				&& !required.contains(key)
				&& !is_ref && self.passes(property, &b, &Value::Null) == Some(false)
			{
				let out_ref = out.get_or_insert_with(|| object.clone());
				out_ref.shift_remove(key);
				continue;
			}
			let next = self.drop_optional_nulls(current, property, &b);
			set_member(&mut out, object, key, next);
		}
		if !patterns.is_empty() || additional.is_some() {
			for (key, current) in object {
				let mut matched = properties.contains_key(key);
				for (pattern, item) in &patterns {
					if !shared_regex(pattern).is_match(key).unwrap_or(false) {
						continue;
					}
					matched = true;
					let current = out.as_ref().and_then(|out| out.get(key)).unwrap_or(current);
					let next = self.drop_optional_nulls(current, item, &b);
					set_member(&mut out, object, key, next);
				}
				if !matched && let Some(additional) = &additional {
					let next = self.drop_optional_nulls(current, additional, &b);
					set_member(&mut out, object, key, next);
				}
			}
		}
		out.map_or_else(|| value.clone(), Value::Object)
	}

	// -------------------------------------------------------------------------------------------------------------
	// Pass 2: TypeBox's conversion rules
	// -------------------------------------------------------------------------------------------------------------

	fn convert(&self, node: &JsonValue, base: &str, value: &Value) -> Value {
		let Some(object) = node.as_object() else {
			return value.clone();
		};
		let b = self.base_of(node, base);
		if let Some(reference) = object.get("$ref").and_then(JsonValue::as_str) {
			let Ok(target) = self.compiler.resolver().resolve(reference, &b) else {
				return value.clone();
			};
			return if is_schema_object(target.node) {
				self.reenter(target.node, &target.base, value)
			} else {
				value.clone()
			};
		}
		self.convert_node(object, &b, value)
	}

	/// One schema node's conversion: its first keyword among `const`, `enum`, the unions, `allOf` and `type`.
	fn convert_node(&self, node: &Map<String, JsonValue>, b: &str, value: &Value) -> Value {
		let schema_type = node.get("type").and_then(JsonValue::as_str);
		if node.contains_key("const") {
			return convert_literal(&Value::from_schema(&node["const"], schema_type), value);
		}
		if let Some(JsonValue::Array(values)) = node.get("enum") {
			return self.convert_enum(node, values, b, value);
		}
		if let Some(JsonValue::Array(branches)) = node.get("anyOf") {
			return self.convert_union(node, branches, b, value);
		}
		if let Some(JsonValue::Array(branches)) = node.get("oneOf") {
			return self.convert_union(node, branches, b, value);
		}
		if let Some(JsonValue::Array(members)) = node.get("allOf") {
			let mut next = value.clone();
			for member in members {
				next = self.convert(member, b, &next);
			}
			return self.convert_members(node, b, &next);
		}
		if node.contains_key("type") && !node.get("type").is_some_and(JsonValue::is_string) {
			return value.clone();
		}
		match node.get("type").and_then(JsonValue::as_str) {
			Some("string") => try_string(value).unwrap_or_else(|| value.clone()),
			Some("number") => try_number(value).unwrap_or_else(|| value.clone()),
			Some("integer") => match try_number(value) {
				Some(Value::Number(n)) => Value::Number(n.trunc()),
				Some(_) => value.clone(),
				None => value.clone(),
			},
			Some("boolean") => try_boolean(value).unwrap_or_else(|| value.clone()),
			Some("null") => try_null(value).unwrap_or_else(|| value.clone()),
			Some("bigint") => try_bigint(value).unwrap_or_else(|| value.clone()),
			Some("undefined") => try_undefined(value).unwrap_or_else(|| value.clone()),
			Some("array") => self.convert_array(node, b, value),
			Some("object") => self.convert_object(node, b, value),
			Some(_) => value.clone(),
			None => {
				if node.contains_key("properties") || node.contains_key("patternProperties") {
					return self.convert_object(node, b, value);
				}
				if node.contains_key("items") || node.contains_key("prefixItems") {
					return self.convert_array(node, b, value);
				}
				value.clone()
			}
		}
	}

	/// An enum is a union of its values: a member stays, else the first value the input converts to.
	fn convert_enum(&self, node: &Map<String, JsonValue>, values: &[JsonValue], base: &str, value: &Value) -> Value {
		let schema_type = node.get("type").and_then(JsonValue::as_str);
		if values
			.iter()
			.any(|member| strict_equals(&Value::from_schema(member, schema_type), value))
		{
			return value.clone();
		}
		for member in values {
			let member = Value::from_schema(member, schema_type);
			let candidate = convert_literal(&member, value);
			if !strict_equals(&candidate, value)
				&& self.passes(&JsonValue::Object(node.clone()), base, &candidate) == Some(true)
			{
				return candidate;
			}
		}
		value.clone()
	}

	/// A value one branch accepts stays; else the first branch's conversion that the whole union accepts.
	fn convert_union(&self, node: &Map<String, JsonValue>, branches: &[JsonValue], base: &str, value: &Value) -> Value {
		let whole = JsonValue::Object(node.clone());
		if branches
			.iter()
			.any(|branch| self.passes(branch, base, value) == Some(true))
		{
			return self.convert_members(node, base, value);
		}
		for branch in branches {
			let converted = self.convert(branch, base, value);
			let candidate = self.convert_members(node, base, &converted);
			if self.passes(&whole, base, &candidate) == Some(true) {
				return candidate;
			}
		}
		self.convert_members(node, base, value)
	}

	/// The object members of a union or intersection node, when it declares any.
	fn convert_members(&self, node: &Map<String, JsonValue>, base: &str, value: &Value) -> Value {
		let declares = node.contains_key("properties")
			|| node.contains_key("patternProperties")
			|| node.contains_key("additionalProperties");
		if declares {
			self.convert_object(node, base, value)
		} else {
			value.clone()
		}
	}

	fn convert_array(&self, node: &Map<String, JsonValue>, base: &str, value: &Value) -> Value {
		let prefix: Option<&Vec<JsonValue>> = match node.get("items") {
			Some(JsonValue::Array(items)) => Some(items),
			_ => match node.get("prefixItems") {
				Some(JsonValue::Array(items)) => Some(items),
				_ => None,
			},
		};
		if let Some(prefix) = prefix {
			let Value::Array(items) = value else {
				return value.clone();
			};
			let rest = match node.get("items") {
				Some(JsonValue::Array(_)) => None,
				other => other,
			};
			let mapped: Vec<Value> = items
				.iter()
				.enumerate()
				.map(|(i, item)| {
					let schema = if i < prefix.len() { Some(&prefix[i]) } else { rest };
					match schema {
						Some(schema) => self.convert(schema, base, item),
						None => item.clone(),
					}
				})
				.collect();
			return Value::Array(mapped);
		}
		if let Value::Array(items) = value {
			let Some(item_schema) = node.get("items") else {
				return value.clone();
			};
			let mapped: Vec<Value> = items.iter().map(|item| self.convert(item_schema, base, item)).collect();
			return Value::Array(mapped);
		}
		// The wrapped single value is converted by the item schema with the same value: a re-entry point.
		match node.get("items") {
			Some(item) if is_schema_object(item) => Value::Array(vec![self.reenter(item, base, value)]),
			_ => Value::Array(vec![value.clone()]),
		}
	}

	fn convert_object(&self, node: &Map<String, JsonValue>, base: &str, value: &Value) -> Value {
		let Value::Object(object) = value else {
			return value.clone();
		};
		let properties = node
			.get("properties")
			.and_then(JsonValue::as_object)
			.cloned()
			.unwrap_or_default();
		let patterns: Vec<(String, JsonValue)> = node
			.get("patternProperties")
			.and_then(JsonValue::as_object)
			.map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
			.unwrap_or_default();
		let additional = node
			.get("additionalProperties")
			.filter(|value| is_schema_object(value))
			.cloned();
		let mut out: Option<Object> = None;
		for (key, current) in object {
			if matches!(current, Value::Undefined) {
				continue;
			}
			let mut next = current.clone();
			let mut matched = properties.contains_key(key);
			if let Some(schema) = properties.get(key) {
				next = self.convert(schema, base, &next);
			}
			for (pattern, schema) in &patterns {
				if !shared_regex(pattern).is_match(key).unwrap_or(false) {
					continue;
				}
				matched = true;
				next = self.convert(schema, base, &next);
			}
			if !matched && let Some(additional) = &additional {
				next = self.convert(additional, base, &next);
			}
			if !strict_equals(&next, current) {
				let out_ref = out.get_or_insert_with(|| object.clone());
				out_ref.insert(key.clone(), next);
			}
		}
		out.map_or_else(|| value.clone(), Value::Object)
	}

	// -------------------------------------------------------------------------------------------------------------
	// Pass 3: primitive coercion by type
	// -------------------------------------------------------------------------------------------------------------

	fn coerce_types(&self, value: &Value, schema: &JsonValue, base: &str) -> Value {
		if !is_schema_object(schema) {
			return value.clone();
		}
		let b = self.base_of(schema, base);
		let mut next = value.clone();
		if let Some(JsonValue::Array(members)) = schema.get("allOf") {
			for member in members {
				next = self.coerce_types(&next, member, &b);
			}
		}
		if let Some(JsonValue::Array(branches)) = schema.get("anyOf") {
			next = self.coerce_union(&next, branches, &b);
		}
		if let Some(JsonValue::Array(branches)) = schema.get("oneOf") {
			next = self.coerce_union(&next, branches, &b);
		}
		let types = types_of(schema);
		let matches_union_member = types.len() > 1 && types.iter().any(|name| matches_type(&next, name));
		if !types.is_empty() && !matches_union_member {
			for name in &types {
				let candidate = coerce_primitive(&next, name);
				if !strict_equals(&candidate, &next) {
					next = candidate;
					break;
				}
			}
		}
		if types.iter().any(|name| name == "object") && matches!(next, Value::Object(_)) {
			next = self.coerce_properties(&next, schema, &b);
		}
		if types.iter().any(|name| name == "array") && matches!(next, Value::Array(_)) {
			next = self.coerce_items(&next, schema, &b);
		}
		next
	}

	fn coerce_union(&self, value: &Value, branches: &[JsonValue], base: &str) -> Value {
		for branch in branches {
			if self.passes(branch, base, value) == Some(true) {
				return value.clone();
			}
		}
		for branch in branches {
			let coerced = self.coerce_types(value, branch, base);
			if self.passes(branch, base, &coerced) == Some(true) {
				return coerced;
			}
		}
		value.clone()
	}

	fn coerce_properties(&self, value: &Value, schema: &JsonValue, base: &str) -> Value {
		let Value::Object(object) = value else {
			return value.clone();
		};
		let properties = schema
			.get("properties")
			.and_then(JsonValue::as_object)
			.cloned()
			.unwrap_or_default();
		let patterns: Vec<(String, JsonValue)> = schema
			.get("patternProperties")
			.and_then(JsonValue::as_object)
			.map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
			.unwrap_or_default();
		let additional = schema
			.get("additionalProperties")
			.filter(|value| is_schema_object(value))
			.cloned();
		let mut out: Option<Object> = None;
		for (key, property) in &properties {
			if let Some(current) = object.get(key) {
				let next = self.coerce_types(current, property, base);
				set_member(&mut out, object, key, next);
			}
		}
		for (key, current) in object {
			let mut matched = properties.contains_key(key);
			for (pattern, item) in &patterns {
				if !shared_regex(pattern).is_match(key).unwrap_or(false) {
					continue;
				}
				matched = true;
				let current = out.as_ref().and_then(|out| out.get(key)).unwrap_or(current);
				let next = self.coerce_types(current, item, base);
				set_member(&mut out, object, key, next);
			}
			if !matched && let Some(additional) = &additional {
				let next = self.coerce_types(current, additional, base);
				set_member(&mut out, object, key, next);
			}
		}
		out.map_or_else(|| value.clone(), Value::Object)
	}

	fn coerce_items(&self, value: &Value, schema: &JsonValue, base: &str) -> Value {
		let Value::Array(items) = value else {
			return value.clone();
		};
		let mapped: Vec<Value> = items
			.iter()
			.enumerate()
			.map(|(i, item)| match item_schema_at(schema, i) {
				Some(item_schema) if is_schema_object(item_schema) => self.coerce_types(item, item_schema, base),
				_ => item.clone(),
			})
			.collect();
		Value::Array(mapped)
	}
}

fn set_member(out: &mut Option<Object>, original: &Object, key: &str, next: Value) {
	let same = out
		.as_ref()
		.and_then(|out| out.get(key))
		.or_else(|| original.get(key))
		.is_some_and(|current| strict_equals(current, &next));
	if same {
		return;
	}
	out.get_or_insert_with(|| original.clone()).insert(key.to_owned(), next);
}

/// The schema of an array's item at `index`: a tuple's (`prefixItems`, or a draft-7 `items` array) for its prefix,
/// `items` after `prefixItems`, or `items` for every item.
fn item_schema_at(schema: &JsonValue, index: usize) -> Option<&JsonValue> {
	if let Some(JsonValue::Array(items)) = schema.get("items") {
		return items.get(index);
	}
	if let Some(JsonValue::Array(prefix)) = schema.get("prefixItems")
		&& index < prefix.len()
	{
		return prefix.get(index);
	}
	schema.get("items")
}

// -------------------------------------------------------------------------------------------------------------------
// TypeBox's conversions of one value (value/convert/try in TypeBox 1.3.27): a result, or None when there is none
// -------------------------------------------------------------------------------------------------------------------

/// A literal (`const`, an enum value) taken from a value of another type that converts to exactly it.
fn convert_literal(literal: &Value, value: &Value) -> Value {
	if strict_equals(literal, value) {
		return value.clone();
	}
	let result = match literal {
		Value::String(_) => try_string(value),
		Value::Number(_) => try_number(value),
		Value::Bool(_) => try_boolean(value),
		Value::BigInt(_) => try_bigint(value),
		_ => None,
	};
	match result {
		Some(result) if strict_equals(&result, literal) => result,
		_ => value.clone(),
	}
}

fn try_string(value: &Value) -> Option<Value> {
	match value {
		Value::BigInt(n) => Some(Value::String(n.to_string())),
		Value::Bool(b) => Some(Value::String(if *b { "true" } else { "false" }.to_owned())),
		Value::Number(n) if n.is_finite() => Some(Value::String(js_number_string(*n))),
		Value::Null => Some(Value::String("null".to_owned())),
		Value::String(_) => Some(value.clone()),
		Value::Undefined => Some(Value::String(String::new())),
		_ => None,
	}
}

const MAX_BIGINT: i128 = 9_007_199_254_740_991;
const MIN_BIGINT: i128 = -9_007_199_254_740_991;

fn try_number(value: &Value) -> Option<Value> {
	match value {
		Value::BigInt(n) => {
			if *n <= MAX_BIGINT && *n >= MIN_BIGINT {
				Some(Value::Number(*n as f64))
			} else {
				None
			}
		}
		Value::Bool(b) => Some(Value::Number(if *b { 1.0 } else { 0.0 })),
		Value::Number(n) if n.is_finite() => Some(value.clone()),
		Value::Null | Value::Undefined => Some(Value::Number(0.0)),
		Value::String(s) => {
			let coerced = js_to_number(s);
			if coerced.is_finite() {
				return Some(Value::Number(coerced));
			}
			let lowercase = s.to_lowercase();
			if lowercase == "false" {
				return Some(Value::Number(0.0));
			}
			if lowercase == "true" {
				return Some(Value::Number(1.0));
			}
			big_int_of_string(s).and_then(|big| {
				(MIN_BIGINT..=MAX_BIGINT).contains(&big).then(|| Value::Number(big as f64))
			})
		}
		_ => None,
	}
}

/// JavaScript's `Number(string)`: surrounding whitespace ignored, empty is 0, and the `0x`/`0b`/`0o` radixes.
fn js_to_number(s: &str) -> f64 {
	let trimmed = s.trim();
	if trimmed.is_empty() {
		return 0.0;
	}
	let lower = trimmed.to_lowercase();
	if lower == "infinity" || lower == "+infinity" {
		return f64::INFINITY;
	}
	if lower == "-infinity" {
		return f64::NEG_INFINITY;
	}
	let (sign, rest) = match trimmed.strip_prefix('-') {
		Some(rest) => (-1.0, rest),
		None => (1.0, trimmed.strip_prefix('+').unwrap_or(trimmed)),
	};
	let radix = if rest.starts_with("0x") || rest.starts_with("0X") {
		Some((16, &rest[2..]))
	} else if rest.starts_with("0b") || rest.starts_with("0B") {
		Some((2, &rest[2..]))
	} else if rest.starts_with("0o") || rest.starts_with("0O") {
		Some((8, &rest[2..]))
	} else {
		None
	};
	if let Some((radix, digits)) = radix {
		return i128::from_str_radix(digits, radix).map_or(f64::NAN, |value| sign * value as f64);
	}
	rest.parse::<f64>().map_or(f64::NAN, |value| sign * value)
}

/// TypeBox's TryBigInt of a string: `12n`, `12.5` (truncated) or `12`.
fn big_int_of_string(value: &str) -> Option<i128> {
	let is_integer = |s: &str| {
		let s = s.strip_prefix('-').unwrap_or(s);
		s == "0" || (!s.starts_with('0') && s.chars().all(|c| c.is_ascii_digit()))
	};
	if let Some(stripped) = value.strip_suffix('n')
		&& is_integer(stripped)
	{
		return stripped.parse().ok();
	}
	if let Some((whole, fraction)) = value.split_once('.')
		&& is_integer(whole)
		&& !fraction.is_empty()
		&& fraction.chars().all(|c| c.is_ascii_digit())
	{
		return whole.parse().ok();
	}
	if is_integer(value) {
		return value.parse().ok();
	}
	None
}

/// TypeBox's TryBigInt: booleans to 1n/0n, numbers truncated, null and undefined to 0n, bigint-like strings.
fn try_bigint(value: &Value) -> Option<Value> {
	match value {
		Value::BigInt(_) => Some(value.clone()),
		Value::Bool(b) => Some(Value::BigInt(if *b { 1 } else { 0 })),
		Value::Number(n) if n.is_finite() => Some(Value::BigInt(n.trunc() as i128)),
		Value::Null | Value::Undefined => Some(Value::BigInt(0)),
		Value::String(s) => {
			if let Some(big) = big_int_of_string(s) {
				return Some(Value::BigInt(big));
			}
			let lowercase = s.to_lowercase();
			if lowercase == "false" {
				Some(Value::BigInt(0))
			} else if lowercase == "true" {
				Some(Value::BigInt(1))
			} else {
				None
			}
		}
		_ => None,
	}
}

/// TypeBox's TryUndefined: 0n, false, 0, null, `"undefined"`, `"null"`, `""` and `"0"` to undefined.
fn try_undefined(value: &Value) -> Option<Value> {
	match value {
		Value::Undefined | Value::Null | Value::Bool(false) => Some(Value::Undefined),
		Value::BigInt(0) => Some(Value::Undefined),
		Value::Number(n) if *n == 0.0 => Some(Value::Undefined),
		Value::String(s) => {
			let lowercase = s.to_lowercase();
			if lowercase == "undefined" || lowercase == "null" || s.is_empty() || s == "0" {
				Some(Value::Undefined)
			} else {
				None
			}
		}
		_ => None,
	}
}

fn try_boolean(value: &Value) -> Option<Value> {
	match value {
		Value::BigInt(0) => Some(Value::Bool(false)),
		Value::BigInt(1) => Some(Value::Bool(true)),
		Value::BigInt(_) => None,
		Value::Bool(_) => Some(value.clone()),
		Value::Number(n) if n.is_finite() => match n {
			n if *n == 0.0 => Some(Value::Bool(false)),
			n if *n == 1.0 => Some(Value::Bool(true)),
			_ => None,
		},
		Value::Null | Value::Undefined => Some(Value::Bool(false)),
		Value::String(s) => {
			let lowercase = s.to_lowercase();
			if lowercase == "false" || s == "0" {
				Some(Value::Bool(false))
			} else if lowercase == "true" || s == "1" {
				Some(Value::Bool(true))
			} else {
				None
			}
		}
		_ => None,
	}
}

fn try_null(value: &Value) -> Option<Value> {
	match value {
		Value::BigInt(0) => Some(Value::Null),
		Value::BigInt(_) => None,
		Value::Bool(false) => Some(Value::Null),
		Value::Bool(_) => None,
		Value::Number(n) if n.is_finite() => {
			if *n == 0.0 {
				Some(Value::Null)
			} else {
				None
			}
		}
		Value::Null | Value::Undefined => Some(Value::Null),
		Value::String(s) => {
			let lowercase = s.to_lowercase();
			if lowercase == "undefined" || lowercase == "null" || s.is_empty() || s == "0" {
				Some(Value::Null)
			} else {
				None
			}
		}
		_ => None,
	}
}

// -------------------------------------------------------------------------------------------------------------------
// Primitive coercion by type (pass 3)
// -------------------------------------------------------------------------------------------------------------------

fn types_of(schema: &JsonValue) -> Vec<String> {
	match schema.get("type") {
		Some(JsonValue::String(name)) => vec![name.clone()],
		Some(JsonValue::Array(values)) => values.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect(),
		_ => Vec::new(),
	}
}

fn matches_type(value: &Value, name: &str) -> bool {
	match name {
		"integer" => matches!(value, Value::Number(n) if n.fract() == 0.0),
		_ => type_check(name).is_some_and(|check| check(value)),
	}
}

fn coerce_primitive(value: &Value, name: &str) -> Value {
	match name {
		"number" | "integer" => match value {
			Value::Null => Value::Number(0.0),
			Value::String(s) if !s.trim().is_empty() => {
				let parsed = js_to_number(s);
				let ok = if name == "number" {
					parsed.is_finite()
				} else {
					parsed.fract() == 0.0 && parsed.is_finite()
				};
				if ok { Value::Number(parsed) } else { value.clone() }
			}
			Value::Bool(b) => Value::Number(if *b { 1.0 } else { 0.0 }),
			_ => value.clone(),
		},
		"boolean" => match value {
			Value::Null => Value::Bool(false),
			Value::String(s) if s == "true" => Value::Bool(true),
			Value::String(s) if s == "false" => Value::Bool(false),
			Value::Number(n) if *n == 1.0 => Value::Bool(true),
			Value::Number(n) if *n == 0.0 => Value::Bool(false),
			_ => value.clone(),
		},
		"string" => match value {
			Value::Null => Value::String(String::new()),
			Value::Number(n) if n.is_finite() => Value::String(js_number_string(*n)),
			Value::Bool(b) => Value::String(if *b { "true" } else { "false" }.to_owned()),
			_ => value.clone(),
		},
		"null" => match value {
			Value::String(s) if s.is_empty() => Value::Null,
			Value::Number(n) if *n == 0.0 => Value::Null,
			Value::Bool(false) => Value::Null,
			_ => value.clone(),
		},
		_ => value.clone(),
	}
}

/// Unused helpers kept for the port's structure: the comparison functions mirror checks.rs.
#[allow(dead_code)]
fn ordering_between(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
	compare_numeric(a, b)
}

#[allow(dead_code)]
fn multiple_of(value: &Value, divisor: &Value) -> bool {
	is_multiple(value, divisor)
}
