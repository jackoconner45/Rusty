//! Port of `packages/coding-agent/src/core/client-identity.ts`.

use rusty_ai::types::{ClientIdentity, UserAgentMode};
use rusty_ai::utils::identity::attribution;

use crate::config::VERSION;

/// How the agent identifies itself to providers.
pub fn get_client_identity() -> ClientIdentity {
	ClientIdentity {
		user_agent: Some(UserAgentMode::Detailed),
		attribution: Some(Some(attribution())),
		version: Some(VERSION.to_string()),
		client: Some("rusty-coding-agent".into()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn uses_detailed_agent_client() {
		let identity = get_client_identity();
		assert_eq!(identity.user_agent, Some(UserAgentMode::Detailed));
		assert_eq!(identity.client.as_deref(), Some("rusty-coding-agent"));
		assert_eq!(identity.version.as_deref(), Some(VERSION));
	}
}
