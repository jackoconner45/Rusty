//! The compiler: a schema to one check closure, built once. Keywords group by the type they constrain, so a value
//! is classified once per schema, and the common shapes (closed objects, arrays of one item schema, tagged unions,
//! leaf schemas) get one specialized closure each.
//!
//! pi recompiles a schema with dynamic-scope tracking when a bookended `$dynamicRef` needs it and throws `RESTART`
//! from the plain compile. This port always tracks the dynamic scope: the checks are the same, only the extra
//! push/pop per resource root remains.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Map, Value as JsonValue};

use crate::annotations::{
	AnnotatingCheck, annotate_all, annotate_any, annotate_array, annotate_dependent, annotate_if, annotate_object,
	annotating_false, annotating_true, ignore_annotations, indirect_annotating, isolate_annotations, scoped_annotating,
	scoped_check, unevaluated_items, unevaluated_properties, with_fresh_annotations,
};
use crate::checks::{
	Bound, Guard, PropEntry, always, any_check, bytes_check, const_check, contains_check, declared_object,
	dependent_required_check, dependent_schemas_check, enum_check, guard_array, guard_object, if_check, items_check,
	length_check, list_check, masked_any_check, never, not_check, number_check, one_check, open_object,
	property_count_check, property_names_check, string_check, tagged_check, type_check, type_check_many, type_mask,
	unique_check,
};
use crate::resolver::{Resolver, document_of, is_schema_object, resolve_uri};
use crate::shared::shared_regex;
use crate::types::{Check, CompileOptions, Draft, FormatCheck, JsonSchema, SchemaError};
use crate::value::Value;

#[derive(Clone)]
pub struct Compiler(Arc<Inner>);

type DynamicLookup = Box<dyn Fn(&str) -> Option<Check> + Send + Sync>;
type DynamicAnnotatingLookup = Box<dyn Fn(&str) -> Option<AnnotatingCheck> + Send + Sync>;

struct Inner {
	r: Resolver,
	draft: Draft,
	formats: Option<HashMap<String, FormatCheck>>,
	cache: Mutex<HashMap<String, Check>>,
	annotating_cache: Mutex<HashMap<String, AnnotatingCheck>>,
}

impl Compiler {
	pub fn new(schema: &JsonSchema, options: &CompileOptions) -> Self {
		Compiler(Arc::new(Inner {
			r: Resolver::new(schema, options),
			draft: options.draft,
			formats: options.formats.clone(),
			cache: Mutex::new(HashMap::new()),
			annotating_cache: Mutex::new(HashMap::new()),
		}))
	}

	pub fn resolver(&self) -> &Resolver {
		&self.0.r
	}

	pub fn draft(&self) -> Draft {
		self.0.draft
	}

	pub fn formats(&self) -> Option<&HashMap<String, FormatCheck>> {
		self.0.formats.as_ref()
	}

	/// Whether checks track the dynamic scope. Always true in this port.
	pub fn dynamic(&self) -> bool {
		true
	}

	/// The check of the root schema.
	pub fn root(&self) -> Result<Check, SchemaError> {
		let base = self.0.r.root_base.clone();
		self.check(self.0.r.root_schema(), &base)
	}

	/// The check of a schema (cached by canonical node key; a recursive reference goes through an indirection).
	pub fn check(&self, node: &JsonValue, base: &str) -> Result<Check, SchemaError> {
		match node {
			JsonValue::Bool(true) => return Ok(always()),
			JsonValue::Bool(false) => return Ok(never()),
			JsonValue::Object(object) => {
				if let Some(bare) = bare_type(object) {
					return Ok(bare);
				}
			}
			_ => {}
		}
		let JsonValue::Object(object) = node else {
			return Err(SchemaError::Malformed(node.to_string()));
		};
		let key = self.0.r.key_of(node).map(str::to_owned);
		if let Some(key) = &key
			&& let Some(cached) = self.0.cache.lock().expect("cache").get(key)
		{
			return Ok(cached.clone());
		}
		let slot = Arc::new(OnceLock::new());
		let indirect = indirect_check(slot.clone());
		if let Some(key) = &key {
			self.0.cache.lock().expect("cache").insert(key.clone(), indirect);
		}
		let node_base = self.0.r.base_for(node, base);
		let check = self.build(object, node, &node_base)?;
		let _ = slot.set(check.clone());
		if let Some(key) = &key {
			self.0.cache.lock().expect("cache").insert(key.clone(), check.clone());
		}
		Ok(check)
	}

