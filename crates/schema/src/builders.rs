//! Schema builders: short functions that return plain JSON Schema objects. The objects are ordinary data: they
//! serialize with `serde_json` and compile with `compile` like any other schema.
//!
//! TypeScript's builder names that collide with Rust primitives (`str`, `bool`, `obj`) become `string`, `boolean`,
//! `object`; everything else keeps its snake_case name from `builder.ts`.

use std::ops::Deref;

use serde::{Serialize, Serializer};
use serde_json::{Map, Value as JsonValue};

/// A JSON Schema object produced by a builder.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema(JsonValue);

impl Schema {
	pub fn from_json(value: JsonValue) -> Self {
		Schema(value)
	}

	pub fn object(properties: impl IntoIterator<Item = (&'static str, Property)>) -> Self {
		let mut props = Map::new();
		let mut required: Vec<JsonValue> = Vec::new();
		for (name, property) in properties {
			match property {
				Property::Required(schema) => {
					props.insert(name.to_owned(), schema.0);
					required.push(JsonValue::String(name.to_owned()));
				}
				Property::Optional(schema) => {
					props.insert(name.to_owned(), schema.0);
				}
			}
		}
		let mut object = Map::new();
		object.insert("type".into(), JsonValue::String("object".into()));
		object.insert("properties".into(), JsonValue::Object(props));
		if !required.is_empty() {
			object.insert("required".into(), JsonValue::Array(required));
		}
		object.insert("additionalProperties".into(), JsonValue::Bool(false));
		Schema(JsonValue::Object(object))
	}

	/// The same closed object, allowing other properties.
	pub fn open(self) -> Self {
		self.with_key("additionalProperties", JsonValue::Bool(true))
	}

	pub fn json(&self) -> &JsonValue {
		&self.0
	}

	pub fn into_json(self) -> JsonValue {
		self.0
	}

	pub fn get(&self, key: &str) -> Option<&JsonValue> {
		self.0.get(key)
	}

	pub fn with_key(mut self, key: &str, value: JsonValue) -> Self {
		if let JsonValue::Object(object) = &mut self.0 {
			object.insert(key.to_owned(), value);
		}
		self
	}

	fn with_str(self, key: &str, value: impl Into<String>) -> Self {
		self.with_key(key, JsonValue::String(value.into()))
	}

	fn with_number(self, key: &str, value: impl Into<f64>) -> Self {
		let value = value.into();
		let encoded = if value.fract() == 0.0 && value.abs() < 9e15 {
			JsonValue::from(value as i64)
		} else {
			JsonValue::from(value)
		};
		self.with_key(key, encoded)
	}

	/// Annotations every builder accepts: they describe the schema and never change what it accepts.
	pub fn title(self, title: impl Into<String>) -> Self {
		self.with_str("title", title)
	}

	pub fn describe(self, description: impl Into<String>) -> Self {
		self.with_str("description", description)
	}

	pub fn deprecated(self, deprecated: bool) -> Self {
		self.with_key("deprecated", JsonValue::Bool(deprecated))
	}

	/// A default value, an annotation for tools and forms; validation never inserts it.
	pub fn default(self, value: JsonValue) -> Self {
		self.with_key("default", value)
	}

	pub fn examples(self, examples: Vec<JsonValue>) -> Self {
		self.with_key("examples", JsonValue::Array(examples))
	}

	pub fn min_length(self, min: usize) -> Self {
		self.with_number("minLength", min as f64)
	}

	pub fn max_length(self, max: usize) -> Self {
		self.with_number("maxLength", max as f64)
	}

	pub fn pattern(self, pattern: impl Into<String>) -> Self {
		self.with_str("pattern", pattern)
	}

	pub fn format(self, format: impl Into<String>) -> Self {
		self.with_str("format", format)
	}

	pub fn minimum(self, minimum: f64) -> Self {
		self.with_number("minimum", minimum)
	}

	pub fn maximum(self, maximum: f64) -> Self {
		self.with_number("maximum", maximum)
	}

	pub fn exclusive_minimum(self, minimum: f64) -> Self {
		self.with_number("exclusiveMinimum", minimum)
	}

	pub fn exclusive_maximum(self, maximum: f64) -> Self {
		self.with_number("exclusiveMaximum", maximum)
	}

	pub fn multiple_of(self, multiple: f64) -> Self {
		self.with_number("multipleOf", multiple)
	}

	pub fn min_items(self, min: usize) -> Self {
		self.with_number("minItems", min as f64)
	}

	pub fn max_items(self, max: usize) -> Self {
		self.with_number("maxItems", max as f64)
	}

	pub fn unique_items(self, unique: bool) -> Self {
		self.with_key("uniqueItems", JsonValue::Bool(unique))
	}

	pub fn min_properties(self, min: usize) -> Self {
		self.with_number("minProperties", min as f64)
	}

	pub fn max_properties(self, max: usize) -> Self {
		self.with_number("maxProperties", max as f64)
	}

	pub fn min_contains(self, min: usize) -> Self {
		self.with_number("minContains", min as f64)
	}

	pub fn max_contains(self, max: usize) -> Self {
		self.with_number("maxContains", max as f64)
	}
}

impl Deref for Schema {
	type Target = JsonValue;

