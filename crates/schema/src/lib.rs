//! Port of `packages/schema`: JSON Schema validation for the subset of drafts 2020-12 and 7 that pi uses, without
//! `eval`. `compile` turns a schema into a `Validator` once; its `check` is the fast boolean path and `errors`
//! explains failures. Builders return plain JSON Schema values typed after what they accept.

#![deny(unsafe_code)]

include!("index.rs");