	fn build(&self, node: &Map<String, JsonValue>, raw: &JsonValue, base: &str) -> Result<Check, SchemaError> {
		if self.0.draft == Draft::Draft7 && node.get("$ref").is_some_and(JsonValue::is_string) {
			let reference = node["$ref"].as_str().expect("string");
			return self.reference(reference, base);
		}
		if self.0.draft != Draft::Draft7
			&& (node.contains_key("unevaluatedProperties") || node.contains_key("unevaluatedItems"))
		{
			let annotating = self.annotating(raw, base)?;
			return Ok(with_fresh_annotations(annotating));
		}
		let check = self.plain(node, base)?;
		if self.0.r.is_resource(raw, base) {
			return Ok(scoped_check(base.to_owned(), check));
		}
		Ok(check)
	}

	/// Every keyword of `node`, not tracking annotations.
	fn plain(&self, node: &Map<String, JsonValue>, base: &str) -> Result<Check, SchemaError> {
		let mut parts: Vec<Check> = Vec::new();
		let types = types_of(node);
		let single = match &types {
			Some(types) if types.len() == 1 => Some(types[0].as_str()),
			_ => None,
		};

		let type_in_group = if single == Some("bytes") {
			parts.push(bytes_check(
				number(node, "minLength").unwrap_or(0.0),
				number(node, "maxLength").unwrap_or(f64::INFINITY),
			));
			true
		} else {
			let string = self.string_group(node, single == Some("string"));
			let has_string = string.is_some();
			if let Some(string) = string {
				parts.push(string);
			}
			let numeric = matches!(single, Some("number" | "integer" | "bigint"));
			let mode = match single {
				Some("number") => 1,
				Some("integer") => 2,
				Some("bigint") => 3,
				_ => 0,
			};
			let number = self.number_group(node, mode);
			let has_number = number.is_some();
			if let Some(number) = number {
				parts.push(number);
			}
			let object = self.object_group(node, base, single == Some("object"))?;
			let has_object = object.is_some();
			if let Some(object) = object {
				parts.push(object);
			}
			let array = self.array_group(node, base, single == Some("array"))?;
			let has_array = array.is_some();
			if let Some(array) = array {
				parts.push(array);
			}
			(single == Some("string") && has_string)
				|| (numeric && has_number)
				|| (single == Some("object") && has_object)
				|| (single == Some("array") && has_array)
		};
		if let Some(types) = &types
			&& !type_in_group
		{
			let names: Vec<&str> = types.iter().map(String::as_str).collect();
			parts.insert(0, type_check_many(&names));
		}
		self.in_place(node, base, &mut parts)?;
		Ok(and(parts))
	}

	// The keywords that apply to the value itself, whatever its type.
	fn in_place(&self, node: &Map<String, JsonValue>, base: &str, parts: &mut Vec<Check>) -> Result<(), SchemaError> {
		let schema_type = node.get("type").and_then(JsonValue::as_str);
		if let Some(JsonValue::Array(values)) = node.get("enum") {
			parts.push(enum_check(
				values.iter().map(|value| Value::from_schema(value, schema_type)).collect(),
			));
		}
		if node.contains_key("const") {
			parts.push(const_check(Value::from_schema(&node["const"], schema_type)));
		}
		if let Some(JsonValue::Array(list)) = node.get("allOf") {
			let checks = list
				.iter()
				.map(|schema| self.check(schema, base))
				.collect::<Result<Vec<_>, _>>()?;
			parts.push(and(checks));
		}
		if let Some(JsonValue::Array(list)) = node.get("anyOf") {
			parts.push(self.union(list, base, false)?);
		}
		if let Some(JsonValue::Array(list)) = node.get("oneOf") {
			parts.push(self.union(list, base, true)?);
		}
		if let Some(not) = node.get("not") {
			parts.push(not_check(self.check(not, base)?));
		}
		if node.contains_key("if") && (node.contains_key("then") || node.contains_key("else")) {
			let then = match node.get("then") {
				Some(schema) => self.check(schema, base)?,
				None => always(),
			};
			let otherwise = match node.get("else") {
				Some(schema) => self.check(schema, base)?,
				None => always(),
			};
			parts.push(if_check(self.check(&node["if"], base)?, then, otherwise));
		}
		if let Some(reference) = node.get("$ref").and_then(JsonValue::as_str) {
			parts.push(self.reference(reference, base)?);
		}
		if self.0.draft != Draft::Draft7
			&& let Some(reference) = node.get("$dynamicRef").and_then(JsonValue::as_str)
		{
			parts.push(self.dynamic_reference(reference, base)?);
		}
		Ok(())
	}

