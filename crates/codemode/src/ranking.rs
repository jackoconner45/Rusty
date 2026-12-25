//! Port of `packages/codemode/src/ranking.ts`: Okapi BM25 over a tool's name, description, parameters and namespace.
//!
//! pi segments words with `Intl.Segmenter`. Rust has no equivalent in the standard library; the port normalizes the
//! same way and splits on whitespace, which is identical for ASCII and for text written with spaces. Chinese written
//! without spaces is split by character runs instead of by the segmenter's dictionaries (documented gap).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use unicode_normalization::UnicodeNormalization;

const K1: f64 = 1.2;
const B: f64 = 0.75;
const NAME_WEIGHT: f64 = 3.0;
const NAMESPACE_WEIGHT: f64 = 0.5;

/// A tool as the ranker sees it: its name, its text, and the text of its namespace.
#[derive(Clone, Debug)]
pub struct SearchDocument {
	pub name: String,
	/// Description and parameter names and descriptions.
	pub text: String,
	pub namespace_text: Option<String>,
}

struct IndexedDocument {
	name: String,
	name_terms: HashSet<String>,
	local_name_terms: Vec<String>,
	text_counts: HashMap<String, usize>,
	text_length: usize,
	namespace_terms: HashSet<String>,
}

fn index_document(document: &SearchDocument) -> IndexedDocument {
	let mut text_counts: HashMap<String, usize> = HashMap::new();
	for term in tokenize(&document.text) {
		*text_counts.entry(term).or_insert(0) += 1;
	}
	let segments: Vec<&str> = document.name.split("__").collect();
	let local = segments.last().copied().unwrap_or("");
	IndexedDocument {
		name: document.name.clone(),
		name_terms: tokenize(&document.name).into_iter().collect(),
		local_name_terms: tokenize(local)
			.into_iter()
			.collect::<HashSet<_>>()
			.into_iter()
			.collect(),
		text_length: text_counts.values().sum(),
		text_counts,
		namespace_terms: tokenize(document.namespace_text.as_deref().unwrap_or(""))
			.into_iter()
			.collect(),
	}
}

/// The names of the best matches, best first; ties keep document order.
pub fn rank_documents(query: &str, documents: &[SearchDocument], limit: usize) -> Vec<String> {
	let query_terms: HashSet<String> = tokenize(query).into_iter().collect();
	if query_terms.is_empty() || documents.is_empty() || limit == 0 {
		return Vec::new();
	}
	let indexed: Vec<IndexedDocument> = documents.iter().map(index_document).collect();
	let average_length = {
		let total: usize = indexed.iter().map(|document| document.text_length).sum();
		let average = total as f64 / indexed.len() as f64;
		if average == 0.0 { 1.0 } else { average }
	};
	let idf: HashMap<&String, f64> = query_terms
		.iter()
		.map(|term| {
			let frequency = indexed
				.iter()
				.filter(|document| {
					document.name_terms.contains(term)
						|| document.text_counts.contains_key(term)
						|| document.namespace_terms.contains(term)
				})
				.count() as f64;
			let value = (1.0 + (indexed.len() as f64 - frequency + 0.5) / (frequency + 0.5)).ln();
			(term, value)
		})
		.collect();
	let full_name_bonus: f64 = idf.values().sum();
	let exact_query = normalize_name(query);
	let mut matches: Vec<(String, f64, usize, bool)> = Vec::new();
	for document in &indexed {
		let norm = K1 * (1.0 - B + (B * document.text_length as f64) / average_length);
		let mut score = 0.0;
		let mut covered = 0;
		for term in &query_terms {
			let count = *document.text_counts.get(term).unwrap_or(&0) as f64;
			let weight = (if document.name_terms.contains(term) {
				NAME_WEIGHT
			} else {
				0.0
			}) + (if document.namespace_terms.contains(term) {
				NAMESPACE_WEIGHT
			} else {
				0.0
			}) + (count * (K1 + 1.0)) / (count + norm);
			if weight > 0.0 {
				covered += 1;
			}
			score += idf.get(term).copied().unwrap_or(0.0) * weight;
		}
		if score == 0.0 {
			continue;
		}
		if !document.local_name_terms.is_empty()
			&& document.local_name_terms.iter().all(|term| query_terms.contains(term))
		{
			score += full_name_bonus;
		}
		matches.push((
			document.name.clone(),
			score,
			covered,
			is_exact_name_query(&exact_query, &document.name),
		));
	}
	matches.sort_by(|left, right| {
		right
			.3
			.cmp(&left.3)
			.then_with(|| right.2.cmp(&left.2))
			.then_with(|| right.1.partial_cmp(&left.1).unwrap_or(std::cmp::Ordering::Equal))
	});
	matches.into_iter().take(limit).map(|entry| entry.0).collect()
}

