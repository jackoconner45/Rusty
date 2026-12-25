//! Errors of a failed value: a walk over the schema that reports each failing keyword at the value it failed on.
//! It runs only for values that failed the check, using the compiler's checks for subschemas.

use std::collections::HashMap;

use serde_json::{Map, Value as JsonValue};

use crate::checks::{
	Bound, code_points, const_check, contains_check, enum_check, is_multiple, never, type_check, unique_check,
};
use crate::compiler::Compiler;
use crate::shared::shared_regex;
use crate::types::{Draft, JsonSchema, ValidationError};
use crate::value::{Value, js_number_string};

macro_rules! push {
	($out:expr, $path:expr, $keyword:expr, $message:expr) => {
		$out.push(ValidationError::new($path, $keyword, $message))
	};
	($out:expr, $path:expr, $keyword:expr, $message:expr,) => {
		$out.push(ValidationError::new($path, $keyword, $message))
	};
	($out:expr, $path:expr, $keyword:expr, $message:expr, $at:expr) => {
		$out.push(ValidationError::new($at, $keyword, $message))
	};
	($out:expr, $path:expr, $keyword:expr, $message:expr, $at:expr,) => {
		$out.push(ValidationError::new($at, $keyword, $message))
	};
}

type Memo = HashMap<(usize, String), (String, Vec<ValidationError>)>;

pub struct Explainer<'a> {
	c: Compiler,
	schema: &'a JsonSchema,
	memo: Option<Memo>,
}

impl<'a> Explainer<'a> {
	pub fn new(compiler: Compiler, schema: &'a JsonSchema) -> Self {
		let _ = compiler.root();
		Explainer {
			c: compiler,
			schema,
			memo: None,
		}
	}

	/// The errors of `value`, at least one (`value` failed the check).
	pub fn errors(&mut self, value: &Value) -> Vec<ValidationError> {
		let base = self.c.resolver().root_base.clone();
		let mut out = Vec::new();
		self.walk(self.schema, &base, value, "", &mut out);
		self.memo = None;
		if out.is_empty() {
			out.push(ValidationError::new("", "schema", "invalid"));
		}
		out
	}

	fn ok(&self, node: &JsonValue, base: &str, v: &Value) -> bool {
		self.c.check(node, base).is_ok_and(|check| check(v))
	}