	fn union(&self, branches: &[JsonValue], base: &str, exactly_one: bool) -> Result<Check, SchemaError> {
		if let Some(check) = const_union(branches, exactly_one) {
			return Ok(check);
		}
		if let Some(check) = self.tagged(branches, base)? {
			return Ok(check);
		}
		if exactly_one {
			let checks = branches
				.iter()
				.map(|branch| self.check(branch, base))
				.collect::<Result<Vec<_>, _>>()?;
			Ok(one_check(checks))
		} else {
			self.any_of(branches, base)
		}
	}

	/// `anyOf`: its bare-type branches run as one type test.
	fn any_of(&self, branches: &[JsonValue], base: &str) -> Result<Check, SchemaError> {
		let mut types: Vec<String> = Vec::new();
		let mut rest: Vec<Check> = Vec::new();
		for branch in branches {
			match branch {
				JsonValue::Object(object) => match bare_type_name(object) {
					Some(name) => types.push(name.to_owned()),
					None => rest.push(self.check(branch, base)?),
				},
				_ => rest.push(self.check(branch, base)?),
			}
		}
		if types.is_empty() {
			Ok(any_check(rest))
		} else {
			let names: Vec<&str> = types.iter().map(String::as_str).collect();
			Ok(masked_any_check(type_mask(&names), rest))
		}
	}

	fn reference(&self, reference: &str, base: &str) -> Result<Check, SchemaError> {
		let target = self.0.r.resolve(reference, base)?;
		let check = self.check(target.node, &target.base)?;
		if target.base != base {
			return Ok(scoped_check(target.base, check));
		}
		Ok(check)
	}

	fn dynamic_reference(&self, reference: &str, base: &str) -> Result<Check, SchemaError> {
		let Some((initial, name)) = self.bookended(reference, base)? else {
			return self.reference(reference, base);
		};
		let fallback = self.check(initial.node, &initial.base)?;
		let lookup = self.dynamic_lookup(&name);
		Ok(Arc::new(move |v: &Value| {
			for uri in crate::annotations::scope_snapshot() {
				if let Some(check) = lookup(&uri) {
					return check(v);
				}
			}
			fallback(v)
		}))
	}

	/// The initial target and anchor name of a `$dynamicRef` that resolves dynamically, or `None` for a plain ref.
	fn bookended(
		&self,
		reference: &str,
		base: &str,
	) -> Result<Option<(crate::resolver::Resolved<'_>, String)>, SchemaError> {
		let initial = self.0.r.resolve(reference, base)?;
		let uri = resolve_uri(reference, base);
		let doc_len = document_of(&uri).len();
		if uri.len() <= doc_len + 1 {
			return Ok(None);
		}
		let name = uri[doc_len + 1..].to_owned();
		let anchored = is_schema_object(initial.node)
			&& initial.node.get("$dynamicAnchor").and_then(JsonValue::as_str) == Some(name.as_str());
		if name.is_empty() || name.starts_with('/') || !anchored {
			return Ok(None);
		}
		Ok(Some((initial, name)))
	}

	// Resolved at run time against the dynamic scope.
	fn dynamic_lookup(&self, name: &str) -> DynamicLookup {
		let found: Arc<Mutex<HashMap<String, Option<Check>>>> = Arc::new(Mutex::new(HashMap::new()));
		let name = name.to_owned();
		let compiler = self.clone();
		Box::new(move |uri: &str| {
			let key = format!("{uri}#{name}");
			if let Some(check) = found.lock().expect("dynamic lookup").get(&key) {
				return check.clone();
			}
			let check = match compiler.0.r.dynamic_target(&key) {
				Some((node, base)) => compiler.check(node, &base).ok(),
				None => None,
			};
			found.lock().expect("dynamic lookup").insert(key, check.clone());
			check
		})
	}

	fn dynamic_lookup_annotating(&self, name: &str) -> DynamicAnnotatingLookup {
		let found: Arc<Mutex<HashMap<String, Option<AnnotatingCheck>>>> = Arc::new(Mutex::new(HashMap::new()));
		let name = name.to_owned();
		let compiler = self.clone();
		Box::new(move |uri: &str| {
			let key = format!("{uri}#{name}");
			if let Some(check) = found.lock().expect("dynamic lookup").get(&key) {
				return check.clone();
			}
			let check = match compiler.0.r.dynamic_target(&key) {
				Some((node, base)) => compiler.annotating(node, &base).ok(),
				None => None,
			};
			found.lock().expect("dynamic lookup").insert(key, check.clone());
			check
		})
	}

