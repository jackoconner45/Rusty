//! Port of `packages/ai/src/utils/headers.ts`.

use std::collections::BTreeMap;

use crate::types::ProviderHeaders;

pub fn headers_to_record(headers: &reqwest::header::HeaderMap) -> BTreeMap<String, String> {
	let mut result = BTreeMap::new();
	for (key, value) in headers.iter() {
		if let Ok(value) = value.to_str() {
			result.insert(key.as_str().to_string(), value.to_string());
		}
	}
	result
}

/// Merge header sources, later sources overriding earlier ones case-insensitively; `None` removes.
pub fn provider_headers_to_record(sources: &[Option<&ProviderHeaders>]) -> Option<BTreeMap<String, String>> {
	let mut merged: BTreeMap<String, (String, String)> = BTreeMap::new();
	for source in sources.iter().flatten() {
		for (name, value) in source.iter() {
			let normalized = name.to_lowercase();
			merged.remove(&normalized);
			if let Some(value) = value {
				merged.insert(normalized, (name.clone(), value.clone()));
			}
		}
	}
	if merged.is_empty() {
		return None;
	}
	Some(merged.into_values().collect())
}