	#[allow(clippy::too_many_arguments)]
	fn walk(&mut self, node: &JsonValue, base: &str, v: &Value, path: &str, out: &mut Vec<ValidationError>) {
		match node {
			JsonValue::Bool(true) => return,
			JsonValue::Bool(false) => {
				out.push(ValidationError::new(path, "false", "no value is allowed here"));
				return;
			}
			_ => {}
		}
		let Some(object) = node.as_object() else {
			return;
		};
		let b = self.c.resolver().base_for(node, base);
		if self.ok(node, &b, v) {
			return;
		}
		let start = out.len();
		let draft7 = self.c.draft() == Draft::Draft7;
		if draft7 && object.get("$ref").is_some_and(JsonValue::is_string) {
			let reference = object["$ref"].as_str().expect("string");
			self.walk_ref(reference, &b, v, path, out);
			return;
		}

		if let Some(node_type) = object.get("type") {
			let types: Vec<String> = match node_type {
				JsonValue::String(name) => vec![name.clone()],
				JsonValue::Array(values) => values.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect(),
				_ => Vec::new(),
			};
			let matched = types.iter().any(|name| type_check(name).unwrap_or_else(never)(v));
			if !matched {
				push!(
					out,
					path,
					"type",
					format!("expected {}, got {}", types.join(" or "), v.type_name())
				);
				return;
			}
		}
		let schema_type = object.get("type").and_then(JsonValue::as_str);
		if let Some(JsonValue::Array(values)) = object.get("enum") {
			let values: Vec<Value> = values.iter().map(|value| Value::from_schema(value, schema_type)).collect();
			if !enum_check(values.clone())(v) {
				push!(out, path, "enum", format!("expected one of {}", list_values(&values)));
			}
		}
		if object.contains_key("const") {
			let expected = Value::from_schema(&object["const"], schema_type);
			if !const_check(expected.clone())(v) {
				push!(out, path, "const", format!("expected {}", expected.json_text()));
			}
		}
		if let Value::String(string) = v
			&& object.get("type").and_then(JsonValue::as_str) != Some("bytes")
		{
			self.walk_string(object, string, path, out);
		}
		if let Value::Bytes(bytes) = v
			&& object.get("type").and_then(JsonValue::as_str) == Some("bytes")
		{
			self.walk_bytes(object, bytes, path, out);
		}
		if matches!(v, Value::Number(_) | Value::BigInt(_)) {
			self.walk_number(object, v, path, out);
		}
		if let Value::Object(map) = v {
			self.walk_object(object, &b, map, path, out);
		}
		if let Value::Array(items) = v {
			self.walk_array(object, &b, items, path, out);
		}
		if let Some(JsonValue::Array(list)) = object.get("allOf") {
			for schema in list {
				self.walk(schema, &b, v, path, out);
			}
		}
		if let Some(JsonValue::Array(list)) = object.get("anyOf") {
			self.walk_union(list, &b, v, path, out, false);
		}
		if let Some(JsonValue::Array(list)) = object.get("oneOf") {
			self.walk_union(list, &b, v, path, out, true);
		}
		if let Some(not) = object.get("not")
			&& self.ok(not, &b, v)
		{
			push!(out, path, "not", "must not match the schema in not".to_owned());
		}
		if let Some(condition) = object.get("if") {
			let branch = if self.ok(condition, &b, v) {
				object.get("then")
			} else {
				object.get("else")
			};
			if let Some(branch) = branch {
				self.walk(branch, &b, v, path, out);
			}
		}
		if let Some(reference) = object.get("$ref").and_then(JsonValue::as_str) {
			self.walk_ref(reference, &b, v, path, out);
		}
		let has_unevaluated = object.contains_key("unevaluatedProperties") || object.contains_key("unevaluatedItems");
		if out.len() == start && has_unevaluated {
			self.walk_unevaluated(object, &b, v, path, out);
		}
		if out.len() == start && object.get("$dynamicRef").is_some_and(JsonValue::is_string) {
			push!(
				out,
				path,
				"$dynamicRef",
				"does not match the dynamically referenced schema".to_owned()
			);
		}
	}

	fn walk_ref(&mut self, reference: &str, base: &str, v: &Value, path: &str, out: &mut Vec<ValidationError>) {
		let compiler = self.c.clone();
		let target = match compiler.resolver().resolve(reference, base) {
			Ok(target) => target,
			Err(_) => {
				out.push(ValidationError::new(
					path,
					"$ref",
					format!("unresolved reference {reference}"),
				));
				return;
			}
		};
		if target.node == &JsonValue::Bool(false) && self.c.resolver().is_unresolved(reference, base) {
			out.push(ValidationError::new(
				path,
				"$ref",
				format!("unresolved reference {reference}"),
			));
			return;
		}
		let key = (crate::resolver::pointer_of(target.node), v.json_text());
		let is_object_value = matches!(v, Value::Object(_));
		if is_object_value
			&& let Some((known_path, errors)) = self.memo.as_ref().and_then(|memo| memo.get(&key))
			&& known_path == path
		{
			out.extend(errors.iter().cloned());
			return;
		}
		let mut errors = Vec::new();
		self.walk(target.node, &target.base, v, path, &mut errors);
		if is_object_value {
			self.memo
				.get_or_insert_with(HashMap::new)
				.insert(key, (path.to_owned(), errors.clone()));
		}
		out.extend(errors);
	}

	fn walk_string(&mut self, node: &Map<String, JsonValue>, v: &str, path: &str, out: &mut Vec<ValidationError>) {
		let count = code_points(v);
		if let Some(JsonValue::Number(min)) = node.get("minLength")
			&& (count as f64) < min.as_f64().unwrap_or(0.0)
		{
			push!(
				out,
				path,
				"minLength",
				format!(
					"expected at least {} characters",
					js_number_string(min.as_f64().unwrap_or(0.0))
				)
			);
		}
		if let Some(JsonValue::Number(max)) = node.get("maxLength")
			&& (count as f64) > max.as_f64().unwrap_or(f64::INFINITY)
		{
			push!(
				out,
				path,
				"maxLength",
				format!(
					"expected at most {} characters",
					js_number_string(max.as_f64().unwrap_or(0.0))
				)
			);
		}
		if let Some(pattern) = node.get("pattern").and_then(JsonValue::as_str)
			&& !shared_regex(pattern).is_match(v).unwrap_or(false)
		{
			push!(out, path, "pattern", format!("expected to match {pattern}"));
		}
		let format = match (self.c.formats(), node.get("format").and_then(JsonValue::as_str)) {
			(Some(formats), Some(name)) => formats.get(name),
			_ => None,
		};
		if let Some(format) = format
			&& !format(v)
		{
			push!(
				out,
				path,
				"format",
				format!("expected format {}", node["format"].as_str().unwrap_or(""))
			);
		}
	}