	/// anyOf/oneOf whose branches are all objects with a distinct required const on one key: the tag picks the branch.
	fn tagged(&self, branches: &[JsonValue], base: &str) -> Result<Option<Check>, SchemaError> {
		if branches.len() < 2 {
			return Ok(None);
		}
		let mut resolved: Vec<&JsonValue> = Vec::new();
		for branch in branches {
			let JsonValue::Object(object) = branch else {
				return Ok(None);
			};
			let node = match object.get("$ref").and_then(JsonValue::as_str) {
				Some(reference) if object.len() == 1 => {
					let branch_base = self.0.r.base_for(branch, base);
					self.0.r.resolve(reference, &branch_base)?.node
				}
				_ => branch,
			};
			if !is_schema_object(node) {
				return Ok(None);
			}
			resolved.push(node);
		}
		let Some(first) = resolved[0].as_object().and_then(|object| object.get("properties")) else {
			return Ok(None);
		};
		let Some(first) = first.as_object() else {
			return Ok(None);
		};
		for key in first.keys() {
			let tags: Vec<Option<JsonValue>> = resolved.iter().map(|schema| tag_of(schema, key)).collect();
			let mut seen: HashSet<String> = HashSet::new();
			let mut values: Vec<JsonValue> = Vec::new();
			let mut valid = true;
			for tag in &tags {
				match tag {
					Some(tag) => {
						let text = serde_json::to_string(tag).unwrap_or_default();
						if !seen.insert(text) {
							valid = false;
							break;
						}
						values.push(tag.clone());
					}
					None => {
						valid = false;
						break;
					}
				}
			}
			if !valid {
				continue;
			}
			let checks = branches
				.iter()
				.map(|branch| self.check(branch, base))
				.collect::<Result<Vec<_>, _>>()?;
			return Ok(Some(tagged_check(
				key.clone(),
				values.into_iter().map(Value::from).collect(),
				checks,
			)));
		}
		Ok(None)
	}

	fn string_group(&self, node: &Map<String, JsonValue>, strict: bool) -> Option<Check> {
		let min = number(node, "minLength").unwrap_or(0.0);
		let max = number(node, "maxLength").unwrap_or(f64::INFINITY);
		let regex = node.get("pattern").and_then(JsonValue::as_str).map(shared_regex);
		let format: Option<FormatCheck> = match (&self.0.formats, node.get("format").and_then(JsonValue::as_str)) {
			(Some(formats), Some(name)) => formats.get(name).cloned(),
			_ => None,
		};
		if min == 0.0 && max == f64::INFINITY && regex.is_none() && format.is_none() {
			return None;
		}
		Some(string_check(strict, min, max, regex, format))
	}

	fn number_group(&self, node: &Map<String, JsonValue>, mode: u8) -> Option<Check> {
		let min = bound(node, "minimum");
		let max = bound(node, "maximum");
		let xmin = bound(node, "exclusiveMinimum");
		let xmax = bound(node, "exclusiveMaximum");
		let multiple_of = bound(node, "multipleOf");
		if [min, max, xmin, xmax, multiple_of].iter().all(Option::is_none) {
			return None;
		}
		let inf = Bound::Number(f64::INFINITY);
		Some(number_check(
			mode,
			min.unwrap_or(Bound::Number(f64::NEG_INFINITY)),
			max.unwrap_or(inf),
			xmin.unwrap_or(Bound::Number(f64::NEG_INFINITY)),
			xmax.unwrap_or(inf),
			multiple_of,
		))
	}

	fn object_group(
		&self,
		node: &Map<String, JsonValue>,
		base: &str,
		strict: bool,
	) -> Result<Option<Check>, SchemaError> {
		let only_core = OBJECT_EXTRAS.iter().all(|key| !node.contains_key(*key));
		let guard = if only_core {
			if strict { Guard::Strict } else { Guard::Loose }
		} else {
			Guard::None
		};
		let core = self.object_core(node, base, guard)?;
		if let (Some(core), true) = (&core, only_core) {
			return Ok(Some(core.clone()));
		}
		let mut parts: Vec<Check> = Vec::new();
		if let Some(core) = core {
			parts.push(core);
		}
		if let Some(property_names) = node.get("propertyNames") {
			parts.push(property_names_check(self.check(property_names, base)?));
		}
		let min_properties = number(node, "minProperties");
		let max_properties = number(node, "maxProperties");
		if min_properties.is_some() || max_properties.is_some() {
			parts.push(property_count_check(
				min_properties.unwrap_or(0.0),
				max_properties.unwrap_or(f64::INFINITY),
			));
		}
		let mut dependent_required: Vec<(String, Vec<String>)> = Vec::new();
		let mut dependent_schemas: Vec<(String, Check)> = Vec::new();
		if self.0.draft != Draft::Draft7 {
			for (key, list) in entries(node, "dependentRequired") {
				if let JsonValue::Array(values) = list {
					dependent_required.push((key, strings(values)));
				}
			}
			for (key, schema) in entries(node, "dependentSchemas") {
				dependent_schemas.push((key, self.check(schema, base)?));
			}
		}
		for (key, dependency) in entries(node, "dependencies") {
			if let JsonValue::Array(values) = dependency {
				dependent_required.push((key, strings(values)));
			} else {
				dependent_schemas.push((key, self.check(dependency, base)?));
			}
		}
		if !dependent_required.is_empty() {
			parts.push(dependent_required_check(dependent_required));
		}
		if !dependent_schemas.is_empty() {
			parts.push(dependent_schemas_check(dependent_schemas));
		}
		if parts.is_empty() {
			return Ok(if strict {
				Some(type_check("object").expect("object"))
			} else {
				None
			});
		}
		Ok(Some(guard_object(and(parts), strict)))
	}

