//! Check factories: each returns a closure that captures only its arguments, never the compiler, so a compiled
//! schema keeps no compile-time state alive.
//!
//! pi registers "leaf" checks with a code and an argument so object and array loops run them inline. Rust closures
//! cannot be identified, so every named check is dispatched as a closure instead; the results are identical and only
//! the specialization cost differs.

use std::cmp::Ordering;
use std::sync::{Arc, LazyLock};

use fancy_regex::Regex;

use crate::shared::shared_regex;
use crate::types::{Check, FormatCheck};
use crate::value::{Object, Value, js_number_string};

static ALWAYS_CHECK: LazyLock<Check> = LazyLock::new(|| Arc::new(|_| true));
static NEVER_CHECK: LazyLock<Check> = LazyLock::new(|| Arc::new(|_| false));

pub fn always() -> Check {
	ALWAYS_CHECK.clone()
}

pub fn never() -> Check {
	NEVER_CHECK.clone()
}

/// Whether `v` is a JSON object: not null, an array or bytes.
pub fn is_object(v: &Value) -> bool {
	matches!(v, Value::Object(_))
}

static TYPE_CHECKS: LazyLock<std::collections::HashMap<&'static str, Check>> = LazyLock::new(|| {
	std::collections::HashMap::from([
		("string", Arc::new(|v: &Value| matches!(v, Value::String(_))) as Check),
		("number", Arc::new(|v: &Value| v.is_number()) as Check),
		("integer", Arc::new(|v: &Value| matches!(v, Value::Number(n) if n.fract() == 0.0)) as Check),
		("boolean", Arc::new(|v: &Value| matches!(v, Value::Bool(_))) as Check),
		("null", Arc::new(|v: &Value| matches!(v, Value::Null)) as Check),
		("array", Arc::new(|v: &Value| matches!(v, Value::Array(_))) as Check),
		("object", Arc::new(is_object) as Check),
		("bytes", Arc::new(|v: &Value| matches!(v, Value::Bytes(_))) as Check),
		("bigint", Arc::new(|v: &Value| matches!(v, Value::BigInt(_))) as Check),
		("undefined", Arc::new(|v: &Value| matches!(v, Value::Undefined)) as Check),
	])
});

/// The check of a `type` name. `bytes`, `bigint` and `undefined` extend JSON Schema for values that never pass
/// through JSON. A `number` is finite: JSON has no NaN or Infinity.
pub fn type_check(name: &str) -> Option<Check> {
	TYPE_CHECKS.get(name).cloned()
}

/// Any of the named types.
pub fn type_check_many(types: &[&str]) -> Check {
	if types.len() == 1 {
		return type_check(types[0]).unwrap_or_else(never);
	}
	let mask = type_mask(types);
	Arc::new(move |v| {
		let bits = type_bits(v);
		bits != 0 && (bits & mask) != 0
	})
}

/// The bits of the named types; unknown names add none.
pub fn type_mask(types: &[&str]) -> u32 {
	let mut mask = 0;
	for name in types {
		mask |= type_bit(name).unwrap_or(0);
	}
	mask
}

fn type_bit(name: &str) -> Option<u32> {
	Some(match name {
		"string" => 1,
		"number" => 2,
		"integer" => 4,
		"boolean" => 8,
		"null" => 16,
		"array" => 32,
		"object" => 64,
		"bytes" => 128,
		"bigint" => 256,
		"undefined" => 512,
		_ => return None,
	})
}

/// The type bits of `v`: an integer has the bits of `number` and `integer`; NaN and Infinity have neither.
pub fn type_bits(v: &Value) -> u32 {
	match v {
		Value::String(_) => 1,
		Value::Number(n) => {
			if n.fract() == 0.0 {
				6
			} else if n.is_finite() {
				2
			} else {
				0
			}
		}
		Value::Bool(_) => 8,
		Value::Null => 16,
		Value::Array(_) => 32,
		Value::Object(_) => 64,
		Value::Bytes(_) => 128,
		Value::BigInt(_) => 256,
		Value::Undefined => 512,
	}
}

/// `anyOf` whose bare-type branches have the types of `mask`: those by one type test, the others by their checks.
pub fn masked_any_check(mask: u32, checks: Vec<Check>) -> Check {
	if checks.is_empty() {
		return Arc::new(move |v| {
			let bits = type_bits(v);
			bits != 0 && (bits & mask) != 0
		});
	}
	let rest = if checks.len() == 1 {
		checks.into_iter().next().unwrap()
	} else {
		any_check(checks)
	};
	Arc::new(move |v| {
		let bits = type_bits(v);
		(bits != 0 && (bits & mask) != 0) || rest(v)
	})
}