	fn walk_bytes(&mut self, node: &Map<String, JsonValue>, v: &[u8], path: &str, out: &mut Vec<ValidationError>) {
		if let Some(min) = node.get("minLength").and_then(JsonValue::as_f64)
			&& (v.len() as f64) < min
		{
			push!(
				out,
				path,
				"minLength",
				format!("expected at least {} bytes", js_number_string(min))
			);
		}
		if let Some(max) = node.get("maxLength").and_then(JsonValue::as_f64)
			&& (v.len() as f64) > max
		{
			push!(
				out,
				path,
				"maxLength",
				format!("expected at most {} bytes", js_number_string(max))
			);
		}
	}

	fn walk_number(&mut self, node: &Map<String, JsonValue>, v: &Value, path: &str, out: &mut Vec<ValidationError>) {
		if let Some(minimum) = bound(node, "minimum")
			&& less_than(v, minimum)
		{
			push!(out, path, "minimum", format!("expected >= {}", bound_text(minimum)));
		}
		if let Some(maximum) = bound(node, "maximum")
			&& greater_than(v, maximum)
		{
			push!(out, path, "maximum", format!("expected <= {}", bound_text(maximum)));
		}
		if let Some(xmin) = bound(node, "exclusiveMinimum")
			&& !greater_than(v, xmin)
		{
			push!(
				out,
				path,
				"exclusiveMinimum",
				format!("expected > {}", bound_text(xmin))
			);
		}
		if let Some(xmax) = bound(node, "exclusiveMaximum")
			&& !less_than(v, xmax)
		{
			push!(
				out,
				path,
				"exclusiveMaximum",
				format!("expected < {}", bound_text(xmax))
			);
		}
		if let Some(divisor) = bound(node, "multipleOf")
			&& !is_multiple(v, &divisor.to_value())
		{
			push!(
				out,
				path,
				"multipleOf",
				format!("expected a multiple of {}", bound_text(divisor))
			);
		}
	}

