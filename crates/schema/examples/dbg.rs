use rusty_schema::value::Value;
use serde_json::json;

fn main() {
	let schema = json!({
		"$id": "https://test.json-schema.org/dynamic-ref-avoids-root-of-each-schema/base",
		"$ref": "first#/$defs/stuff",
		"$defs": {
			"first": { "$id": "first", "$defs": {
				"stuff": { "$ref": "second#/$defs/stuff" },
				"length": { "maxLength": 1 }
			}},
			"second": { "$id": "second", "$defs": {
				"stuff": { "$ref": "third#/$defs/stuff" },
				"length": { "$dynamicAnchor": "length", "maxLength": 2 }
			}},
			"third": { "$id": "third", "$defs": {
				"stuff": { "$dynamicRef": "#length" },
				"length": { "$dynamicAnchor": "length", "maxLength": 3 }
			}}
		}
	});
	let v = rusty_schema::compile(&schema).expect("compile");
	for data in ["hi", "hey", "hello"] {
		println!(
			"{data:?} -> {} {:?}",
			v.check(&Value::from(&json!(data))),
			v.errors(&Value::from(&json!(data)))
		);
	}
}