/// A `Uint8Array` within the length bounds.
pub fn bytes_check(min: f64, max: f64) -> Check {
	Arc::new(move |v: &Value| match v {
		Value::Bytes(bytes) => (bytes.len() as f64) >= min && (bytes.len() as f64) <= max,
		_ => false,
	})
}

/// The number of Unicode code points of `s`: JSON Schema string lengths count code points, not UTF-16 units.
pub fn code_points(s: &str) -> usize {
	s.chars().count()
}

fn length_ok(s: &str, min: f64, max: f64) -> bool {
	let units = s.chars().count() as f64;
	if units < min {
		return false;
	}
	units <= max
}

/// The string keywords: length bounds, pattern and format.
pub fn string_check(strict: bool, min: f64, max: f64, regex: Option<Arc<Regex>>, format: Option<FormatCheck>) -> Check {
	Arc::new(move |v: &Value| match v {
		Value::String(s) => {
			length_ok(s, min, max)
				&& regex.as_ref().is_none_or(|re| re.is_match(s).unwrap_or(false))
				&& format.as_ref().is_none_or(|check| check(s))
		}
		_ => !strict,
	})
}

/// A number bound: a number, or a bigint (TypeBox's `Type.BigInt` writes its bounds as bigints).
#[derive(Clone, Copy, Debug)]
pub enum Bound {
	Number(f64),
	BigInt(i128),
}

impl Bound {
	pub fn number(self) -> f64 {
		match self {
			Bound::Number(n) => n,
			Bound::BigInt(n) => n as f64,
		}
	}

	pub fn to_value(self) -> Value {
		match self {
			Bound::Number(n) => Value::Number(n),
			Bound::BigInt(n) => Value::BigInt(n),
		}
	}
}

/// Compare two numeric values; `None` when either is not numeric.
pub fn compare_numeric(a: &Value, b: &Value) -> Option<Ordering> {
	match (a, b) {
		(Value::Number(x), Value::Number(y)) => x.partial_cmp(y),
		(Value::BigInt(x), Value::BigInt(y)) => Some(x.cmp(y)),
		(Value::BigInt(x), Value::Number(y)) => compare_bigint_number(*x, *y),
		(Value::Number(x), Value::BigInt(y)) => compare_bigint_number(*y, *x).map(Ordering::reverse),
		_ => None,
	}
}

fn compare_bigint_number(big: i128, number: f64) -> Option<Ordering> {
	if number.is_nan() {
		return None;
	}
	if number.is_infinite() {
		return Some(if number.is_sign_positive() {
			Ordering::Less
		} else {
			Ordering::Greater
		});
	}
	if number.fract() != 0.0 {
		let lower = number.floor();
		return Some(if big as f64 <= lower {
			Ordering::Less
		} else {
			Ordering::Greater
		});
	}
	if number < i128::MIN as f64 {
		return Some(Ordering::Greater);
	}
	if number > i128::MAX as f64 {
		return Some(Ordering::Less);
	}
	Some(big.cmp(&(number as i128)))
}

/// The number keywords, for numbers and bigints alike (as TypeBox applies them). `mode`: 0 passes other types,
/// 1 requires a number, 2 an integer, 3 a bigint.
pub fn number_check(mode: u8, min: Bound, max: Bound, xmin: Bound, xmax: Bound, multiple_of: Option<Bound>) -> Check {
	Arc::new(move |v: &Value| {
		let value = match v {
			Value::Number(n) => {
				if mode == 3 {
					return false;
				}
				if mode != 0 && !n.is_finite() {
					return false;
				}
				if mode == 2 && n.fract() != 0.0 {
					return false;
				}
				v.clone()
			}
			Value::BigInt(_) => v.clone(),
			_ => return mode == 0,
		};
		let in_min = compare_numeric(&value, &min.to_value()).is_some_and(|o| o != Ordering::Less);
		let in_max = compare_numeric(&value, &max.to_value()).is_some_and(|o| o != Ordering::Greater);
		let over_xmin = compare_numeric(&value, &xmin.to_value()).is_some_and(|o| o == Ordering::Greater);
		let under_xmax = compare_numeric(&value, &xmax.to_value()).is_some_and(|o| o == Ordering::Less);
		if !(in_min && in_max && over_xmin && under_xmax) {
			return false;
		}
		multiple_of.is_none_or(|divisor| is_multiple(&value, &divisor.to_value()))
	})
}

