//! Port of `packages/coding-agent/src/modes/interactive/model-search.ts`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSearchItem {
	pub id: String,
	pub provider: String,
	pub name: Option<String>,
	pub label: Option<String>,
}

fn search_suffix(item: &ModelSearchItem) -> String {
	let name = item.name.as_ref().map(|value| format!(" {value}")).unwrap_or_default();
	let label = item.label.as_ref().map(|value| format!(" {value}")).unwrap_or_default();
	format!("{name}{label}")
}

pub fn get_model_search_text(item: &ModelSearchItem) -> String {
	let (id, provider) = (&item.id, &item.provider);
	format!("{id} {provider} {provider}/{id} {provider} {id}{}", search_suffix(item))
}

const RANK_SEARCH_PENALTY: f64 = 5.0;

/// Fuzzy-search score penalty for a model's `rank`.
pub fn get_model_search_penalty(rank: Option<i64>) -> f64 {
	rank.unwrap_or(0) as f64 * RANK_SEARCH_PENALTY
}

fn split_model_label(value: &str) -> Vec<String> {
	value
		.to_lowercase()
		.split(|c: char| !c.is_alphanumeric())
		.filter(|part| !part.is_empty())
		.map(str::to_string)
		.collect()
}

/// The model name when it has words the ID does not.
pub fn get_distinct_model_name(id: &str, name: Option<&str>) -> Option<String> {
	let name = name?.trim();
	if name.is_empty() {
		return None;
	}
	let id_words = split_model_label(id);
	let id_tokens: std::collections::HashSet<&String> = id_words.iter().collect();
	let compact_id: String = id_words.concat();
	let is_covered =
		|word: &String| id_tokens.contains(word) || (word.chars().count() > 1 && compact_id.contains(word.as_str()));
	if split_model_label(name).iter().all(is_covered) {
		None
	} else {
		Some(name.to_string())
	}
}

/// The model selector search keeps the bare model ID out of the leading position.
pub fn get_model_selector_search_text(item: &ModelSearchItem) -> String {
	let (id, provider) = (&item.id, &item.provider);
	format!("{provider} {provider}/{id} {provider} {id}{}", search_suffix(item))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn distinct_name_detects_new_words() {
		assert_eq!(
			get_distinct_model_name("minimax/minimax-m3", Some("MiniMax M3 [rasmus@openrouter, parasail]")),
			Some("MiniMax M3 [rasmus@openrouter, parasail]".into())
		);
		assert_eq!(
			get_distinct_model_name(
				"eu.anthropic.claude-sonnet-4-5-20250929-v1:0",
				Some("Claude Sonnet 4.5 (EU)")
			),
			None
		);
	}

	#[test]
	fn penalty_scales_with_rank() {
		assert_eq!(get_model_search_penalty(Some(0)), 0.0);
		assert_eq!(get_model_search_penalty(Some(3)), 15.0);
	}
}
