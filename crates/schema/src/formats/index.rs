//! The format checks of JSON Schema 2020-12, for `compile`'s `formats` option. An optional entry point: schemas
//! compiled without it treat `format` as an annotation and do not bundle these checks.
//!
//! The checks are adapted from TypeBox 1.3.27 (MIT).

#[path = "typebox/mod.rs"]
pub mod typebox;

use std::collections::HashMap;
use std::sync::Arc;

use crate::types::FormatCheck;

use typebox::{
	date::is_date, date_time::is_date_time, duration::is_duration, email::is_email, hostname::is_hostname,
	idn_email::is_idn_email, idn_hostname::is_idn_hostname, ipv4::is_ipv4, ipv6::is_ipv6, iri::is_iri,
	iri_reference::is_iri_reference, json_pointer::is_json_pointer,
	json_pointer_uri_fragment::is_json_pointer_uri_fragment, regex::is_regex,
	relative_json_pointer::is_relative_json_pointer, time::is_time, uri::is_uri, uri_reference::is_uri_reference,
	uri_template::is_uri_template, url::is_url, uuid::is_uuid,
};

fn check(function: fn(&str) -> bool) -> FormatCheck {
	Arc::new(function)
}

/// Every format JSON Schema 2020-12 defines, by name, plus `url` and `json-pointer-uri-fragment`, which TypeBox and
/// ajv-formats also check.
pub fn formats() -> HashMap<String, FormatCheck> {
	let mut formats: HashMap<String, FormatCheck> = HashMap::new();
	formats.insert("date".into(), check(is_date));
	formats.insert("date-time".into(), check(is_date_time));
	formats.insert("duration".into(), check(is_duration));
	formats.insert("email".into(), check(is_email));
	formats.insert("hostname".into(), check(is_hostname));
	formats.insert("idn-email".into(), check(is_idn_email));
	formats.insert("idn-hostname".into(), check(is_idn_hostname));
	formats.insert("ipv4".into(), check(is_ipv4));
	formats.insert("ipv6".into(), check(is_ipv6));
	formats.insert("iri".into(), check(is_iri));
	formats.insert("iri-reference".into(), check(is_iri_reference));
	formats.insert("json-pointer".into(), check(is_json_pointer));
	formats.insert("json-pointer-uri-fragment".into(), check(is_json_pointer_uri_fragment));
	formats.insert("regex".into(), check(is_regex));
	formats.insert("relative-json-pointer".into(), check(is_relative_json_pointer));
	formats.insert("time".into(), check(is_time));
	formats.insert("uri".into(), check(is_uri));
	formats.insert("uri-reference".into(), check(is_uri_reference));
	formats.insert("uri-template".into(), check(is_uri_template));
	formats.insert("url".into(), check(is_url));
	formats.insert("uuid".into(), check(is_uuid));
	formats
}