/// Whether `v` is a multiple of `d`, exactly for decimals.
pub fn is_multiple(v: &Value, d: &Value) -> bool {
	let bigint_side = matches!(v, Value::BigInt(_)) || matches!(d, Value::BigInt(_));
	if bigint_side {
		let (x, y) = match (numeric_integer(v), numeric_integer(d)) {
			(Some(x), Some(y)) => (x, y),
			_ => return false,
		};
		return y != 0 && x % y == 0;
	}
	let (x, y) = match (v, d) {
		(Value::Number(x), Value::Number(y)) => (*x, *y),
		_ => return false,
	};
	if y == 0.0 {
		return x.is_nan() || x == 0.0;
	}
	let q = x / y;
	if q.fract() == 0.0 {
		return true;
	}
	if !q.is_finite() {
		return x % y == 0.0;
	}
	let (vc, ve) = decimal(x);
	let (dc, de) = decimal(y);
	if ve >= de {
		let shift = (ve - de) as u32;
		match checked_pow10(shift) {
			Some(scale) => match vc.checked_mul(scale) {
				Some(product) => product % dc == 0,
				None => q.fract() == 0.0,
			},
			None => q.fract() == 0.0,
		}
	} else {
		let shift = (de - ve) as u32;
		match checked_pow10(shift) {
			Some(scale) => match dc.checked_mul(scale) {
				Some(product) => vc % product == 0,
				None => q.fract() == 0.0,
			},
			None => q.fract() == 0.0,
		}
	}
}

fn numeric_integer(value: &Value) -> Option<i128> {
	match value {
		Value::BigInt(n) => Some(*n),
		Value::Number(n) if n.fract() == 0.0 && n.is_finite() => Some(*n as i128),
		_ => None,
	}
}

fn checked_pow10(exponent: u32) -> Option<i128> {
	if exponent > 38 {
		return None;
	}
	10i128.checked_pow(exponent)
}

/// The mantissa digits and decimal exponent of a finite number, as `Math.abs(x).toString()` reads them.
fn decimal(x: f64) -> (i128, i32) {
	let abs = x.abs();
	if abs == 0.0 {
		return (0, 0);
	}
	let formatted = format!("{abs:e}");
	let (mantissa, exponent) = formatted.split_once('e').unwrap_or((&formatted, "0"));
	let exponent: i32 = exponent.parse().unwrap_or(0);
	let (digits, fraction) = match mantissa.split_once('.') {
		Some((whole, fraction)) => (format!("{whole}{fraction}"), fraction.len() as i32),
		None => (mantissa.to_owned(), 0),
	};
	let value: i128 = digits.parse().unwrap_or(0);
	(value, exponent - fraction)
}

/// `inner` for objects; other values pass unless `strict`.
pub fn guard_object(inner: Check, strict: bool) -> Check {
	Arc::new(move |v: &Value| if is_object(v) { inner(v) } else { !strict })
}

/// `inner` for arrays; other values pass unless `strict`.
pub fn guard_array(inner: Check, strict: bool) -> Check {
	Arc::new(move |v: &Value| if v.is_array() { inner(v) } else { !strict })
}

/// Flags of a combined object or array check: not at all, strictly, or passing other types.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Guard {
	None,
	Strict,
	Loose,
}

/// One declared property of an object check.
#[derive(Clone)]
pub struct PropEntry {
	pub key: String,
	pub check: Check,
	pub required: bool,
}

/// An object with declared properties: `entries` is one per property. The value's own keys are walked in order, each
/// found among the declared names; `closed` rejects any other key. A property whose value is `undefined` counts as
/// absent unless required.
pub fn declared_object(entries: Vec<PropEntry>, required_count: usize, closed: bool, guard: Guard) -> Check {
	Arc::new(move |v: &Value| {
		let object: &Object = match v {
			Value::Object(object) => object,
			_ => return guard == Guard::Loose,
		};
		let mut required = 0;
		for (key, value) in object {
			let Some(entry) = entries.iter().find(|entry| &entry.key == key) else {
				if closed {
					return false;
				}
				continue;
			};
			if matches!(value, Value::Undefined) && !entry.required {
				continue;
			}
			if !(entry.check)(value) {
				return false;
			}
			if entry.required {
				required += 1;
			}
		}
		required == required_count
	})
}

