//! Port of `packages/ai/src/providers/preferred.ts`.

/// Ids of the preferred partner providers, most preferred first.
pub const PREFERRED_PROVIDER_IDS: [&str; 2] = ["radius", "openrouter"];

/// Whether the provider is a preferred partner.
pub fn is_preferred_provider(provider_id: &str) -> bool {
	PREFERRED_PROVIDER_IDS.contains(&provider_id)
}

/// Display name of a provider for comparison, falling back to its id.
pub fn provider_display_name<'a>(id: &'a str, name: &'a str) -> &'a str {
	if name.is_empty() { id } else { name }
}

/// Orders providers: preferred partners first, in their order, then all others alphabetically by name.
pub fn compare_providers(left: (&str, &str), right: (&str, &str)) -> std::cmp::Ordering {
	let rank_left = PREFERRED_PROVIDER_IDS
		.iter()
		.position(|id| *id == left.0)
		.unwrap_or(PREFERRED_PROVIDER_IDS.len());
	let rank_right = PREFERRED_PROVIDER_IDS
		.iter()
		.position(|id| *id == right.0)
		.unwrap_or(PREFERRED_PROVIDER_IDS.len());
	match rank_left.cmp(&rank_right) {
		std::cmp::Ordering::Equal => provider_display_name(left.0, left.1)
			.to_lowercase()
			.cmp(&provider_display_name(right.0, right.1).to_lowercase()),
		order => order,
	}
}