	fn object_core(
		&self,
		node: &Map<String, JsonValue>,
		base: &str,
		guard: Guard,
	) -> Result<Option<Check>, SchemaError> {
		let properties = node
			.get("properties")
			.and_then(JsonValue::as_object)
			.cloned()
			.unwrap_or_default();
		let required = match node.get("required") {
			Some(JsonValue::Array(list)) => strings(list),
			_ => Vec::new(),
		};
		let patterns = node
			.get("patternProperties")
			.and_then(JsonValue::as_object)
			.cloned()
			.unwrap_or_default();
		let additional = node.get("additionalProperties");
		if properties.is_empty()
			&& required.is_empty()
			&& patterns.is_empty()
			&& additional.is_none_or(|value| value == &JsonValue::Bool(true))
		{
			return Ok(None);
		}
		let mut entries: Vec<PropEntry> = Vec::new();
		for (key, schema) in &properties {
			entries.push(PropEntry {
				key: key.clone(),
				check: self.check(schema, base)?,
				required: required.contains(key),
			});
		}
		let extra_required: Vec<String> = required
			.iter()
			.filter(|key| !properties.contains_key(*key))
			.cloned()
			.collect();
		let pats = patterns
			.iter()
			.map(|(pattern, schema)| Ok((shared_regex(pattern), self.check(schema, base)?)))
			.collect::<Result<Vec<_>, SchemaError>>()?;
		let extra = match additional {
			None => None,
			Some(JsonValue::Bool(true)) => None,
			Some(schema) => Some(self.check(schema, base)?),
		};
		let closed = additional == Some(&JsonValue::Bool(false));
		if pats.is_empty() && extra_required.is_empty() && (extra.is_none() || closed) {
			let required_count = properties.keys().filter(|key| required.contains(key)).count();
			return Ok(Some(declared_object(entries, required_count, closed, guard)));
		}
		Ok(Some(open_object(
			entries,
			properties.keys().cloned().collect(),
			extra_required,
			pats,
			extra,
			guard,
		)))
	}

	fn array_group(
		&self,
		node: &Map<String, JsonValue>,
		base: &str,
		strict: bool,
	) -> Result<Option<Check>, SchemaError> {
		let mut prefix: &[JsonValue] = &[];
		let rest: Option<&JsonValue>;
		if let Some(JsonValue::Array(items)) = node.get("items") {
			prefix = items;
			rest = node.get("additionalItems");
		} else {
			if self.0.draft != Draft::Draft7
				&& let Some(JsonValue::Array(items)) = node.get("prefixItems")
			{
				prefix = items;
			}
			rest = node.get("items");
		}
		let prefix_checks = prefix
			.iter()
			.map(|schema| self.check(schema, base))
			.collect::<Result<Vec<_>, _>>()?;
		let rest_check = match rest {
			None | Some(JsonValue::Bool(true)) => None,
			Some(schema) => Some(self.check(schema, base)?),
		};
		let min_items = number(node, "minItems");
		let max_items = number(node, "maxItems");
		if !node.contains_key("contains")
			&& node.get("uniqueItems") != Some(&JsonValue::Bool(true))
			&& (!prefix_checks.is_empty() || rest_check.is_some())
		{
			let guard = if strict { Guard::Strict } else { Guard::Loose };
			return Ok(Some(list_check(
				guard,
				min_items.unwrap_or(0.0),
				max_items.unwrap_or(f64::INFINITY),
				prefix_checks,
				rest_check,
			)));
		}
		let mut parts: Vec<Check> = Vec::new();
		if !prefix_checks.is_empty() || rest_check.is_some() {
			parts.push(items_check(prefix_checks, rest_check));
		}
		if min_items.is_some() || max_items.is_some() {
			parts.push(length_check(
				min_items.unwrap_or(0.0),
				max_items.unwrap_or(f64::INFINITY),
			));
		}
		if let Some(contains) = node.get("contains") {
			let draft7 = self.0.draft == Draft::Draft7;
			let min = if draft7 {
				1.0
			} else {
				number(node, "minContains").unwrap_or(1.0)
			};
			let max = if draft7 {
				f64::INFINITY
			} else {
				number(node, "maxContains").unwrap_or(f64::INFINITY)
			};
			parts.push(contains_check(self.check(contains, base)?, min, max));
		}
		if node.get("uniqueItems") == Some(&JsonValue::Bool(true)) {
			parts.push(Arc::new(unique_check));
		}
		if parts.is_empty() {
			return Ok(if strict {
				Some(type_check("array").expect("array"))
			} else {
				None
			});
		}
		Ok(Some(guard_array(and(parts), strict)))
	}