	#[allow(clippy::too_many_arguments)]
	fn walk_object(
		&mut self,
		node: &Map<String, JsonValue>,
		b: &str,
		v: &crate::value::Object,
		path: &str,
		out: &mut Vec<ValidationError>,
	) {
		let properties = node
			.get("properties")
			.and_then(JsonValue::as_object)
			.cloned()
			.unwrap_or_default();
		let required: Vec<String> = match node.get("required") {
			Some(JsonValue::Array(list)) => list.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect(),
			_ => Vec::new(),
		};
		for key in &required {
			let accepted = v.get(key).is_some_and(|value| matches!(value, Value::Undefined))
				&& properties
					.get(key)
					.is_some_and(|schema| self.ok(schema, b, &Value::Undefined));
			let present = v.contains_key(key);
			let undefined = v.get(key).is_some_and(|value| matches!(value, Value::Undefined));
			if !present || (undefined && !accepted) {
				push!(out, path, "required", "missing".to_owned(), &pointer(path, key));
			}
		}
		for (key, schema) in &properties {
			if let Some(value) = v.get(key)
				&& !matches!(value, Value::Undefined)
			{
				self.walk(schema, b, value, &pointer(path, key), out);
			}
		}
		let patterns: Vec<(String, JsonValue)> = node
			.get("patternProperties")
			.and_then(JsonValue::as_object)
			.map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
			.unwrap_or_default();
		for (key, value) in v {
			let mut matched = properties.contains_key(key);
			for (pattern, schema) in &patterns {
				if shared_regex(pattern).is_match(key).unwrap_or(false) {
					matched = true;
					self.walk(schema, b, value, &pointer(path, key), out);
				}
			}
			if !matched && let Some(additional) = node.get("additionalProperties") {
				if additional == &JsonValue::Bool(false) {
					push!(
						out,
						path,
						"additionalProperties",
						"unknown field".to_owned(),
						&pointer(path, key),
					);
				} else {
					self.walk(additional, b, value, &pointer(path, key), out);
				}
			}
			if let Some(property_names) = node.get("propertyNames")
				&& !self.ok(property_names, b, &Value::String(key.clone()))
			{
				push!(
					out,
					path,
					"propertyNames",
					"invalid property name".to_owned(),
					&pointer(path, key),
				);
			}
		}
		let count = v.len() as f64;
		if let Some(min) = node.get("minProperties").and_then(JsonValue::as_f64)
			&& count < min
		{
			push!(
				out,
				path,
				"minProperties",
				format!("expected at least {} properties", js_number_string(min))
			);
		}
		if let Some(max) = node.get("maxProperties").and_then(JsonValue::as_f64)
			&& count > max
		{
			push!(
				out,
				path,
				"maxProperties",
				format!("expected at most {} properties", js_number_string(max))
			);
		}
		let mut dependencies: Vec<(String, JsonValue)> = Vec::new();
		if self.c.draft() != Draft::Draft7
			&& let Some(JsonValue::Object(map)) = node.get("dependentRequired")
		{
			for (key, value) in map {
				dependencies.push((key.clone(), value.clone()));
			}
		}
		if let Some(JsonValue::Object(map)) = node.get("dependencies") {
			for (key, value) in map {
				dependencies.push((key.clone(), value.clone()));
			}
		}
		for (key, dependency) in &dependencies {
			if !v.contains_key(key) {
				continue;
			}
			match dependency {
				JsonValue::Array(list) => {
					for required in list.iter().filter_map(JsonValue::as_str) {
						if !v.contains_key(required) {
							push!(
								out,
								path,
								"dependentRequired",
								format!("required when {key} is present"),
								&pointer(path, required),
							);
						}
					}
				}
				schema => self.walk(schema, b, &Value::Object(v.clone()), path, out),
			}
		}
		if self.c.draft() != Draft::Draft7
			&& let Some(JsonValue::Object(map)) = node.get("dependentSchemas")
		{
			for (key, schema) in map {
				if v.contains_key(key) {
					self.walk(schema, b, &Value::Object(v.clone()), path, out);
				}
			}
		}
	}

	#[allow(clippy::too_many_arguments)]
	fn walk_array(
		&mut self,
		node: &Map<String, JsonValue>,
		b: &str,
		v: &[Value],
		path: &str,
		out: &mut Vec<ValidationError>,
	) {
		let mut prefix: &[JsonValue] = &[];
		let rest: Option<&JsonValue>;
		if let Some(JsonValue::Array(items)) = node.get("items") {
			prefix = items;
			rest = node.get("additionalItems");
		} else {
			if self.c.draft() != Draft::Draft7
				&& let Some(JsonValue::Array(items)) = node.get("prefixItems")
			{
				prefix = items;
			}
			rest = node.get("items");
		}
		for (i, item) in v.iter().enumerate() {
			let schema = if i < prefix.len() { Some(&prefix[i]) } else { rest };
			if let Some(schema) = schema {
				self.walk(schema, b, item, &format!("{path}/{i}"), out);
			}
		}
		if let Some(min) = node.get("minItems").and_then(JsonValue::as_f64)
			&& (v.len() as f64) < min
		{
			push!(
				out,
				path,
				"minItems",
				format!("expected at least {} items", js_number_string(min))
			);
		}
		if let Some(max) = node.get("maxItems").and_then(JsonValue::as_f64)
			&& (v.len() as f64) > max
		{
			push!(
				out,
				path,
				"maxItems",
				format!("expected at most {} items", js_number_string(max))
			);
		}
		if node.get("uniqueItems") == Some(&JsonValue::Bool(true)) && !unique_check(&Value::Array(v.to_vec())) {
			push!(out, path, "uniqueItems", "expected unique items".to_owned());
		}
		if let Some(contains) = node.get("contains") {
			let draft7 = self.c.draft() == Draft::Draft7;
			let min = if draft7 {
				1.0
			} else {
				node.get("minContains").and_then(JsonValue::as_f64).unwrap_or(1.0)
			};
			let max = if draft7 {
				f64::INFINITY
			} else {
				node.get("maxContains")
					.and_then(JsonValue::as_f64)
					.unwrap_or(f64::INFINITY)
			};
			let check = match self.c.check(contains, b) {
				Ok(check) => check,
				Err(_) => return,
			};
			if !contains_check(check, min, max)(&Value::Array(v.to_vec())) {
				push!(out, path, "contains", contains_message(min, max));
			}
		}
	}

