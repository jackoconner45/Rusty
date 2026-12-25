//! Public types: the schema accepted by `compile`, its options, and the errors a failed value produces.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::value::Value;

/// A JSON Schema: `true`, `false` or a schema object. Schemas come from tool definitions, MCP servers and other
/// untrusted sources, so `compile` reads every keyword defensively instead of trusting a static shape.
pub type JsonSchema = JsonValue;

/// A format check: whether `value` (a string) has the format.
pub type FormatCheck = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// A compiled boolean check.
pub type Check = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

/// The draft whose semantics apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Draft {
	#[default]
	Draft202012,
	Draft7,
}

/// What a `$ref` that names nothing does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnresolvedRefs {
	/// `compile` fails.
	#[default]
	Throw,
	/// Compiles as `false`, so only values at that place fail, with the error "unresolved reference".
	Reject,
}

/// Options of `compile`.
#[derive(Clone, Default)]
pub struct CompileOptions {
	pub draft: Draft,
	/// Format name to check. Without it `format` is an annotation, as draft 2020-12 specifies.
	pub formats: Option<HashMap<String, FormatCheck>>,
	/// Schema documents by URI, for `$ref`s to other documents.
	pub schemas: HashMap<String, JsonSchema>,
	pub unresolved_refs: UnresolvedRefs,
}

impl CompileOptions {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn draft(mut self, draft: Draft) -> Self {
		self.draft = draft;
		self
	}

	pub fn formats(mut self, formats: HashMap<String, FormatCheck>) -> Self {
		self.formats = Some(formats);
		self
	}

	pub fn schemas(mut self, schemas: HashMap<String, JsonSchema>) -> Self {
		self.schemas = schemas;
		self
	}

	pub fn unresolved_refs(mut self, unresolved: UnresolvedRefs) -> Self {
		self.unresolved_refs = unresolved;
		self
	}
}

/// The result of `parse`: the coerced value when it is valid, else the errors of the coerced value.
#[derive(Clone, Debug, PartialEq)]
pub enum ParseResult<T> {
	Ok { value: T },
	Err { errors: Vec<ValidationError> },
}

impl<T> ParseResult<T> {
	pub fn is_ok(&self) -> bool {
		matches!(self, ParseResult::Ok { .. })
	}

	pub fn value(self) -> Option<T> {
		match self {
			ParseResult::Ok { value } => Some(value),
			ParseResult::Err { .. } => None,
		}
	}

	pub fn errors(&self) -> &[ValidationError] {
		match self {
			ParseResult::Ok { .. } => &[],
			ParseResult::Err { errors } => errors,
		}
	}
}

/// One failure of a value: where it is (a JSON Pointer, "" for the value itself), the failing keyword and a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ValidationError {
	pub path: String,
	pub keyword: String,
	pub message: String,
}

impl ValidationError {
	pub fn new(path: impl Into<String>, keyword: impl Into<String>, message: impl Into<String>) -> Self {
		Self {
			path: path.into(),
			keyword: keyword.into(),
			message: message.into(),
		}
	}
}

/// Errors `compile` reports: a malformed schema or a `$ref` that names nothing.
#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum SchemaError {
	#[error("A schema must be an object or a boolean, got {0}")]
	Malformed(String),
	#[error("{0}")]
	UnresolvedRef(String),
}