	/// The annotating check of a schema evaluated in place (only below `unevaluatedProperties`/`unevaluatedItems`).
	pub fn annotating(&self, node: &JsonValue, base: &str) -> Result<AnnotatingCheck, SchemaError> {
		match node {
			JsonValue::Bool(true) => return Ok(annotating_true()),
			JsonValue::Bool(false) => return Ok(annotating_false()),
			_ => {}
		}
		let JsonValue::Object(object) = node else {
			return Err(SchemaError::Malformed(node.to_string()));
		};
		let key = self.0.r.key_of(node).map(str::to_owned);
		if let Some(key) = &key
			&& let Some(cached) = self.0.annotating_cache.lock().expect("annotating cache").get(key)
		{
			return Ok(cached.clone());
		}
		let slot = Arc::new(OnceLock::new());
		let indirect = indirect_annotating(slot.clone());
		if let Some(key) = &key {
			self.0
				.annotating_cache
				.lock()
				.expect("annotating cache")
				.insert(key.clone(), indirect);
		}
		let node_base = self.0.r.base_for(node, base);
		let check = self.build_annotating(object, node, &node_base)?;
		let _ = slot.set(check.clone());
		if let Some(key) = &key {
			self.0
				.annotating_cache
				.lock()
				.expect("annotating cache")
				.insert(key.clone(), check.clone());
		}
		Ok(check)
	}

	fn build_annotating(
		&self,
		node: &Map<String, JsonValue>,
		raw: &JsonValue,
		base: &str,
	) -> Result<AnnotatingCheck, SchemaError> {
		let mut rest = Map::new();
		let mut annotates = false;
		for (key, value) in node {
			if ANNOTATING.contains(&key.as_str()) {
				annotates = true;
			} else {
				rest.insert(key.clone(), value.clone());
			}
		}
		let plain = self.plain(&rest, base)?;
		let mut parts: Vec<AnnotatingCheck> = Vec::new();
		if annotates {
			self.annotating_parts(node, base, &mut parts)?;
		}
		let all = if parts.is_empty() {
			ignore_annotations(plain)
		} else {
			annotate_all(plain, parts)
		};
		let own = if node.contains_key("unevaluatedProperties") || node.contains_key("unevaluatedItems") {
			isolate_annotations(all)
		} else {
			all
		};
		if self.0.r.is_resource(raw, base) {
			return Ok(scoped_annotating(base.to_owned(), own));
		}
		Ok(own)
	}

