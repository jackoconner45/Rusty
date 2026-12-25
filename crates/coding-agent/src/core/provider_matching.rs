//! Port of `packages/coding-agent/src/core/provider-matching.ts`.

pub trait ProviderLike {
	fn id(&self) -> &str;
	fn name(&self) -> &str;
}

/// Match provider IDs and display names exactly, ignoring case and surrounding whitespace.
pub fn find_matching_providers<'a, T: ProviderLike>(providers: &'a [T], provider_ref: &str) -> Vec<&'a T> {
	let normalized = provider_ref.trim().to_lowercase();
	if normalized.is_empty() {
		return Vec::new();
	}
	providers
		.iter()
		.filter(|provider| provider.id().to_lowercase() == normalized || provider.name().to_lowercase() == normalized)
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	struct Provider {
		id: &'static str,
		name: &'static str,
	}

	impl ProviderLike for Provider {
		fn id(&self) -> &str {
			self.id
		}

		fn name(&self) -> &str {
			self.name
		}
	}

	#[test]
	fn matches_id_or_name_case_insensitively() {
		let providers = vec![
			Provider {
				id: "anthropic",
				name: "Anthropic",
			},
			Provider {
				id: "openai",
				name: "OpenAI",
			},
		];
		assert_eq!(find_matching_providers(&providers, " Anthropic ").len(), 1);
		assert_eq!(find_matching_providers(&providers, "OPENAI").len(), 1);
		assert!(find_matching_providers(&providers, " ").is_empty());
		assert!(find_matching_providers(&providers, "nope").is_empty());
	}
}
