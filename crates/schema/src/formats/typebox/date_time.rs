//! `date-time` format check, ported from TypeBox 1.3.27 (MIT).

use crate::formats::typebox::date::is_date;
use crate::formats::typebox::time::is_time;

/// An ISO 8601 date-time string: a date, `T`, and a time with its offset.
pub fn is_date_time(value: &str) -> bool {
	let parts: Vec<&str> = value.split(['T', 't']).collect();
	parts.len() == 2 && is_date(parts[0]) && is_time(parts[1])
}
