//! Regular expressions shared across all compiled schemas while one still uses them: tool schemas repeat a few
//! patterns many times, and a compiled regex is large once it has run.
//!
//! pi caches weakly (`WeakRef` + `FinalizationRegistry`). Rust stores `Weak<Regex>` entries and prunes entries whose
//! regex was dropped, so a pattern goes with the last schema that uses it, as pi's does. The cache is per thread
//! because a check may run on any thread; one compiled regex per source is shared within the thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use fancy_regex::Regex;

thread_local! {
	static REGEXES: RefCell<HashMap<String, Weak<Regex>>> = RefCell::new(HashMap::new());
}

/// The regular expression of a `pattern` source, shared by source.
///
/// pi compiles patterns as ECMAScript regexes with the `u` flag. The source is translated to Rust's syntax
/// (`ecmascript_source`), which keeps JavaScript's ASCII meaning of `\d`, `\w` and `\s`.
pub fn shared_regex(source: &str) -> Arc<Regex> {
	let translated = ecmascript_source(source);
	REGEXES.with(|cache| {
		let mut cache = cache.borrow_mut();
		if let Some(regex) = cache.get(&translated).and_then(Weak::upgrade) {
			return regex;
		}
		let regex = Arc::new(Regex::new(&translated).unwrap_or_else(|_| Regex::new("(?!)").expect("empty")));
		cache.retain(|_, weak| weak.strong_count() > 0);
		cache.insert(translated, Arc::downgrade(&regex));
		regex
	})
}

/// The number of cached regular expressions (for tests).
pub fn shared_regex_count() -> usize {
	REGEXES.with(|cache| {
		let mut cache = cache.borrow_mut();
		cache.retain(|_, weak| weak.strong_count() > 0);
		cache.len()
	})
}

/// Whether `value` matches `source` (an unanchored search, as `RegExp#test`).
pub fn regex_test(source: &str, value: &str) -> bool {
	shared_regex(source).is_match(value).unwrap_or(false)
}

const JS_SPACE_CLASS: &str =
	r"\t\n\x0B\f\r \x{00a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}";

/// Translates the ECMAScript-character-class shorthands in `source` to their ASCII semantics, which Rust's Unicode
/// regex classes do not share: in JavaScript `\d` is `[0-9]` and `\w` is `[A-Za-z0-9_]`, with or without the `u`
/// flag. Also folds the escapes JavaScript accepts and Rust's regex crate does not (empty classes, `\cX`).
pub fn ecmascript_source(source: &str) -> String {
	let chars: Vec<char> = source.chars().collect();
	let mut out = String::with_capacity(source.len());
	let mut in_class = false;
	let mut i = 0;
	while i < chars.len() {
		let c = chars[i];
		if c == '\\' {
			let Some(next) = chars.get(i + 1).copied() else {
				out.push(c);
				break;
			};
			if next == '\\' {
				out.push_str("\\\\");
				i += 2;
				continue;
			}
			let replaced: Option<String> = match next {
				'd' => Some(if in_class { "0-9".into() } else { "[0-9]".into() }),
				'D' => (!in_class).then(|| "[^0-9]".to_owned()),
				'w' => Some(if in_class {
					"0-9A-Za-z_".into()
				} else {
					"[0-9A-Za-z_]".into()
				}),
				'W' => (!in_class).then(|| "[^0-9A-Za-z_]".to_owned()),
				's' => Some(if in_class {
					JS_SPACE_CLASS.to_owned()
				} else {
					format!("[{JS_SPACE_CLASS}]")
				}),
				'S' => (!in_class).then(|| format!("[^{JS_SPACE_CLASS}]")),
				'c' => match chars.get(i + 2).copied() {
					Some(letter) => {
						let control = (letter.to_ascii_uppercase() as u32) & 0x1f;
						out.push_str(&format!("\\x{{{control:02x}}}"));
						i += 3;
						continue;
					}
					None => {
						out.push_str("\\c");
						i += 2;
						continue;
					}
				},
				'u' => {
					if chars.get(i + 2) == Some(&'{') {
						out.push_str("\\u{");
						i += 3;
						continue;
					}
					let hex: String = chars.iter().skip(i + 2).take(4).collect();
					if hex.len() == 4 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
						out.push_str(&format!("\\u{{{hex}}}"));
						i += 6;
						continue;
					}
					None
				}
				'a' => None,
				_ => {
					out.push('\\');
					out.push(next);
					i += 2;
					continue;
				}
			};
			match replaced {
				Some(text) => out.push_str(&text),
				None => {
					out.push('\\');
					out.push(next);
				}
			}
			i += 2;
			continue;
		}
		if in_class && c == ']' {
			in_class = false;
		} else if !in_class && c == '[' {
			if chars.get(i + 1) == Some(&']') {
				out.push_str("(?!)");
				i += 2;
				continue;
			}
			if chars.get(i + 1) == Some(&'^') && chars.get(i + 2) == Some(&']') {
				out.push_str("(?s:.)");
				i += 3;
				continue;
			}
			in_class = true;
		}
		out.push(c);
		i += 1;
	}
	out
}

/// Compiles an ECMAScript pattern with its ASCII shorthand semantics.
pub fn compile_ecmascript(source: &str) -> Result<Regex, fancy_regex::Error> {
	Regex::new(&ecmascript_source(source))
}

/// Whether `source` is a regular expression ECMAScript accepts with the `u` flag.
pub fn is_ecmascript_regex(source: &str) -> bool {
	for invalid in ["(?P<", "(?P=", "(?#"] {
		if source.contains(invalid) {
			return false;
		}
	}
	let chars: Vec<char> = source.chars().collect();
	let mut i = 0;
	while i + 1 < chars.len() {
		if chars[i] == '\\' {
			if chars[i + 1] == 'a' {
				return false;
			}
			i += 2;
			continue;
		}
		if chars[i] == '(' && chars[i + 1] == '?' {
			let mut j = i + 2;
			while j < chars.len() && "imsxuU".contains(chars[j]) {
				j += 1;
			}
			if j > i + 2 && chars.get(j) != Some(&':') {
				return false;
			}
		}
		i += 1;
	}
	compile_ecmascript(source).is_ok()
}
