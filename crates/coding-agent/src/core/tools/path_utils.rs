//! Port of `packages/coding-agent/src/core/tools/path-utils.ts`.

use std::path::Path;
use unicode_normalization::UnicodeNormalization;

use tokio_util::sync::CancellationToken;

use crate::core::tools::tool::ToolError;
use crate::utils::paths::{PathInputOptions, normalize_path, resolve_path};

const NARROW_NO_BREAK_SPACE: char = '\u{202F}';
fn is_unicode_space(c: char) -> bool {
	matches!(
		c,
		'\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
	)
}

/// Whether the path exists (any type), ignoring permission errors like `access(F_OK)`.
pub fn path_exists(file_path: &str) -> bool {
	Path::new(file_path).exists()
}

/// `filePath` with `~` expanded.
pub fn expand_path(file_path: &str) -> String {
	normalize_path(file_path, &PathInputOptions::default())
}

/// Resolve a path relative to `cwd`.
pub fn resolve_to_cwd(file_path: &str, cwd: &str) -> String {
	resolve_path(file_path, cwd, &PathInputOptions::default())
}

/// One spelling of a path a tool was given, and where it places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCandidate {
	pub spelling: String,
	pub absolute_path: String,
}

/// Candidate spellings to try for an existing entry, deduplicated by place.
pub fn read_candidates(file_path: &str, cwd: &str) -> Vec<PathCandidate> {
	let mut candidates: Vec<PathCandidate> = Vec::new();
	for spelling in spellings(file_path) {
		let absolute_path = resolve_to_cwd(&spelling, cwd);
		if !candidates
			.iter()
			.any(|candidate| candidate.absolute_path == absolute_path)
		{
			candidates.push(PathCandidate {
				spelling,
				absolute_path,
			});
		}
	}
	candidates
}

fn spellings(file_path: &str) -> Vec<String> {
	if file_path.starts_with("file://") {
		let mut result = vec![file_path.to_string()];
		result.extend(url_forms(file_path));
		result
	} else {
		forms(file_path)
	}
}

fn hex_value(byte: u8) -> Option<u8> {
	match byte {
		b'0'..=b'9' => Some(byte - b'0'),
		b'a'..=b'f' => Some(byte - b'a' + 10),
		b'A'..=b'F' => Some(byte - b'A' + 10),
		_ => None,
	}
}

fn percent_decode_component(value: &str) -> Option<String> {
	let bytes = value.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut index = 0;
	while index < bytes.len() {
		if bytes[index] == b'%' {
			if index + 2 >= bytes.len() {
				return None;
			}
			let high = hex_value(bytes[index + 1])?;
			let low = hex_value(bytes[index + 2])?;
			out.push(high * 16 + low);
			index += 3;
		} else {
			out.push(bytes[index]);
			index += 1;
		}
	}
	String::from_utf8(out).ok()
}

fn encode_uri_component(value: &str) -> String {
	let mut out = String::new();
	for byte in value.as_bytes() {
		let ch = *byte as char;
		if byte.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')') {
			out.push(ch);
		} else {
			out.push_str(&format!("%{:02X}", byte));
		}
	}
	out
}

fn url_forms(href: &str) -> Vec<String> {
	let Ok(url) = reqwest::Url::parse(href) else {
		return Vec::new();
	};
	let Some(segments) = url.path_segments() else {
		return Vec::new();
	};
	let decoded: Vec<String> = segments
		.map(|segment| percent_decode_component(segment).unwrap_or_else(|| segment.to_string()))
		.collect();
	if decoded.is_empty() {
		return Vec::new();
	}
	let name_forms: Vec<Vec<String>> = decoded.iter().map(|name| forms(name)).collect();
	let form_count = name_forms[0].len();
	let mut changed = Vec::new();
	let mut seen = std::collections::HashSet::new();
	for form in 1..form_count {
		if name_forms.iter().all(|names| names.get(form) == names.first()) {
			continue;
		}
		let encoded = name_forms
			.iter()
			.map(|names| {
				encode_uri_component(names.get(form).unwrap_or(&names[0]))
					.replace("%3A", ":")
					.replace("%3a", ":")
			})
			.collect::<Vec<_>>();
		let mut varied = url.clone();
		let mut path = String::new();
		for segment in encoded {
			path.push('/');
			path.push_str(&segment);
		}
		if path.is_empty() {
			path.push('/');
		}
		varied.set_path(&path);
		let value = varied.to_string();
		if seen.insert(value.clone()) {
			changed.push(value);
		}
	}
	changed
}

