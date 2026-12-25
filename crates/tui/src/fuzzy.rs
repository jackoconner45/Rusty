//! Port of `packages/tui/src/fuzzy.ts`.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FuzzyMatch {
	pub matches: bool,
	pub score: f64,
}

fn is_boundary_char(ch: char) -> bool {
	ch.is_whitespace() || matches!(ch, '-' | '_' | '.' | '/' | ':')
}

fn score_positions(text: &[char], positions: &[usize]) -> f64 {
	let mut score = 0.0f64;
	let mut last_match_index: i64 = -1;
	let mut consecutive_matches = 0i64;

	for &i in positions {
		let i = i as i64;
		if last_match_index == i - 1 {
			consecutive_matches += 1;
			score -= consecutive_matches as f64 * 5.0;
		} else {
			consecutive_matches = 0;
			if last_match_index >= 0 {
				score += (i - last_match_index - 1) as f64 * 2.0;
			}
		}

		let boundary = i == 0 || is_boundary_char(text[(i - 1) as usize]);
		if boundary {
			score -= 10.0;
		}

		score += i as f64 * 0.1;
		last_match_index = i;
	}
	score
}

fn find_chars(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
	if needle.is_empty() {
		return Some(from.min(haystack.len()));
	}
	if from > haystack.len() {
		return None;
	}
	let mut start = from;
	while start + needle.len() <= haystack.len() {
		if haystack[start..start + needle.len()] == *needle {
			return Some(start);
		}
		start += 1;
	}
	None
}

fn align_from(query: &[char], text: &[char], start: usize, positions: &mut Vec<usize>) -> bool {
	let mut next = start;
	for &ch in query {
		let found = text[next..].iter().position(|&c| c == ch).map(|offset| next + offset);
		match found {
			Some(index) => {
				positions.push(index);
				next = index + 1;
			}
			None => return false,
		}
	}
	true
}

fn leading_run(query: &[char], predicate: impl Fn(char) -> bool, min: usize) -> Option<&[char]> {
	let count = query.iter().take_while(|&&c| predicate(c)).count();
	if count >= min { Some(&query[..count]) } else { None }
}

fn match_query(query: &[char], text: &[char]) -> FuzzyMatch {
	if query.is_empty() {
		return FuzzyMatch {
			matches: true,
			score: 0.0,
		};
	}
	if query.len() > text.len() {
		return FuzzyMatch {
			matches: false,
			score: 0.0,
		};
	}

	let mut positions: Vec<usize> = Vec::new();
	if !align_from(query, text, 0, &mut positions) {
		return FuzzyMatch {
			matches: false,
			score: 0.0,
		};
	}
	let mut score = score_positions(text, &positions);

	let anchor: Vec<char> = leading_run(query, |c| c.is_ascii_lowercase(), 2)
		.or_else(|| leading_run(query, |c| c.is_ascii_digit(), 2))
		.unwrap_or(query)
		.to_vec();

	let mut start = find_chars(text, &anchor, positions[0] + 1);
	while let Some(found) = start {
		positions.clear();
		if !align_from(query, text, found, &mut positions) {
			break;
		}
		score = score.min(score_positions(text, &positions));
		start = find_chars(text, &anchor, found + 1);
	}

	if query == text {
		score -= 100.0;
	}

	FuzzyMatch { matches: true, score }
}

fn split_alpha_numeric(query: &[char]) -> Option<(String, String)> {
	// `^([a-z]+)([0-9]+)$` or `^([0-9]+)([a-z]+)$`
	let letters = query.iter().take_while(|c| c.is_ascii_lowercase()).count();
	let digits = query.iter().take_while(|c| c.is_ascii_digit()).count();
	if letters > 0 && letters < query.len() && query[letters..].iter().all(|c| c.is_ascii_digit()) {
		let first: String = query[..letters].iter().collect();
		let second: String = query[letters..].iter().collect();
		return Some((first, second));
	}
	if digits > 0 && digits < query.len() && query[digits..].iter().all(|c| c.is_ascii_lowercase()) {
		let first: String = query[..digits].iter().collect();
		let second: String = query[digits..].iter().collect();
		return Some((first, second));
	}
	None
}

pub fn fuzzy_match(query: &str, text: &str) -> FuzzyMatch {
	let query_lower: Vec<char> = query.to_lowercase().chars().collect();
	let text_lower: Vec<char> = text.to_lowercase().chars().collect();

	let primary = match_query(&query_lower, &text_lower);

	let parts = match split_alpha_numeric(&query_lower) {
		Some(parts) => parts,
		None => return primary,
	};

	let swapped: Vec<char> = format!("{}{}", parts.1, parts.0).chars().collect();
	let swapped_match = match_query(&swapped, &text_lower);
	if !swapped_match.matches {
		return primary;
	}

	let swapped_score = swapped_match.score + 5.0;
	if primary.matches && primary.score <= swapped_score {
		return primary;
	}
	FuzzyMatch {
		matches: true,
		score: swapped_score,
	}
}

