//! `time` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const SOURCE: &str = r#"^(\d\d):(\d\d):(\d\d)(?:\.\d+)?(?:([Zz])|([+-])(\d\d):(\d\d))?$"#;

static PATTERN: LazyLock<Regex> =
	LazyLock::new(|| crate::shared::compile_ecmascript(SOURCE).expect("valid time pattern"));

/// An ISO time string; with `strict_time_zone` the offset or `Z` is required.
pub fn is_time(value: &str) -> bool {
	is_time_with(value, true)
}

pub fn is_time_with(value: &str, strict_time_zone: bool) -> bool {
	let Ok(matches) = PATTERN.captures(value) else {
		return false;
	};
	let Some(matches) = matches else {
		return false;
	};
	let group = |i: usize| matches.get(i).map(|m| m.as_str());
	if strict_time_zone && group(4).is_none() && group(5).is_none() {
		return false;
	}
	let hour: i32 = group(1).and_then(|s| s.parse().ok()).unwrap_or(0);
	let minute: i32 = group(2).and_then(|s| s.parse().ok()).unwrap_or(0);
	let second: i32 = group(3).and_then(|s| s.parse().ok()).unwrap_or(0);
	if hour > 23 || minute > 59 || second > 60 {
		return false;
	}
	if group(5).is_some() {
		let tz_hour: i32 = group(6).and_then(|s| s.parse().ok()).unwrap_or(0);
		let tz_minute: i32 = group(7).and_then(|s| s.parse().ok()).unwrap_or(0);
		if tz_hour > 23 || tz_minute > 59 {
			return false;
		}
	}
	if second < 60 {
		return true;
	}
	// Leap second handling: must normalize to 23:59:60 UTC (1439 total UTC minutes).
	let tz_sign = if group(5) == Some("-") { -1 } else { 1 };
	let tz_hour: i32 = group(6).and_then(|s| s.parse().ok()).unwrap_or(0);
	let tz_minute: i32 = group(7).and_then(|s| s.parse().ok()).unwrap_or(0);
	let total_utc_minutes = hour * 60 + minute - tz_sign * (tz_hour * 60 + tz_minute);
	((total_utc_minutes % 1440) + 1440) % 1440 == 1439
}
