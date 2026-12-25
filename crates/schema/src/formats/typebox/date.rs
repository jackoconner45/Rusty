//! `date` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const SOURCE: &str = r"^([0-9]{4})-([0-9]{2})-([0-9]{2})$";

static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(SOURCE).expect("valid date pattern"));

const DAYS: [i32; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn is_leap_year(year: i32) -> bool {
	year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// An ISO 8601 date component string.
pub fn is_date(value: &str) -> bool {
	let Ok(Some(matches)) = PATTERN.captures(value) else {
		return false;
	};
	let group = |i: usize| matches.get(i).and_then(|m| m.as_str().parse::<i32>().ok()).unwrap_or(0);
	let (year, month, day) = (group(1), group(2), group(3));
	if !(1..=12).contains(&month) {
		return false;
	}
	let max_day = if month == 2 && is_leap_year(year) {
		29
	} else {
		DAYS[month as usize]
	};
	(1..=max_day).contains(&day)
}