fn stop_words() -> &'static HashSet<&'static str> {
	static WORDS: OnceLock<HashSet<&'static str>> = OnceLock::new();
	WORDS.get_or_init(|| {
		[
			"a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "it", "of", "on", "or", "that",
			"the", "this", "to", "with",
		]
		.into_iter()
		.collect()
	})
}

/// Unicode word segmentation with identifier boundaries and English stop words/singular forms.
pub fn tokenize(text: &str) -> Vec<String> {
	let normalized: String = text.nfc().collect();
	let mut spaced = String::with_capacity(normalized.len() + 8);
	let chars: Vec<char> = normalized.chars().collect();
	for (index, character) in chars.iter().enumerate() {
		if index > 0
			&& character.is_uppercase()
			&& (chars[index - 1].is_lowercase() || chars[index - 1].is_ascii_digit())
		{
			spaced.push(' ');
		}
		if index > 0
			&& index + 1 < chars.len()
			&& chars[index - 1].is_uppercase()
			&& character.is_uppercase()
			&& chars[index + 1].is_lowercase()
		{
			spaced.push(' ');
		}
		spaced.push(*character);
	}
	let lowered = spaced.to_lowercase();
	let cleaned: String = lowered
		.chars()
		.map(|character| if character.is_alphanumeric() { character } else { ' ' })
		.collect();
	cleaned
		.split_whitespace()
		.filter(|word| !word.is_empty() && !stop_words().contains(*word))
		.map(|word| {
			if word.chars().all(|character| character.is_ascii_alphanumeric()) {
				stem(word)
			} else {
				word.to_owned()
			}
		})
		.collect()
}

fn stem(term: &str) -> String {
	if term.len() > 4 && term.ends_with("ies") {
		return format!("{}y", &term[..term.len() - 3]);
	}
	if term.len() > 4
		&& (term.ends_with("ches")
			|| term.ends_with("shes")
			|| term.ends_with("sses")
			|| term.ends_with("xes")
			|| term.ends_with("zes"))
	{
		return term[..term.len() - 2].to_owned();
	}
	if term.len() > 3 && term.ends_with('s') && !term.ends_with("ss") {
		return term[..term.len() - 1].to_owned();
	}
	term.to_owned()
}

fn normalize_name(name: &str) -> String {
	name.trim()
		.to_lowercase()
		.chars()
		.map(|character| {
			if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_' || character == '$' {
				character
			} else {
				'_'
			}
		})
		.collect()
}

fn is_exact_name_query(query: &str, name: &str) -> bool {
	let normalized = normalize_name(name);
	normalized == query || normalized.ends_with(&format!("__{query}"))
}

/// Search text of a tool: its description and its parameters' names and descriptions, following local `$ref`s.
pub fn tool_search_text(description: Option<&str>, input_schema: Option<&serde_json::Value>) -> String {
	let mut parts = vec![description.unwrap_or("").to_owned()];
	let mut seen: HashSet<String> = HashSet::new();
	if let Some(schema) = input_schema {
		schema_text(schema, schema, &mut parts, &mut seen);
	}
	parts
		.into_iter()
		.filter(|part| !part.trim().is_empty())
		.collect::<Vec<_>>()
		.join(" ")
}

fn schema_text(
	schema: &serde_json::Value,
	root: &serde_json::Value,
	parts: &mut Vec<String>,
	seen: &mut HashSet<String>,
) {
	let Some(object) = schema.as_object() else {
		return;
	};
	if let Some(reference) = object.get("$ref").and_then(serde_json::Value::as_str)
		&& !seen.contains(reference)
		&& let Some(target) = crate::declarations::resolve_schema_ref(reference, root)
	{
		seen.insert(reference.to_owned());
		schema_text(&serde_json::Value::Object(target), root, parts, seen);
	}
	if let Some(description) = object.get("description").and_then(serde_json::Value::as_str) {
		parts.push(description.to_owned());
	}
	if let Some(properties) = object.get("properties").and_then(serde_json::Value::as_object) {
		for (name, property) in properties {
			parts.push(name.clone());
			schema_text(property, root, parts, seen);
		}
	}
	if let Some(items) = object.get("items") {
		schema_text(items, root, parts, seen);
	}
	for key in ["anyOf", "oneOf", "allOf"] {
		if let Some(serde_json::Value::Array(variants)) = object.get(key) {
			for variant in variants {
				schema_text(variant, root, parts, seen);
			}
		}
	}
}