/// Filter and sort items by fuzzy match quality (best first). All whitespace-/slash-separated tokens
/// must match. `get_penalty` adds to an item's score (lower is better).
pub fn fuzzy_filter<T: Clone>(
	items: &[T],
	query: &str,
	get_text: impl Fn(&T) -> String,
	get_penalty: Option<impl Fn(&T) -> f64>,
) -> Vec<T> {
	if query.trim().is_empty() {
		return items.to_vec();
	}
	let tokens: Vec<&str> = query
		.trim()
		.split(|c: char| c.is_whitespace() || c == '/')
		.filter(|token| !token.is_empty())
		.collect();
	if tokens.is_empty() {
		return items.to_vec();
	}

	let mut results: Vec<(T, f64)> = Vec::new();
	for item in items {
		let text = get_text(item);
		let mut total_score = 0.0;
		let mut all_match = true;
		for token in &tokens {
			let matched = fuzzy_match(token, &text);
			if matched.matches {
				total_score += matched.score;
			} else {
				all_match = false;
				break;
			}
		}
		if all_match {
			if let Some(penalty) = &get_penalty {
				total_score += penalty(item);
			}
			results.push((item.clone(), total_score));
		}
	}

	results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
	results.into_iter().map(|(item, _)| item).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn basic_matching() {
		assert_eq!(
			fuzzy_match("", "anything"),
			FuzzyMatch {
				matches: true,
				score: 0.0
			}
		);
		assert!(!fuzzy_match("longquery", "short").matches);
		assert!(fuzzy_match("test", "test").score < 0.0);
		assert!(fuzzy_match("abc", "aXbXc").matches);
		assert!(!fuzzy_match("abc", "cba").matches);
		assert!(fuzzy_match("ABC", "abc").matches);
	}

	#[test]
	fn consecutive_and_boundary_score_better() {
		assert!(fuzzy_match("foo", "foobar").score < fuzzy_match("foo", "f_o_o_bar").score);
		assert!(fuzzy_match("fb", "foo-bar").score < fuzzy_match("fb", "afbx").score);
	}

	#[test]
	fn contiguous_occurrence_wins() {
		let opus = fuzzy_match("opus", "openrouter openrouter/anthropic/claude-opus-4.1");
		let sonnet = fuzzy_match("opus", "openrouter openrouter/anthropic/claude-sonnet-4.5");
		let gpt_oss = fuzzy_match("opus", "openrouter openrouter/openai/gpt-oss-120b");
		assert!(opus.score < sonnet.score);
		assert!(opus.score < gpt_oss.score);
		assert!(fuzzy_match("codex52", "gpt-5.2-codex").matches);
	}

	#[test]
	fn versioned_word_alignment() {
		let opus = "anthropic anthropic/claude-opus-5-5 anthropic claude-opus-5-5 Claude Opus 5.5";
		let sonnet = "anthropic anthropic/claude-sonnet-5-5 anthropic claude-sonnet-5-5 Claude Sonnet 5.5";
		for query in ["opus55", "opus5"] {
			assert!(
				fuzzy_match(query, opus).score < fuzzy_match(query, sonnet).score,
				"{}",
				query
			);
		}
		assert!(fuzzy_match("55opus", opus).score < fuzzy_match("55opus", sonnet).score);
		assert_eq!(
			fuzzy_match("55opus", opus).score,
			fuzzy_match("opus55", opus).score + 5.0
		);
	}

	#[test]
	fn filter_sorts_and_penalizes() {
		let items: Vec<String> = vec!["a_p_p", "app", "application"]
			.into_iter()
			.map(String::from)
			.collect();
		let result = fuzzy_filter(&items, "app", |x| x.clone(), Option::<fn(&String) -> f64>::None);
		assert_eq!(result[0], "app");
		assert_eq!(
			fuzzy_filter(&items, "", |x| x.clone(), Option::<fn(&String) -> f64>::None),
			items
		);

		let clone: Vec<String> = vec!["clone", "cl"].into_iter().map(String::from).collect();
		assert_eq!(
			fuzzy_filter(&clone, "cl", |x| x.clone(), Option::<fn(&String) -> f64>::None),
			vec!["cl".to_string(), "clone".to_string()]
		);
	}

	#[test]
	fn filter_ranks_containing_model() {
		let items: Vec<String> = vec![
			"radius radius/gpt-5.4 radius gpt-5.4 GPT 5.4",
			"radius radius/agentic radius agentic Agentic",
			"radius radius/gpt-6-sol radius gpt-6-sol GPT 6 Sol",
			"radius radius/gpt-6-astra radius gpt-6-astra GPT 6 Astra",
		]
		.into_iter()
		.map(String::from)
		.collect();
		let result = fuzzy_filter(&items, "astra", |x| x.clone(), Option::<fn(&String) -> f64>::None);
		assert_eq!(result[0], items[3]);
	}
}