/// An object with declared properties, required keys not declared, pattern properties and additional properties.
pub fn open_object(
	entries: Vec<PropEntry>,
	keys: Vec<String>,
	extra_required: Vec<String>,
	patterns: Vec<(Arc<Regex>, Check)>,
	additional: Option<Check>,
	guard: Guard,
) -> Check {
	let known = if patterns.is_empty() && additional.is_none() {
		None
	} else {
		Some(keys)
	};
	Arc::new(move |v: &Value| {
		let object: &Object = match v {
			Value::Object(object) => object,
			_ => return guard == Guard::Loose,
		};
		for entry in &entries {
			match object.get(&entry.key) {
				None => {
					if entry.required {
						return false;
					}
				}
				Some(Value::Undefined) if !entry.required => {}
				Some(value) => {
					if !(entry.check)(value) {
						return false;
					}
				}
			}
		}
		for key in &extra_required {
			if !object.contains_key(key) {
				return false;
			}
		}
		let Some(known) = &known else {
			return true;
		};
		for (key, value) in object {
			let mut matched = known.contains(key);
			for (pattern, check) in &patterns {
				if pattern.is_match(key).unwrap_or(false) {
					matched = true;
					if !check(value) {
						return false;
					}
				}
			}
			if !matched
				&& let Some(additional) = &additional
				&& !additional(value)
			{
				return false;
			}
		}
		true
	})
}

/// Every property name passes `check` (`v` is an object).
pub fn property_names_check(check: Check) -> Check {
	Arc::new(move |v: &Value| match v {
		Value::Object(object) => object.keys().all(|key| check(&Value::String(key.clone()))),
		_ => true,
	})
}

/// `minProperties` and `maxProperties` (`v` is an object).
pub fn property_count_check(min: f64, max: f64) -> Check {
	Arc::new(move |v: &Value| match v {
		Value::Object(object) => {
			let count = object.len() as f64;
			count >= min && count <= max
		}
		_ => true,
	})
}

/// `dependentRequired` (`v` is an object).
pub fn dependent_required_check(entries: Vec<(String, Vec<String>)>) -> Check {
	Arc::new(move |v: &Value| match v {
		Value::Object(object) => entries
			.iter()
			.all(|(key, list)| !object.contains_key(key) || list.iter().all(|required| object.contains_key(required))),
		_ => true,
	})
}

/// `dependentSchemas` (`v` is an object).
pub fn dependent_schemas_check(entries: Vec<(String, Check)>) -> Check {
	Arc::new(move |v: &Value| match v {
		Value::Object(object) => entries.iter().all(|(key, check)| !object.contains_key(key) || check(v)),
		_ => true,
	})
}

/// The common array: guard, length bounds, prefix items and the items after them, in one closure.
pub fn list_check(guard: Guard, min: f64, max: f64, prefix: Vec<Check>, rest: Option<Check>) -> Check {
	Arc::new(move |v: &Value| {
		let items = match v {
			Value::Array(items) => items,
			_ => return guard == Guard::Loose,
		};
		let length = items.len() as f64;
		if length < min || length > max {
			return false;
		}
		let prefix_len = prefix.len();
		let prefix_end = items.len().min(prefix_len);
		for (i, item) in items.iter().take(prefix_end).enumerate() {
			if !(prefix[i])(item) {
				return false;
			}
		}
		match &rest {
			None => true,
			Some(rest) => items.iter().skip(prefix_len).all(|item| rest(item)),
		}
	})
}

/// Prefix items and the items after them (`v` is an array).
pub fn items_check(prefix: Vec<Check>, rest: Option<Check>) -> Check {
	list_check(Guard::None, 0.0, f64::INFINITY, prefix, rest)
}

/// `minItems` and `maxItems` (`v` is an array).
pub fn length_check(min: f64, max: f64) -> Check {
	Arc::new(move |v: &Value| match v {
		Value::Array(items) => (items.len() as f64) >= min && (items.len() as f64) <= max,
		_ => true,
	})
}

/// `contains` with its bounds (`v` is an array).
pub fn contains_check(check: Check, min: f64, max: f64) -> Check {
	Arc::new(move |v: &Value| {
		let Value::Array(items) = v else {
			return true;
		};
		let mut count = 0u64;
		for item in items {
			if check(item) {
				count += 1;
				if (count as f64) > max {
					return false;
				}
			}
		}
		(count as f64) >= min
	})
}

/// `uniqueItems` (`v` is an array).
pub fn unique_check(v: &Value) -> bool {
	let Value::Array(items) = v else {
		return true;
	};
	for i in 1..items.len() {
		for j in 0..i {
			if deep_equal(&items[i], &items[j]) {
				return false;
			}
		}
	}
	true
}

