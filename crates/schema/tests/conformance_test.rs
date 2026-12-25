//! The official JSON-Schema-Test-Suite, drafts 2020-12 and 7: every test, including optional and format tests.
//! A test listed in KNOWN_FAILURES must fail; when one starts passing, remove it from the list.
//!
//! The fixtures are the vendored copies in the reference checkout (`packages/schema/test/fixtures`). Set
//! `RUSTY_SCHEMA_FIXTURES` to run them from another location; without the directory the test is skipped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusty_schema::value::Value;
use rusty_schema::{CompileOptions, Draft, Validator};
use serde_json::Value as JsonValue;

const KNOWN_FAILURES: &[&str] = &[
	// Vocabularies switched off by a custom meta-schema are not supported.
	"draft2020-12/vocabulary > schema that uses custom metaschema with with no validation vocabulary > no validation: invalid number, but it still validates",
	"draft2020-12/optional/format-assertion > schema that uses custom metaschema with format-assertion: false > format-assertion: false: invalid string",
	"draft2020-12/optional/format-assertion > schema that uses custom metaschema with format-assertion: true > format-assertion: true: invalid string",
	// A $ref to a document of another draft is evaluated with the compile's draft.
	"draft2020-12/optional/cross-draft > refs to historic drafts are processed as historic drafts > first item not a string is valid",
	"draft7/optional/cross-draft > refs to future drafts are processed as future drafts > missing bar is invalid",
	// contentMediaType and contentEncoding are annotations.
	"draft7/optional/content > validation of string-encoded content based on media type > an invalid JSON document",
	"draft7/optional/content > validation of binary string-encoding > an invalid base64 string (% is not a valid character)",
	"draft7/optional/content > validation of binary-encoded media type documents > a validly-encoded invalid JSON document",
	"draft7/optional/content > validation of binary-encoded media type documents > an invalid base64 string that is valid JSON",
];

fn fixtures_root() -> Option<PathBuf> {
	if let Ok(path) = std::env::var("RUSTY_SCHEMA_FIXTURES") {
		return Some(PathBuf::from(path));
	}
	let path = PathBuf::from("/home/malachi/pi/packages/schema/test/fixtures");
	path.is_dir().then_some(path)
}

fn json_files(dir: &Path, out: &mut Vec<PathBuf>) {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		let path = entry.path();
		if path.is_dir() {
			json_files(&path, out);
		} else if path.extension().is_some_and(|ext| ext == "json") {
			out.push(path);
		}
	}
}

fn read_json(path: &Path) -> JsonValue {
	serde_json::from_str(&std::fs::read_to_string(path).expect("readable")).expect("valid json")
}

fn suite_schemas(root: &Path) -> HashMap<String, JsonValue> {
	let mut schemas = HashMap::new();
	let remotes = root.join("json-schema-test-suite").join("remotes");
	let mut files = Vec::new();
	json_files(&remotes, &mut files);
	for path in files {
		let relative = path.strip_prefix(&remotes).expect("under remotes");
		let name = relative.to_string_lossy().replace('\\', "/");
		schemas.insert(format!("http://localhost:1234/{name}"), read_json(&path));
	}
	let meta = root.join("meta-schemas");
	schemas.insert(
		"http://json-schema.org/draft-07/schema".into(),
		read_json(&meta.join("draft-07-schema.json")),
	);
	schemas.insert(
		"https://json-schema.org/draft/2020-12/schema".into(),
		read_json(&meta.join("draft2020-12-schema.json")),
	);
	for vocabulary in [
		"core",
		"applicator",
		"unevaluated",
		"validation",
		"meta-data",
		"format-annotation",
		"content",
	] {
		schemas.insert(
			format!("https://json-schema.org/draft/2020-12/meta/{vocabulary}"),
			read_json(&meta.join(format!("draft2020-12-meta-{vocabulary}.json"))),
		);
	}
	schemas
}

#[test]
fn passes_the_json_schema_test_suite() {
	let Some(root) = fixtures_root() else {
		eprintln!("JSON-Schema-Test-Suite fixtures not found; skipping");
		return;
	};
	let schemas = suite_schemas(&root);
	let tests_root = root.join("json-schema-test-suite").join("tests");
	let mut failures: Vec<String> = Vec::new();
	let mut passed = 0usize;
	for (directory, draft) in [("draft2020-12", Draft::Draft202012), ("draft7", Draft::Draft7)] {
		let mut files = Vec::new();
		json_files(&tests_root.join(directory), &mut files);
		files.sort();
		for path in files {
			let relative = path
				.strip_prefix(&tests_root)
				.expect("under tests")
				.to_string_lossy()
				.replace('\\', "/");
			let name = relative.trim_end_matches(".json").to_owned();
			let groups = read_json(&path);
			let Some(groups) = groups.as_array() else {
				continue;
			};
			let with_formats = name.contains("/optional/format/");
			for group in groups {
				let group_description = group["description"].as_str().unwrap_or("");
				let schema = &group["schema"];
				let options = CompileOptions::default().draft(draft).schemas(schemas.clone());
				let options = if with_formats {
					options.formats(rusty_schema::formats::formats())
				} else {
					options
				};
				let validator: Result<Validator, _> = rusty_schema::Validator::new(schema, options);
				let Some(tests) = group["tests"].as_array() else {
					continue;
				};
				for test in tests {
					let description = test["description"].as_str().unwrap_or("");
					let known = KNOWN_FAILURES
						.iter()
						.any(|entry| *entry == format!("{name} > {group_description} > {description}"));
					let data = Value::from(&test["data"]);
					let expected = test["valid"].as_bool().unwrap_or(false);
					let actual = match &validator {
						Ok(validator) => {
							let check = validator.check_fn();
							check(&data)
						}
						Err(_) => false,
					};
					if actual == expected {
						if known {
							failures.push(format!(
								"known failure started passing: {name} > {group_description} > {description}"
							));
						}
						passed += 1;
					} else if !known {
						failures.push(format!("{name} > {group_description} > {description}"));
					}
					// Errors agree with check for every value.
					if let Ok(validator) = &validator {
						let errors_agree = validator.errors(&data).is_empty() == actual;
						if !errors_agree {
							failures.push(format!(
								"errors disagree with check: {name} > {group_description} > {description}"
							));
						}
					}
				}
			}
		}
	}
	if !failures.is_empty() {
		for failure in &failures {
			eprintln!("{failure}");
		}
		panic!("{} conformance failures ({} passed)", failures.len(), passed);
	}
}
