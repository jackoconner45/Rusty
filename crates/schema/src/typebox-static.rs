//! Port of `packages/schema/src/typebox-static.ts`.
//!
//! The reference module is purely type-level: `TypeBoxStatic<S>` maps TypeBox's `'~kind'`/`'~unsafe'` markers to
//! TypeScript's static value types, and has no runtime behavior. Rust's builders return untyped JSON Schema
//! values (`Schema`), so there is no static type layer to map; schemas built by TypeBox or these builders validate
//! and coerce identically through the runtime compiler. The TypeScript tests in `typebox-static.test.ts` are
//! compile-time type assertions only.
