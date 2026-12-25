//! UTC timestamp helpers used by session files.
//!
//! The reference uses `new Date().toISOString()`; this reproduces that exact
//! `YYYY-MM-DDTHH:MM:SS.sssZ` shape without pulling in a date crate.

use std::time::{SystemTime, UNIX_EPOCH};

/// Format a `SystemTime` as an ISO-8601 UTC timestamp with millisecond
/// precision, matching JavaScript's `toISOString()`.
pub fn to_iso_string(time: SystemTime) -> String {
	let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
	let total_seconds = duration.as_secs() as i64;
	let millis = duration.subsec_millis();
	let days = total_seconds.div_euclid(86_400);
	let seconds_of_day = total_seconds.rem_euclid(86_400);
	let (year, month, day) = civil_from_days(days);
	let hour = seconds_of_day / 3600;
	let minute = (seconds_of_day % 3600) / 60;
	let second = seconds_of_day % 60;
	format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Current wall-clock time as an ISO-8601 UTC timestamp.
pub fn now_iso() -> String {
	to_iso_string(SystemTime::now())
}

/// Parse an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS[.sss]Z`) into
/// milliseconds since the Unix epoch, like `Date.parse`. Returns `None` for
/// timestamps this port does not produce.
pub fn parse_iso_ms(value: &str) -> Option<i64> {
	let trimmed = value.trim();
	let rest = trimmed.strip_suffix('Z')?;
	let (date, time) = rest.split_once('T')?;
	let mut date_parts = date.split('-');
	let year: i64 = date_parts.next()?.parse().ok()?;
	let month: u32 = date_parts.next()?.parse().ok()?;
	let day: u32 = date_parts.next()?.parse().ok()?;
	let mut time_parts = time.split(':');
	let hour: i64 = time_parts.next()?.parse().ok()?;
	let minute: i64 = time_parts.next()?.parse().ok()?;
	let seconds_part = time_parts.next()?;
	let (second_text, millis) = match seconds_part.split_once('.') {
		Some((seconds, fraction)) => {
			let mut fraction = fraction.to_string();
			fraction.truncate(3);
			while fraction.len() < 3 {
				fraction.push('0');
			}
			(seconds, fraction.parse::<i64>().ok()?)
		}
		None => (seconds_part, 0),
	};
	let second: i64 = second_text.parse().ok()?;
	let days = days_from_civil(year, month, day);
	Some(((days * 86_400 + hour * 3600 + minute * 60 + second) * 1000) + millis)
}

/// Days since 1970-01-01 for a civil date. Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
	let year = if month <= 2 { year - 1 } else { year };
	let era = if year >= 0 { year } else { year - 399 } / 400;
	let year_of_era = year - era * 400;
	let month_prime = if month > 2 { month as i64 - 3 } else { month as i64 + 9 };
	let day_of_year = (153 * month_prime + 2) / 5 + day as i64 - 1;
	let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
	era * 146_097 + day_of_era - 719_468
}

/// Convert days since 1970-01-01 to a civil (year, month, day) date.
/// Howard Hinnant's `civil_from_days` algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
	let z = days + 719_468;
	let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
	let day_of_era = z - era * 146_097;
	let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
	let year = year_of_era + era * 400;
	let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
	let month_prime = (5 * day_of_year + 2) / 153;
	let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
	let month = if month_prime < 10 {
		month_prime + 3
	} else {
		month_prime - 9
	} as u32;
	let year = if month <= 2 { year + 1 } else { year };
	(year, month, day)
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::time::Duration;

	#[test]
	fn epoch_formats_correctly() {
		assert_eq!(to_iso_string(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
	}

	#[test]
	fn parses_iso_timestamps() {
		assert_eq!(parse_iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
		assert_eq!(parse_iso_ms("2024-12-24T00:26:40.123Z"), Some(1_735_000_000_123));
		assert_eq!(parse_iso_ms("nope"), None);
	}

	#[test]
	fn known_timestamp() {
		let time = UNIX_EPOCH + Duration::from_millis(1_735_000_000_123);
		assert_eq!(to_iso_string(time), "2024-12-24T00:26:40.123Z");
	}
}
