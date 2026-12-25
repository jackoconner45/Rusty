//! Port of `packages/coding-agent/src/core/experimental.ts`.

pub fn are_experimental_features_enabled() -> bool {
	std::env::var("RUSTY_EXPERIMENTAL")
		.map(|value| value == "1")
		.unwrap_or(false)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_env_flag() {
		// Default environment does not enable it.
		if std::env::var("RUSTY_EXPERIMENTAL").is_err() {
			assert!(!are_experimental_features_enabled());
		}
	}
}
