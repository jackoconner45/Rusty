//! Ported from `packages/schema/test/shared.test.ts`: shared checks and weakly cached patterns.

use std::sync::Arc;

use rusty_schema::compile;
use rusty_schema::shared::{shared_regex, shared_regex_count};
use serde_json::json;

#[test]
fn share_the_module_level_check_of_a_bare_type() {
	let a = compile(&json!({ "type": "string", "description": "a" })).expect("compile");
	let b = compile(&json!({ "type": "string", "title": "b" })).expect("compile");
	assert!(Arc::ptr_eq(&a.check_fn(), &b.check_fn()));
}

#[test]
fn share_a_patterns_regular_expression_and_drop_it_with_the_last_schema_that_uses_it() {
	let _ = shared_regex_count();
	let before = shared_regex_count();
	let validators: Vec<_> = (0..50)
		.map(|i| compile(&json!({ "type": "string", "pattern": format!("^unique-{i}$") })).expect("compile"))
		.collect();
	let again = compile(&json!({ "type": "string", "pattern": "^unique-0$" })).expect("compile");
	assert_eq!(shared_regex_count(), before + 50);
	assert!(again.check(&rusty_schema::Value::String("unique-0".into())));
	drop(validators);
	// `again` still uses ^unique-0$; the other 49 patterns are gone.
	assert_eq!(shared_regex_count(), before + 1);
	assert!(again.check(&rusty_schema::Value::String("unique-0".into())));
	let _ = shared_regex("^unique-0$");
}