	fn walk_union(
		&mut self,
		branches: &[JsonValue],
		b: &str,
		v: &Value,
		path: &str,
		out: &mut Vec<ValidationError>,
		exactly_one: bool,
	) {
		let matches = branches.iter().filter(|schema| self.ok(schema, b, v)).count();
		if matches == 1 || (!exactly_one && matches > 0) {
			return;
		}
		let keyword = if exactly_one { "oneOf" } else { "anyOf" };
		if matches > 1 {
			out.push(ValidationError::new(path, keyword, "matches more than one alternative"));
			return;
		}
		// A tagged union reports the branch its tag selects; otherwise the branch whose first error is deepest.
		if let Some((key, values)) = self.tag_of(branches, b)
			&& let Value::Object(object) = v
		{
			let index = object
				.get(&key)
				.and_then(|tag| values.iter().position(|value| crate::checks::strict_equals(value, tag)));
			match index {
				None => out.push(ValidationError::new(
					pointer(path, &key),
					keyword,
					format!("expected one of {}", list_values(&values)),
				)),
				Some(index) => self.walk(&branches[index], b, v, path, out),
			}
			return;
		}
		let mut best: Option<(Vec<ValidationError>, usize)> = None;
		for schema in branches {
			let mut errors = Vec::new();
			self.walk(schema, b, v, path, &mut errors);
			if errors.is_empty() {
				continue;
			}
			let declared = match v {
				Value::Object(object) => self.declared_keys(schema, b, object),
				_ => 0,
			};
			let better = match &best {
				None => true,
				Some((best_errors, best_declared)) => {
					declared > *best_declared
						|| (declared == *best_declared && errors[0].path.len() > best_errors[0].path.len())
				}
			};
			if better {
				best = Some((errors, declared));
			}
		}
		match best {
			Some((errors, _)) => out.extend(errors),
			None => out.push(ValidationError::new(path, keyword, "matches no alternative")),
		}
	}

	/// How many of the keys of `v` the branch `schema` (through a `$ref`) declares in `properties`.
	fn declared_keys(&self, schema: &JsonValue, b: &str, v: &crate::value::Object) -> usize {
		let node = match schema.get("$ref").and_then(JsonValue::as_str) {
			Some(reference) => {
				let base = self.c.resolver().base_for(schema, b);
				match self.c.resolver().resolve(reference, &base) {
					Ok(target) => target.node,
					Err(_) => schema,
				}
			}
			None => schema,
		};
		let properties = node
			.get("properties")
			.and_then(JsonValue::as_object)
			.map(|map| map.keys().cloned().collect::<Vec<_>>())
			.unwrap_or_default();
		v.keys().filter(|key| properties.contains(key)).count()
	}

	fn tag_of(&self, branches: &[JsonValue], b: &str) -> Option<(String, Vec<Value>)> {
		let resolved: Vec<&JsonValue> = branches
			.iter()
			.map(|schema| match schema.get("$ref").and_then(JsonValue::as_str) {
				Some(reference) => {
					let base = self.c.resolver().base_for(schema, b);
					match self.c.resolver().resolve(reference, &base) {
						Ok(target) => target.node,
						Err(_) => schema,
					}
				}
				None => schema,
			})
			.collect();
		let first = resolved.first()?.as_object()?;
		let first_properties = first.get("properties")?.as_object()?;
		for key in first_properties.keys() {
			let values: Vec<Option<Value>> = resolved
				.iter()
				.map(|schema| {
					schema
						.get("properties")
						.and_then(JsonValue::as_object)
						.and_then(|properties| properties.get(key))
						.and_then(|tag| tag.get("const"))
						.filter(|value| !value.is_object() && !value.is_array())
						.map(Value::from)
				})
				.collect();
			if values.iter().all(Option::is_some) {
				let values: Vec<Value> = values.into_iter().flatten().collect();
				let mut seen = std::collections::HashSet::new();
				let distinct = values.iter().all(|value| seen.insert(value.json_text()));
				if distinct {
					return Some((key.clone(), values));
				}
			}
		}
		None
	}

