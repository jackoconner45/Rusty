//! Port of `packages/coding-agent/src/modes/interactive/components/session-selector-search.ts`.
//! `SessionInfo` is a structural stand-in until `core/session_manager` exposes the session-list API
//! (see `.coord/requests/core-worker-session-list.md`).

use regex::RegexBuilder;
use rusty_tui::fuzzy::fuzzy_match;

pub use crate::core::session_manager::SessionInfo;

fn modified_ms(session: &SessionInfo) -> i64 {
	session.modified_ms().unwrap_or(0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionListProgress {
	pub loaded: usize,
	pub total: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMode {
	Threaded,
	Recent,
	Relevance,
}

impl SortMode {
	pub fn parse(value: &str) -> Self {
		match value {
			"recent" => Self::Recent,
			"relevance" => Self::Relevance,
			_ => Self::Threaded,
		}
	}
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Threaded => "threaded",
			Self::Recent => "recent",
			Self::Relevance => "relevance",
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameFilter {
	All,
	Named,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchTokenKind {
	Fuzzy,
	Phrase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchToken {
	pub kind: SearchTokenKind,
	pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedSearchMode {
	Tokens,
	Regex,
}

#[derive(Clone, Debug)]
pub struct ParsedSearchQuery {
	pub mode: ParsedSearchMode,
	pub tokens: Vec<SearchToken>,
	pub regex: Option<RegexBuilderState>,
	pub error: Option<String>,
}

/// Regex pattern source; callers compile lazily through [`ParsedSearchQuery::compile_regex`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegexBuilderState {
	pub pattern: String,
}

impl PartialEq for ParsedSearchQuery {
	fn eq(&self, other: &Self) -> bool {
		self.mode == other.mode && self.tokens == other.tokens && self.regex == other.regex && self.error == other.error
	}
}
impl Eq for ParsedSearchQuery {}

impl ParsedSearchQuery {
	pub fn compile_regex(&self) -> Option<regex::Regex> {
		let state = self.regex.as_ref()?;
		RegexBuilder::new(&state.pattern).case_insensitive(true).build().ok()
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MatchResult {
	pub matches: bool,
	pub score: f64,
}

const TIER_NAME: f64 = 0.0;
const TIER_TEXT: f64 = 1.0;
const TIER_FUZZY: f64 = 2.0;
const TIER_WEIGHT: f64 = 1_000_000.0;

fn tier_score(tier: f64, score: f64) -> f64 {
	tier * TIER_WEIGHT + score
}

fn normalize_whitespace_lower(text: &str) -> String {
	text.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn has_session_name(session: &SessionInfo) -> bool {
	session.name.as_deref().is_some_and(|name| !name.trim().is_empty())
}

fn matches_name_filter(session: &SessionInfo, filter: NameFilter) -> bool {
	match filter {
		NameFilter::All => true,
		NameFilter::Named => has_session_name(session),
	}
}

fn match_literal_token(session: &SessionInfo, value: &str) -> Option<f64> {
	let name = session.name.as_deref().unwrap_or("").to_lowercase();
	if name.contains(value) {
		return Some(tier_score(TIER_NAME, fuzzy_match(value, &name).score as f64));
	}
	if session.id.to_lowercase().contains(value)
		|| session.all_messages_text.to_lowercase().contains(value)
		|| session.cwd.to_lowercase().contains(value)
	{
		return Some(tier_score(TIER_TEXT, 0.0));
	}
	None
}

fn match_fuzzy_token(session: &SessionInfo, value: &str) -> Option<f64> {
	let literal = match_literal_token(session, &value.to_lowercase());
	if literal.is_some() {
		return literal;
	}
	let mut best: Option<f64> = None;
	for field in [session.name.as_deref().unwrap_or(""), session.cwd.as_str()] {
		let matched = fuzzy_match(value, field);
		if matched.matches && best.is_none_or(|current| (matched.score as f64) < current) {
			best = Some(matched.score as f64);
		}
	}
	best.map(|score| tier_score(TIER_FUZZY, score))
}

fn match_phrase_token(session: &SessionInfo, phrase: &str) -> Option<f64> {
	let name = normalize_whitespace_lower(session.name.as_deref().unwrap_or(""));
	if name.contains(phrase) {
		return Some(tier_score(TIER_NAME, fuzzy_match(phrase, &name).score as f64));
	}
	if session.id.to_lowercase().contains(phrase)
		|| normalize_whitespace_lower(&session.all_messages_text).contains(phrase)
		|| normalize_whitespace_lower(&session.cwd).contains(phrase)
	{
		return Some(tier_score(TIER_TEXT, 0.0));
	}
	None
}

fn match_regex(session: &SessionInfo, regex: &regex::Regex) -> Option<f64> {
	if session.name.as_deref().is_some_and(|name| regex.is_match(name)) {
		return Some(tier_score(TIER_NAME, 0.0));
	}
	if regex.is_match(&session.id) || regex.is_match(&session.all_messages_text) || regex.is_match(&session.cwd) {
		return Some(tier_score(TIER_TEXT, 0.0));
	}
	None
}

pub fn parse_search_query(query: &str) -> ParsedSearchQuery {
	let trimmed = query.trim();
	if trimmed.is_empty() {
		return ParsedSearchQuery {
			mode: ParsedSearchMode::Tokens,
			tokens: Vec::new(),
			regex: None,
			error: None,
		};
	}
	if let Some(pattern_text) = trimmed.strip_prefix("re:") {
		let pattern = pattern_text.trim();
		if pattern.is_empty() {
			return ParsedSearchQuery {
				mode: ParsedSearchMode::Regex,
				tokens: Vec::new(),
				regex: None,
				error: Some("Empty regex".to_string()),
			};
		}
		return match RegexBuilder::new(pattern).case_insensitive(true).build() {
			Ok(_) => ParsedSearchQuery {
				mode: ParsedSearchMode::Regex,
				tokens: Vec::new(),
				regex: Some(RegexBuilderState {
					pattern: pattern.to_string(),
				}),
				error: None,
			},
			Err(error) => ParsedSearchQuery {
				mode: ParsedSearchMode::Regex,
				tokens: Vec::new(),
				regex: None,
				error: Some(error.to_string()),
			},
		};
	}
	let mut tokens = Vec::new();
	let mut buffer = String::new();
	let mut in_quote = false;
	let flush = |buffer: &mut String, kind: SearchTokenKind, tokens: &mut Vec<SearchToken>| {
		let value = buffer.trim().to_string();
		buffer.clear();
		if !value.is_empty() {
			tokens.push(SearchToken { kind, value });
		}
	};
	for ch in trimmed.chars() {
		if ch == '"' {
			if in_quote {
				flush(&mut buffer, SearchTokenKind::Phrase, &mut tokens);
				in_quote = false;
			} else {
				flush(&mut buffer, SearchTokenKind::Fuzzy, &mut tokens);
				in_quote = true;
			}
			continue;
		}
		if !in_quote && ch.is_whitespace() {
			flush(&mut buffer, SearchTokenKind::Fuzzy, &mut tokens);
			continue;
		}
		buffer.push(ch);
	}
	if in_quote {
		return ParsedSearchQuery {
			mode: ParsedSearchMode::Tokens,
			tokens: trimmed
				.split_whitespace()
				.filter(|token| !token.is_empty())
				.map(|token| SearchToken {
					kind: SearchTokenKind::Fuzzy,
					value: token.to_string(),
				})
				.collect(),
			regex: None,
			error: None,
		};
	}
	flush(&mut buffer, SearchTokenKind::Fuzzy, &mut tokens);
	ParsedSearchQuery {
		mode: ParsedSearchMode::Tokens,
		tokens,
		regex: None,
		error: None,
	}
}

pub fn match_session(session: &SessionInfo, parsed: &ParsedSearchQuery) -> MatchResult {
	if parsed.mode == ParsedSearchMode::Regex {
		let Some(regex) = parsed.compile_regex() else {
			return MatchResult::default();
		};
		return match match_regex(session, &regex) {
			Some(score) => MatchResult { matches: true, score },
			None => MatchResult::default(),
		};
	}
	let mut total_score = 0.0;
	for token in &parsed.tokens {
		let score = match token.kind {
			SearchTokenKind::Phrase => {
				let phrase = normalize_whitespace_lower(&token.value);
				if phrase.is_empty() {
					continue;
				}
				match_phrase_token(session, &phrase)
			}
			SearchTokenKind::Fuzzy => match_fuzzy_token(session, &token.value),
		};
		let Some(score) = score else {
			return MatchResult::default();
		};
		total_score += score;
	}
	MatchResult {
		matches: true,
		score: total_score,
	}
}

pub fn filter_and_sort_sessions(
	sessions: Vec<SessionInfo>,
	query: &str,
	sort_mode: SortMode,
	name_filter: NameFilter,
) -> Vec<SessionInfo> {
	let name_filtered: Vec<SessionInfo> = sessions
		.into_iter()
		.filter(|session| matches_name_filter(session, name_filter))
		.collect();
	if query.trim().is_empty() {
		return name_filtered;
	}
	let parsed = parse_search_query(query);
	if parsed.error.is_some() {
		return Vec::new();
	}
	if sort_mode == SortMode::Recent {
		return name_filtered
			.into_iter()
			.filter(|session| match_session(session, &parsed).matches)
			.collect();
	}
	let mut scored: Vec<(SessionInfo, f64)> = name_filtered
		.into_iter()
		.filter_map(|session| {
			let result = match_session(&session, &parsed);
			result.matches.then_some((session, result.score))
		})
		.collect();
	scored.sort_by(|a, b| {
		if a.1 != b.1 {
			a.1.total_cmp(&b.1)
		} else {
			modified_ms(&b.0).cmp(&modified_ms(&a.0))
		}
	});
	scored.into_iter().map(|(session, _)| session).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn session(path: &str, name: Option<&str>, text: &str, modified: i64) -> SessionInfo {
		SessionInfo {
			path: path.into(),
			id: format!("id-{path}"),
			cwd: "/work".into(),
			name: name.map(str::to_string),
			parent_session_path: None,
			created: modified,
			modified,
			message_count: 1,
			first_message: text.into(),
			all_messages_text: text.into(),
		}
	}

	#[test]
	fn parses_tokens_quotes_regex_and_matches() {
		let parsed = parse_search_query("foo \"node cve\" bar");
		assert_eq!(parsed.tokens.len(), 3);
		assert_eq!(parsed.tokens[1].kind, SearchTokenKind::Phrase);
		assert!(parse_search_query("re:[").error.is_some());
		let sessions = vec![
			session("a", Some("Alpha"), "node cve fixed", 10),
			session("b", None, "other", 30),
		];
		let filtered = filter_and_sort_sessions(sessions.clone(), "\"node cve\"", SortMode::Relevance, NameFilter::All);
		assert_eq!(filtered.len(), 1);
		assert_eq!(filtered[0].path, "a");
		assert_eq!(
			filter_and_sort_sessions(sessions, "", SortMode::Recent, NameFilter::Named).len(),
			1
		);
		assert!(!match_session(&filtered[0], &parsed).matches);
	}
}
