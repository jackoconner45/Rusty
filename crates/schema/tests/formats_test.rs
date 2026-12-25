//! Ported from `packages/schema/test/validator.test.ts`'s format coverage and the JSON-Schema-Test-Suite format
//! cases that pin ECMAScript semantics.

use rusty_schema::formats::typebox::*;

#[test]
fn ecmascript_regex() {
	assert!(regex::is_regex("[]"));
	assert!(regex::is_regex("[^]"));
	assert!(regex::is_regex("\\cA"));
	assert!(!regex::is_regex("\\a"));
	assert!(!regex::is_regex("(?P<name>x)"));
	assert!(!regex::is_regex("(?i)abc"));
}

#[test]
fn dates() {
	assert!(date::is_date("2020-02-29"));
	assert!(!date::is_date("2021-02-29"));
	assert!(!date::is_date("2100-02-29"));
	assert!(date::is_date("2000-02-29"));
	assert!(!date::is_date("২০২০-০১-০১"));
}

#[test]
fn times_and_date_times() {
	assert!(time::is_time("23:59:59Z"));
	assert!(!time::is_time("24:00:00Z"));
	assert!(date_time::is_date_time("2020-12-12T20:20:40+00:00"));
	assert!(!date_time::is_date_time("2020-12-12T20:20:40"));
}

#[test]
fn addresses() {
	assert!(ipv4::is_ipv4("192.168.0.1"));
	assert!(!ipv4::is_ipv4("২৫৬.0.0.1"));
	assert!(ipv6::is_ipv6("::1"));
	assert!(email::is_email("a@example.com"));
	assert!(uuid::is_uuid("123e4567-e89b-12d3-a456-426614174000"));
	assert!(hostname::is_hostname("example.com"));
	assert!(idn_hostname::is_idn_hostname("münich.de"));
	assert!(url::is_url("https://example.com"));
	assert!(json_pointer::is_json_pointer("/a~1b"));
	assert!(!json_pointer::is_json_pointer("a/b"));
}