	fn walk_unevaluated(
		&mut self,
		node: &Map<String, JsonValue>,
		b: &str,
		v: &Value,
		path: &str,
		out: &mut Vec<ValidationError>,
	) {
		// `b` already applies the node's `$id`; the copy must not apply it again.
		let mut rest = Map::new();
		for (key, value) in node {
			if key != "unevaluatedProperties" && key != "unevaluatedItems" && key != "$id" {
				rest.insert(key.clone(), value.clone());
			}
		}
		let rest = JsonValue::Object(rest);
		let annotating = match self.c.annotating(&rest, b) {
			Ok(annotating) => annotating,
			Err(_) => return,
		};
		let mut annotations = crate::annotations::new_annotations();
		annotating(v, &mut annotations);
		let unevaluated_properties = node.get("unevaluatedProperties");
		if let Value::Object(object) = v
			&& let Some(unevaluated) = unevaluated_properties
			&& !annotations.all_props
		{
			for (key, value) in object {
				if annotations.props.as_ref().is_some_and(|props| props.contains(key)) {
					continue;
				}
				if unevaluated == &JsonValue::Bool(false) {
					out.push(ValidationError::new(
						pointer(path, key),
						"unevaluatedProperties",
						"unknown field",
					));
				} else {
					self.walk(unevaluated, b, value, &pointer(path, key), out);
				}
			}
		}
		if let Value::Array(items) = v
			&& let Some(unevaluated) = node.get("unevaluatedItems")
			&& !annotations.all_items
		{
			for (i, item) in items.iter().enumerate().skip(annotations.items) {
				if annotations.indexes.as_ref().is_some_and(|indexes| indexes.contains(&i)) {
					continue;
				}
				if unevaluated == &JsonValue::Bool(false) {
					out.push(ValidationError::new(
						format!("{path}/{i}"),
						"unevaluatedItems",
						"unexpected item",
					));
				} else {
					self.walk(unevaluated, b, item, &format!("{path}/{i}"), out);
				}
			}
		}
	}
}

fn bound(node: &Map<String, JsonValue>, key: &str) -> Option<Bound> {
	node.get(key).and_then(JsonValue::as_f64).map(Bound::Number)
}

fn bound_text(bound: Bound) -> String {
	js_number_string(bound.number())
}

fn less_than(value: &Value, bound: Bound) -> bool {
	crate::checks::compare_numeric(value, &bound.to_value()).is_some_and(|o| o == std::cmp::Ordering::Less)
}

fn greater_than(value: &Value, bound: Bound) -> bool {
	crate::checks::compare_numeric(value, &bound.to_value()).is_some_and(|o| o == std::cmp::Ordering::Greater)
}

// Enum errors name the allowed values; a long list (an enum of thousands) is cut, so the message stays readable.
const LISTED_VALUES: usize = 20;

/// `values` as JSON, at most LISTED_VALUES of them, then how many more there are.
pub fn list_values(values: &[Value]) -> String {
	if values.len() <= LISTED_VALUES {
		let json = values.iter().map(Value::json_text).collect::<Vec<_>>().join(",");
		return format!("[{json}]");
	}
	let listed = values[..LISTED_VALUES]
		.iter()
		.map(Value::json_text)
		.collect::<Vec<_>>()
		.join(",");
	format!("[{listed}, ... and {} more]", values.len() - LISTED_VALUES)
}

fn contains_message(min: f64, max: f64) -> String {
	if max == f64::INFINITY {
		return format!(
			"expected at least {} matching {}",
			js_number_string(min),
			if min == 1.0 { "item" } else { "items" }
		);
	}
	if min == 0.0 {
		return format!(
			"expected at most {} matching {}",
			js_number_string(max),
			if max == 1.0 { "item" } else { "items" }
		);
	}
	format!(
		"expected between {} and {} matching items",
		js_number_string(min),
		js_number_string(max)
	)
}

/// A JSON Pointer path segment, escaped as RFC 6901 does.
pub fn pointer(path: &str, key: &str) -> String {
	format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}