fn forms(path: &str) -> Vec<String> {
	let mut result = variants(path);
	result.extend(variants(&replace_unicode_spaces(path)));
	result
}

fn replace_unicode_spaces(path: &str) -> String {
	path.chars()
		.map(|c| if is_unicode_space(c) { ' ' } else { c })
		.collect()
}

fn variants(file_path: &str) -> Vec<String> {
	let decomposed: String = file_path.nfd().collect();
	vec![
		file_path.to_string(),
		replace_ampm_space(file_path),
		decomposed.clone(),
		file_path.replace('\'', "\u{2019}"),
		decomposed.replace('\'', "\u{2019}"),
	]
}

fn replace_ampm_space(path: &str) -> String {
	// Insert a narrow no-break space before ` AM.` / ` PM.` (case-insensitive).
	let mut result = String::with_capacity(path.len());
	let chars: Vec<char> = path.chars().collect();
	let mut index = 0;
	while index < chars.len() {
		if chars[index] == ' '
			&& index + 3 < chars.len()
			&& matches!(chars[index + 1], 'A' | 'a' | 'P' | 'p')
			&& matches!(chars[index + 2], 'M' | 'm')
			&& chars[index + 3] == '.'
		{
			result.push(NARROW_NO_BREAK_SPACE);
			result.push(chars[index + 1]);
			result.push(chars[index + 2]);
			result.push(chars[index + 3]);
			index += 4;
			continue;
		}
		result.push(chars[index]);
		index += 1;
	}
	result
}

/// What [`find_existing`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathLookup<T> {
	Unchecked {
		candidate: PathCandidate,
	},
	Found {
		candidate: PathCandidate,
		answer: T,
	},
	Missing {
		candidate: PathCandidate,
		absence: Option<ProbeError>,
	},
	Failed {
		candidate: PathCandidate,
		error: String,
	},
}

/// A probe error distinguishing absence from a real failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeError {
	pub absent: bool,
	pub message: String,
}

impl ProbeError {
	pub fn absence() -> Self {
		Self {
			absent: true,
			message: "ENOENT".to_string(),
		}
	}

	pub fn failure(message: impl Into<String>) -> Self {
		Self {
			absent: false,
			message: message.into(),
		}
	}
}

impl From<std::io::Error> for ProbeError {
	fn from(error: std::io::Error) -> Self {
		if error.kind() == std::io::ErrorKind::NotFound {
			ProbeError::absence()
		} else {
			ProbeError::failure(error.to_string())
		}
	}
}

/// The first candidate whose probe says it names an entry, asked in order.
pub fn find_existing<T>(
	candidates: &[PathCandidate],
	mut probe: impl FnMut(&str) -> Result<Option<T>, ProbeError>,
	signal: Option<&CancellationToken>,
) -> Result<PathLookup<T>, ToolError> {
	let Some(written) = candidates.first() else {
		return Ok(PathLookup::Missing {
			candidate: PathCandidate {
				spelling: String::new(),
				absolute_path: String::new(),
			},
			absence: None,
		});
	};
	if candidates.len() == 1 {
		return Ok(PathLookup::Unchecked {
			candidate: written.clone(),
		});
	}
	let mut absence: Option<ProbeError> = None;
	for candidate in candidates {
		if signal.map(CancellationToken::is_cancelled).unwrap_or(false) {
			return Err(ToolError::Aborted);
		}
		match probe(&candidate.absolute_path) {
			Ok(Some(answer)) => {
				return Ok(PathLookup::Found {
					candidate: candidate.clone(),
					answer,
				});
			}
			Ok(None) => {}
			Err(error) if error.absent => {
				if absence.is_none() {
					absence = Some(error);
				}
			}
			Err(error) => {
				return Ok(PathLookup::Failed {
					candidate: candidate.clone(),
					error: error.message,
				});
			}
		}
		if signal.map(CancellationToken::is_cancelled).unwrap_or(false) {
			return Err(ToolError::Aborted);
		}
	}
	Ok(PathLookup::Missing {
		candidate: written.clone(),
		absence,
	})
}