	fn annotating_parts(
		&self,
		node: &Map<String, JsonValue>,
		base: &str,
		parts: &mut Vec<AnnotatingCheck>,
	) -> Result<(), SchemaError> {
		if node.contains_key("properties")
			|| node.contains_key("patternProperties")
			|| node.contains_key("additionalProperties")
		{
			let props = entries(node, "properties")
				.into_iter()
				.map(|(key, schema)| Ok((key, self.check(schema, base)?)))
				.collect::<Result<Vec<_>, SchemaError>>()?;
			let pats = entries(node, "patternProperties")
				.into_iter()
				.map(|(pattern, schema)| Ok((shared_regex(&pattern), self.check(schema, base)?)))
				.collect::<Result<Vec<_>, SchemaError>>()?;
			let extra = match node.get("additionalProperties") {
				Some(schema) => Some(self.check(schema, base)?),
				None => None,
			};
			parts.push(annotate_object(props, pats, extra));
		}
		if node.contains_key("prefixItems") || node.contains_key("items") || node.contains_key("contains") {
			let prefix: &[JsonValue] = match node.get("prefixItems") {
				Some(JsonValue::Array(items)) => items,
				_ => match node.get("items") {
					Some(JsonValue::Array(items)) => items,
					_ => &[],
				},
			};
			let rest = match node.get("items") {
				Some(JsonValue::Array(_)) => node.get("additionalItems"),
				other => other,
			};
			parts.push(annotate_array(
				prefix
					.iter()
					.map(|schema| self.check(schema, base))
					.collect::<Result<Vec<_>, _>>()?,
				rest.map(|schema| self.check(schema, base)).transpose()?,
				node.get("contains")
					.map(|schema| self.check(schema, base))
					.transpose()?,
				number(node, "minContains").unwrap_or(1.0),
				number(node, "maxContains").unwrap_or(f64::INFINITY),
			));
		}
		if let Some(JsonValue::Array(list)) = node.get("allOf") {
			for schema in list {
				parts.push(self.annotating(schema, base)?);
			}
		}
		if let Some(JsonValue::Array(list)) = node.get("anyOf") {
			let branches = list
				.iter()
				.map(|schema| self.annotating(schema, base))
				.collect::<Result<Vec<_>, _>>()?;
			parts.push(annotate_any(branches, false));
		}
		if let Some(JsonValue::Array(list)) = node.get("oneOf") {
			let branches = list
				.iter()
				.map(|schema| self.annotating(schema, base))
				.collect::<Result<Vec<_>, _>>()?;
			parts.push(annotate_any(branches, true));
		}
		if node.contains_key("if") {
			let then = node
				.get("then")
				.map(|schema| self.annotating(schema, base))
				.transpose()?;
			let otherwise = node
				.get("else")
				.map(|schema| self.annotating(schema, base))
				.transpose()?;
			parts.push(annotate_if(self.annotating(&node["if"], base)?, then, otherwise));
		}
		if let Some(reference) = node.get("$ref").and_then(JsonValue::as_str) {
			parts.push(self.annotating_reference(reference, base)?);
		}
		if let Some(reference) = node.get("$dynamicRef").and_then(JsonValue::as_str) {
			parts.push(self.annotating_dynamic_reference(reference, base)?);
		}
		for (key, schema) in entries(node, "dependentSchemas") {
			parts.push(annotate_dependent(key, self.annotating(schema, base)?));
		}
		if let Some(schema) = node.get("unevaluatedProperties") {
			parts.push(unevaluated_properties(self.check(schema, base)?));
		}
		if let Some(schema) = node.get("unevaluatedItems") {
			parts.push(unevaluated_items(self.check(schema, base)?));
		}
		Ok(())
	}

	fn annotating_reference(&self, reference: &str, base: &str) -> Result<AnnotatingCheck, SchemaError> {
		let target = self.0.r.resolve(reference, base)?;
		let check = self.annotating(target.node, &target.base)?;
		if target.base != base {
			return Ok(scoped_annotating(target.base, check));
		}
		Ok(check)
	}

	fn annotating_dynamic_reference(&self, reference: &str, base: &str) -> Result<AnnotatingCheck, SchemaError> {
		let Some((initial, name)) = self.bookended(reference, base)? else {
			return self.annotating_reference(reference, base);
		};
		let fallback = self.annotating(initial.node, &initial.base)?;
		let lookup = self.dynamic_lookup_annotating(&name);
		Ok(Arc::new(move |v: &Value, a: &mut crate::annotations::Annotations| {
			for uri in crate::annotations::scope_snapshot() {
				if let Some(check) = lookup(&uri) {
					return check(v, a);
				}
			}
			fallback(v, a)
		}))
	}
}

fn indirect_check(slot: Arc<OnceLock<Check>>) -> Check {
	Arc::new(move |v: &Value| match slot.get() {
		Some(check) => check(v),
		None => false,
	})
}

/// Keywords that never affect a check.
pub const NEUTRAL_KEYWORDS: &[&str] = &[
	"$schema",
	"$comment",
	"title",
	"description",
	"default",
	"examples",
	"deprecated",
	"readOnly",
	"writeOnly",
	"$defs",
	"definitions",
	"contentEncoding",
	"contentMediaType",
	"minContains",
	"maxContains",
	"$vocabulary",
];

fn is_neutral(key: &str) -> bool {
	NEUTRAL_KEYWORDS.contains(&key)
}

// The object keywords besides the core (properties, required, patternProperties, additionalProperties).
const OBJECT_EXTRAS: &[&str] = &[
	"propertyNames",
	"minProperties",
	"maxProperties",
	"dependentRequired",
	"dependentSchemas",
	"dependencies",
];

