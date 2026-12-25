//! Port of `packages/coding-agent/src/utils/pi-user-agent.ts`.

use rusty_ai::types::{ClientIdentity, UserAgentMode};
use rusty_ai::utils::identity::format_user_agent;

/// The agent's `User-Agent` for its own requests, ending in the client token
/// `rusty-coding-agent`.
pub fn get_pi_user_agent(version: &str) -> String {
	format_user_agent(Some(&ClientIdentity {
		user_agent: Some(UserAgentMode::Detailed),
		attribution: None,
		version: Some(version.to_string()),
		client: Some("rusty-coding-agent".into()),
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ends_with_client_token() {
		let agent = get_pi_user_agent("1.2.3");
		assert!(agent.starts_with("rusty/"));
		assert!(agent.contains("1.2.3"));
		assert!(agent.ends_with("rusty-coding-agent"));
	}
}