/// Probe of the local filesystem by `lstat` (so a dangling link counts as an entry).
pub fn local_entry(absolute_path: &str) -> Result<Option<()>, ProbeError> {
	std::fs::symlink_metadata(absolute_path)
		.map(|_| Some(()))
		.map_err(ProbeError::from)
}

/// Probe through a custom `access`-style check.
pub fn accessible(check: impl Fn(&str) -> Result<(), ProbeError>) -> impl Fn(&str) -> Result<Option<()>, ProbeError> {
	move |absolute_path| {
		check(absolute_path)?;
		Ok(Some(()))
	}
}

/// Probe through a custom `exists` check.
pub fn existing(check: impl Fn(&str) -> Result<bool, ProbeError>) -> impl Fn(&str) -> Result<Option<()>, ProbeError> {
	move |absolute_path| Ok(check(absolute_path)?.then_some(()))
}

/// Error a tool reports when checking a candidate failed for a reason other than absence.
pub fn lookup_failure(candidate: &PathCandidate, error: &str) -> ToolError {
	ToolError::Message(format!("Could not check {}: {error}", candidate.absolute_path))
}

/// First candidate in `cwd` that names a local entry, else the path as written.
pub fn resolve_read_path(file_path: &str, cwd: &str) -> String {
	let candidates = read_candidates(file_path, cwd);
	for candidate in &candidates {
		match std::fs::symlink_metadata(&candidate.absolute_path) {
			Ok(_) => return candidate.absolute_path.clone(),
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
			Err(_) => return candidate.absolute_path.clone(),
		}
	}
	candidates
		.first()
		.map(|candidate| candidate.absolute_path.clone())
		.unwrap_or_else(|| file_path.to_string())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn candidates_are_deduplicated_by_place() {
		let candidates = read_candidates("/tmp/x", "/tmp");
		assert_eq!(candidates[0].absolute_path, "/tmp/x");
		assert_eq!(candidates[0].spelling, "/tmp/x");
	}

	#[test]
	fn variants_include_ampm_space() {
		let result = variants("Screen Shot 2020-01-01 at 10.00.00 AM.png");
		assert!(result.iter().any(|form| form.contains('\u{202F}')));
	}

	#[test]
	fn find_existing_returns_first_found() {
		let candidates = vec![
			PathCandidate {
				spelling: "a".into(),
				absolute_path: "/a".into(),
			},
			PathCandidate {
				spelling: "b".into(),
				absolute_path: "/b".into(),
			},
		];
		let lookup = find_existing(&candidates, |path| Ok((path == "/b").then_some(1)), None).unwrap();
		assert!(matches!(lookup, PathLookup::Found { answer: 1, .. }));
	}

	#[test]
	fn variants_include_nfd_and_unicode_space_forms() {
		let decomposed: String = "Cafe\u{301}".to_string();
		let composed = "Caf\u{e9}";
		let result = variants(composed);
		assert!(result.iter().any(|form| form == &decomposed));
		assert!(forms("a\u{2000}b").iter().any(|form| form == "a b"));
		let url = url_forms("file:///tmp/Caf%C3%A9%20AM.png");
		assert!(url.iter().any(|form| form.to_ascii_lowercase().contains("cafe%cc%81")));
	}

	#[test]
	fn missing_lookup_keeps_first_absence() {
		let candidates = read_candidates("missing-file's", "/tmp");
		let lookup = find_existing::<()>(&candidates, |_| Err(ProbeError::absence()), None).unwrap();
		match lookup {
			PathLookup::Missing { absence, .. } => {
				assert_eq!(absence.map(|error| error.message), Some("ENOENT".into()))
			}
			other => panic!("unexpected {other:?}"),
		}
	}

	#[test]
	fn read_candidates_finds_nfd_filename_from_composed_spelling() {
		let dir = std::env::temp_dir().join(format!("rusty-path-utils-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let decomposed = "Cafe\u{301}.txt";
		std::fs::write(dir.join(decomposed), "x").unwrap();
		let cwd = dir.to_string_lossy().to_string();
		let resolved = resolve_read_path("Caf\u{e9}.txt", &cwd);
		assert_eq!(std::path::Path::new(&resolved).file_name().unwrap(), decomposed);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
