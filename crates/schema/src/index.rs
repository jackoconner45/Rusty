// Public exports of the schema package, ported from `packages/schema/src/index.ts`.
pub mod annotations;
pub mod builders;
pub mod checks;
pub mod coerce;
pub mod compiler;
pub mod explain;
#[path = "formats/index.rs"]
pub mod formats;
pub mod resolver;
pub mod shared;
pub mod types;
pub mod validator;
#[path = "typebox-static.rs"]
pub mod typebox_static;
pub mod value;

pub use builders::{
	Property, Schema, StaticObject, array, bigint, boolean, bytes, integer, literal, nullable, number, object, one_of,
	optional, record, recursive, string, tuple, union, unknown, unsafe_schema,
};
pub use checks::{deep_equal, deep_equal as equal};
pub use formats::formats;
pub use types::{
	Check, CompileOptions, Draft, FormatCheck, JsonSchema, ParseResult, SchemaError, UnresolvedRefs, ValidationError,
};
pub use validator::{CoercingValidator, Validator, compile, compile_coercing, is_valid, parse_value};
pub use value::Value;