	fn deref(&self) -> &JsonValue {
		&self.0
	}
}

impl From<JsonValue> for Schema {
	fn from(value: JsonValue) -> Self {
		Schema(value)
	}
}

impl From<Schema> for JsonValue {
	fn from(value: Schema) -> Self {
		value.0
	}
}

impl Serialize for Schema {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		self.0.serialize(serializer)
	}
}

/// A property of `object()`: required, or made optional with `optional()`.
#[derive(Clone, Debug)]
pub enum Property {
	Required(Schema),
	Optional(Schema),
}

impl From<Schema> for Property {
	fn from(value: Schema) -> Self {
		Property::Required(value)
	}
}

impl From<JsonValue> for Property {
	fn from(value: JsonValue) -> Self {
		Property::Required(Schema(value))
	}
}

/// Marks an `object()` property as optional.
pub fn optional(schema: impl Into<Schema>) -> Property {
	Property::Optional(schema.into())
}

fn leaf(kind: &str) -> Schema {
	let mut object = Map::new();
	object.insert("type".into(), JsonValue::String(kind.into()));
	Schema(JsonValue::Object(object))
}

/// A string, with optional length bounds, pattern and format.
pub fn string() -> Schema {
	leaf("string")
}

/// A number within optional bounds.
pub fn number() -> Schema {
	leaf("number")
}

/// An integer within optional bounds.
pub fn integer() -> Schema {
	leaf("integer")
}

/// A boolean.
pub fn boolean() -> Schema {
	leaf("boolean")
}

/// `null`.
pub fn null_value() -> Schema {
	leaf("null")
}

/// A `Uint8Array` with optional length bounds (an extension of JSON Schema).
pub fn bytes() -> Schema {
	leaf("bytes")
}

/// A bigint within optional bounds (`{ type: "bigint" }`, as TypeBox's `Type.BigInt`).
pub fn bigint() -> Schema {
	leaf("bigint")
}

/// Any value.
pub fn unknown() -> Schema {
	Schema(JsonValue::Object(Map::new()))
}

/// Exactly `value` (a string, number, boolean or null).
pub fn literal(value: JsonValue) -> Schema {
	let mut object = Map::new();
	object.insert("const".into(), value);
	Schema(JsonValue::Object(object))
}

/// One of the given values.
pub fn one_of(values: impl IntoIterator<Item = JsonValue>) -> Schema {
	let mut object = Map::new();
	object.insert("enum".into(), JsonValue::Array(values.into_iter().collect()));
	Schema(JsonValue::Object(object))
}

/// Any of the given schemas. A union of objects tagged by a `literal()` property is checked by the tag.
pub fn union(schemas: impl IntoIterator<Item = Schema>) -> Schema {
	let mut object = Map::new();
	object.insert(
		"anyOf".into(),
		JsonValue::Array(schemas.into_iter().map(Schema::into_json).collect()),
	);
	Schema(JsonValue::Object(object))
}

/// `schema` or `null`.
pub fn nullable(schema: impl Into<Schema>) -> Schema {
	union(vec![schema.into(), null_value()])
}

/// `schema` typed as accepting anything the builders cannot express; the schema is returned as it is.
pub fn unsafe_schema(schema: impl Into<Schema>) -> Schema {
	schema.into()
}

/// An array of `items`, with optional length bounds and unique items.
pub fn array(items: impl Into<Schema>) -> Schema {
	let mut object = Map::new();
	object.insert("type".into(), JsonValue::String("array".into()));
	object.insert("items".into(), items.into().into_json());
	Schema(JsonValue::Object(object))
}

/// A fixed-length array whose items match `items` in order.
pub fn tuple(items: impl IntoIterator<Item = Schema>) -> Schema {
	let items: Vec<Schema> = items.into_iter().collect();
	let mut object = Map::new();
	object.insert("type".into(), JsonValue::String("array".into()));
	object.insert(
		"prefixItems".into(),
		JsonValue::Array(items.iter().map(|schema| schema.0.clone()).collect()),
	);
	object.insert("items".into(), JsonValue::Bool(false));
	object.insert("minItems".into(), JsonValue::from(items.len() as i64));
	Schema(JsonValue::Object(object))
}

/// An object with string keys and values of `value` (a record).
pub fn record(value: impl Into<Schema>) -> Schema {
	let mut object = Map::new();
	object.insert("type".into(), JsonValue::String("object".into()));
	object.insert("additionalProperties".into(), value.into().into_json());
	Schema(JsonValue::Object(object))
}

/// A closed object: the given properties (required unless `optional()`) and no others.
pub fn object(properties: impl IntoIterator<Item = (&'static str, Property)>) -> Schema {
	Schema::object(properties)
}

/// A schema that contains itself, as a tree's children are trees: `build` receives a reference to the schema it
/// returns. `id` becomes the schema's `$id` and the target of the reference.
pub fn recursive(id: &str, build: impl FnOnce(Schema) -> Schema) -> Schema {
	let reference = {
		let mut object = Map::new();
		object.insert("$ref".into(), JsonValue::String(id.into()));
		Schema(JsonValue::Object(object))
	};
	let mut schema = build(reference);
	schema = schema.with_str("$id", id);
	schema
}

/// The properties of `object()`: a schema or an `optional()` schema per name.
pub type Properties = Vec<(&'static str, Property)>;

/// The structural type of an `object()` schema's valid values, as a convenience for tool authors.
pub type StaticObject = Map<String, JsonValue>;

/// The schema type used by `compile`.
pub type SchemaAlias = JsonValue;
