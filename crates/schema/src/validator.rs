//! `compile`: a schema to a `Validator`, whose `check` is the fast boolean path and whose `errors` explains
//! failures.

use std::sync::{Mutex, OnceLock};

use serde_json::Value as JsonValue;

use crate::coerce::Coercer;
use crate::compiler::Compiler;
use crate::explain::Explainer;
use crate::types::{Check, CompileOptions, JsonSchema, ParseResult, SchemaError, ValidationError};
use crate::value::Value;

/// Compiles `schema` into a `Validator` with default options.
pub fn compile(schema: &JsonSchema) -> Result<Validator, SchemaError> {
	Validator::new(schema, CompileOptions::default())
}

/// Compiles `schema` into a validator that also coerces and parses loosely typed input.
pub fn compile_coercing(schema: &JsonSchema, options: CompileOptions) -> Result<CoercingValidator, SchemaError> {
	Ok(CoercingValidator {
		validator: Validator::new(schema, options)?,
		coercer: OnceLock::new(),
	})
}

/// A compiled schema.
///
/// The schema is read, never modified. Errors are built on the first failure, so a validator whose values always
/// pass never pays for them.
pub struct Validator {
	schema: JsonSchema,
	options: CompileOptions,
	check: Check,
	compiler: Compiler,
}

impl Validator {
	pub fn new(schema: &JsonSchema, options: CompileOptions) -> Result<Self, SchemaError> {
		let compiler = Compiler::new(schema, &options);
		let check = compiler.root()?;
		Ok(Validator {
			schema: schema.clone(),
			options,
			check,
			compiler,
		})
	}

	/// The schema this validator was compiled from.
	pub fn schema(&self) -> &JsonSchema {
		&self.schema
	}

	pub fn options(&self) -> &CompileOptions {
		&self.options
	}

	/// Whether `value` is valid.
	pub fn check(&self, value: &Value) -> bool {
		(self.check)(value)
	}

	/// The check as a plain function, which may be passed around without its validator.
	pub fn check_fn(&self) -> Check {
		self.check.clone()
	}

	/// Why `value` is invalid: one error per failing keyword, `[]` when it is valid.
	pub fn errors(&self, value: &Value) -> Vec<ValidationError> {
		if self.check(value) {
			return Vec::new();
		}
		Explainer::new(self.compiler.clone(), &self.schema).errors(value)
	}

	/// `value` itself when it is valid, else its errors: check and errors in one result, without coercion.
	pub fn validate(&self, value: &Value) -> ParseResult<Value> {
		if self.check(value) {
			ParseResult::Ok { value: value.clone() }
		} else {
			ParseResult::Err {
				errors: self.errors(value),
			}
		}
	}

	pub fn compiler(&self) -> &Compiler {
		&self.compiler
	}
}

/// A validator compiled with coercion: it also coerces loosely typed input towards the schema.
pub struct CoercingValidator {
	validator: Validator,
	coercer: OnceLock<Mutex<Coercer>>,
}

impl CoercingValidator {
	pub fn check(&self, value: &Value) -> bool {
		self.validator.check(value)
	}

	pub fn check_fn(&self) -> Check {
		self.validator.check_fn()
	}

	pub fn errors(&self, value: &Value) -> Vec<ValidationError> {
		self.validator.errors(value)
	}

	pub fn validate(&self, value: &Value) -> ParseResult<Value> {
		self.validator.validate(value)
	}

	pub fn schema(&self) -> &JsonSchema {
		self.validator.schema()
	}

	fn coercer(&self) -> std::sync::MutexGuard<'_, Coercer> {
		self.coercer
			.get_or_init(|| {
				Mutex::new(Coercer::new(
					self.validator.compiler.clone(),
					self.validator.schema.clone(),
				))
			})
			.lock()
			.expect("coercer")
	}

	/// `value` coerced towards the schema: numeric strings to numbers, `"true"` to `true`, a single value to a
	/// one-item array, an optional `null` dropped, the first union branch the value converts to.
	pub fn coerce(&self, value: &Value) -> Value {
		self.coercer().coerce(value)
	}

	/// The TypeBox conversion pass alone.
	pub fn convert_only(&self, value: &Value) -> Value {
		self.coercer().convert_only(value)
	}

	/// Coerces `value`, then checks it: the coerced value when it is valid, else its errors.
	pub fn parse(&self, value: &Value) -> ParseResult<Value> {
		let coerced = self.coerce(value);
		self.validator.validate(&coerced)
	}
}

/// Whether `value` is valid for `schema`.
pub fn is_valid(schema: &JsonSchema, value: &Value) -> Result<bool, SchemaError> {
	Ok(compile(schema)?.check(value))
}

/// The compact JSON text of a runtime value.
pub fn json_text(value: &Value) -> String {
	value.json_text()
}

/// Parse a JSON text into a runtime value.
pub fn parse_value(text: &str) -> Result<Value, serde_json::Error> {
	serde_json::from_str::<JsonValue>(text).map(Value::from)
}