/// `enum`: primitives by a scan, objects and arrays by deep equality.
pub fn enum_check(values: Vec<Value>) -> Check {
	Arc::new(move |v: &Value| {
		if values.iter().any(|value| strict_equals(value, v)) {
			return true;
		}
		if matches!(v, Value::Object(_) | Value::Array(_) | Value::Bytes(_)) {
			return values.iter().any(|value| {
				matches!(value, Value::Object(_) | Value::Array(_) | Value::Bytes(_)) && deep_equal(value, v)
			});
		}
		false
	})
}

/// `===` for values: numbers by value (NaN not equal to itself), objects only by identity (never two values here).
pub fn strict_equals(a: &Value, b: &Value) -> bool {
	match (a, b) {
		(Value::Null, Value::Null) => true,
		(Value::Undefined, Value::Undefined) => true,
		(Value::Bool(x), Value::Bool(y)) => x == y,
		(Value::Number(x), Value::Number(y)) => x == y,
		(Value::BigInt(x), Value::BigInt(y)) => x == y,
		(Value::String(x), Value::String(y)) => x == y,
		_ => false,
	}
}

/// `SameValueZero`, as a JavaScript `Set` compares members.
fn same_value_zero(a: &Value, b: &Value) -> bool {
	match (a, b) {
		(Value::Number(x), Value::Number(y)) => x == y || (x.is_nan() && y.is_nan()),
		_ => strict_equals(a, b),
	}
}

/// `const`.
pub fn const_check(value: Value) -> Check {
	if matches!(value, Value::Object(_) | Value::Array(_) | Value::Bytes(_)) {
		let expected = value;
		Arc::new(move |v| deep_equal(v, &expected))
	} else {
		Arc::new(move |v: &Value| same_value_zero(v, &value))
	}
}

/// `anyOf`.
pub fn any_check(checks: Vec<Check>) -> Check {
	Arc::new(move |v: &Value| checks.iter().any(|check| check(v)))
}

/// `oneOf`.
pub fn one_check(checks: Vec<Check>) -> Check {
	Arc::new(move |v: &Value| checks.iter().filter(|check| check(v)).count() == 1)
}

/// `not`.
pub fn not_check(check: Check) -> Check {
	Arc::new(move |v: &Value| !check(v))
}

/// `if`, `then` and `else`.
pub fn if_check(cond: Check, then: Check, otherwise: Check) -> Check {
	Arc::new(move |v: &Value| if cond(v) { then(v) } else { otherwise(v) })
}

/// A union of objects tagged by a const on `key`: the tag selects the one branch that can match.
pub fn tagged_check(key: String, tags: Vec<Value>, checks: Vec<Check>) -> Check {
	Arc::new(move |v: &Value| {
		let Some(object) = v.as_object() else {
			return false;
		};
		let Some(tag) = object.get(&key) else {
			return false;
		};
		for (i, candidate) in tags.iter().enumerate() {
			if strict_equals(candidate, tag) {
				return checks[i](v);
			}
		}
		false
	})
}

/// A guard that `v` is one of the named types.
pub fn guard_type(name: &str) -> Option<Check> {
	type_check(name)
}

/// JSON equality, as `const`, `enum` and `uniqueItems` compare.
pub fn deep_equal(a: &Value, b: &Value) -> bool {
	match (a, b) {
		(Value::Null, Value::Null) => true,
		(Value::Undefined, Value::Undefined) => true,
		(Value::Bool(x), Value::Bool(y)) => x == y,
		(Value::Number(x), Value::Number(y)) => x == y,
		(Value::BigInt(x), Value::BigInt(y)) => x == y,
		(Value::String(x), Value::String(y)) => x == y,
		(Value::Bytes(x), Value::Bytes(y)) => x == y,
		(Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| deep_equal(a, b)),
		(Value::Object(x), Value::Object(y)) => {
			x.len() == y.len()
				&& x.iter()
					.all(|(key, value)| y.get(key).is_some_and(|other| deep_equal(value, other)))
		}
		_ => false,
	}
}

/// The regex of a `pattern` keyword, shared by source.
pub fn pattern_regex(source: &str) -> Arc<Regex> {
	shared_regex(source)
}

/// The JSON text of a value's key path fragment; used by explain for messages.
pub fn json_of(value: &Value) -> String {
	value.json_text()
}

/// A number's digits for messages (`${minimum}` in JavaScript prints as `Number#toString`).
pub fn number_text(n: f64) -> String {
	js_number_string(n)
}