// The keywords an annotating check handles itself; every other keyword compiles into its plain part.
const ANNOTATING: &[&str] = &[
	"properties",
	"patternProperties",
	"additionalProperties",
	"prefixItems",
	"items",
	"additionalItems",
	"contains",
	"minContains",
	"maxContains",
	"allOf",
	"anyOf",
	"oneOf",
	"if",
	"then",
	"else",
	"$ref",
	"$dynamicRef",
	"dependentSchemas",
	"unevaluatedProperties",
	"unevaluatedItems",
];

/// The module-level check of a schema that is only a `type` (with annotations), `ALWAYS` for one with no assertion
/// at all; `None` for every other schema.
fn bare_type(node: &Map<String, JsonValue>) -> Option<Check> {
	let mut type_name: Option<&JsonValue> = None;
	for (key, value) in node {
		if key == "type" {
			type_name = Some(value);
		} else if !is_neutral(key) {
			return None;
		}
	}
	let Some(type_name) = type_name else {
		return Some(always());
	};
	type_name.as_str().and_then(type_check_name)
}

fn type_check_name(name: &str) -> Option<Check> {
	let known = matches!(
		name,
		"string" | "number" | "integer" | "boolean" | "null" | "array" | "object" | "bytes" | "bigint" | "undefined"
	);
	if known { type_check(name) } else { None }
}

fn bare_type_name(node: &Map<String, JsonValue>) -> Option<&str> {
	let mut name = None;
	for (key, value) in node {
		if key == "type" {
			name = value.as_str();
		} else if !is_neutral(key) {
			return None;
		}
	}
	let name = name?;
	type_check_name(name)?;
	Some(name)
}

/// anyOf/oneOf whose branches are all `{ const: primitive }`: an enum (distinct values make oneOf the same).
fn const_union(branches: &[JsonValue], exactly_one: bool) -> Option<Check> {
	let mut values: Vec<Value> = Vec::new();
	for branch in branches {
		let object = branch.as_object()?;
		if !object.contains_key("const") {
			return None;
		}
		for key in object.keys() {
			if key != "const" && !is_neutral(key) {
				return None;
			}
		}
		let value = &object["const"];
		if value.is_object() || value.is_array() {
			return None;
		}
		let converted = Value::from_schema(value, object.get("type").and_then(JsonValue::as_str));
		if exactly_one
			&& values
				.iter()
				.any(|existing| crate::checks::strict_equals(existing, &converted))
		{
			return None;
		}
		values.push(converted);
	}
	Some(enum_check(values))
}

// The tag of a tagged-union branch: a primitive const on a required property of an object schema.
fn tag_of(branch: &JsonValue, key: &str) -> Option<JsonValue> {
	let object = branch.as_object()?;
	if object.get("type")? != "object" {
		return None;
	}
	let required = object.get("required")?.as_array()?;
	if !required.iter().any(|name| name.as_str() == Some(key)) {
		return None;
	}
	let tag = object.get("properties")?.as_object()?.get(key)?.as_object()?;
	let value = tag.get("const")?;
	if value.is_object() || value.is_array() {
		return None;
	}
	Some(value.clone())
}

/// A number keyword's value: a JSON number, or a bigint bound the builders wrote.
fn bound(node: &Map<String, JsonValue>, key: &str) -> Option<Bound> {
	if node.get("type").and_then(JsonValue::as_str) == Some("bigint") {
		return node.get(key).and_then(|value| {
			value
				.as_i64()
				.map(|number| Bound::BigInt(number as i128))
				.or_else(|| value.as_u64().map(|number| Bound::BigInt(number as i128)))
		});
	}
	node.get(key).and_then(|value| match value {
		JsonValue::Number(number) => number.as_f64().map(Bound::Number),
		_ => None,
	})
}

fn number(node: &Map<String, JsonValue>, key: &str) -> Option<f64> {
	node.get(key).and_then(JsonValue::as_f64)
}

fn entries<'a>(node: &'a Map<String, JsonValue>, key: &str) -> Vec<(String, &'a JsonValue)> {
	node.get(key)
		.and_then(JsonValue::as_object)
		.map(|map| map.iter().map(|(k, v)| (k.clone(), v)).collect())
		.unwrap_or_default()
}

fn types_of(node: &Map<String, JsonValue>) -> Option<Vec<String>> {
	match node.get("type")? {
		JsonValue::String(name) => Some(vec![name.clone()]),
		JsonValue::Array(values) => Some(strings(values)),
		_ => None,
	}
}

fn strings(values: &[JsonValue]) -> Vec<String> {
	values.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect()
}

/// All of `parts`.
pub fn and(parts: Vec<Check>) -> Check {
	match parts.len() {
		0 => always(),
		1 => parts.into_iter().next().expect("one"),
		_ => Arc::new(move |v: &Value| parts.iter().all(|part| part(v))),
	}
}
