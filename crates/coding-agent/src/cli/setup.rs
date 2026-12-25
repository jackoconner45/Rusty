//! Port of `packages/coding-agent/src/cli/setup.ts`.

use crate::config::APP_NAME;
use crate::core::http_dispatcher::{DEFAULT_HTTP_IDLE_TIMEOUT_MS, configure_http_dispatcher};

#[allow(unsafe_code)]
fn set_env(name: &str, value: &str) {
	// Matches the reference's process-wide bootstrap environment; called before workers start.
	unsafe {
		std::env::set_var(name, value);
	}
}

/// Bootstrap process-wide CLI settings before settings/providers load.
pub fn setup_cli() {
	let _ = APP_NAME;
	set_env("RUSTY_CODING_AGENT", "true");
	set_env("AI_AGENT", "rusty");
	let _ = configure_http_dispatcher(DEFAULT_HTTP_IDLE_TIMEOUT_MS);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bootstrap_sets_agent_environment() {
		setup_cli();
		assert_eq!(std::env::var("RUSTY_CODING_AGENT").as_deref(), Ok("true"));
		assert_eq!(std::env::var("AI_AGENT").as_deref(), Ok("rusty"));
	}
}
