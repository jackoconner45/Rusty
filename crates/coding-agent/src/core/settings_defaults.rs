//! Port of `packages/coding-agent/src/core/settings-defaults.ts`.
//!
//! `SETTINGS_DEFAULTS` is expressed as a JSON object so deep-merge and
//! migration operate on the same shape the reference keeps in memory.

use serde_json::{Value, json};

/// `DEFAULT_MAX_AGENT_RETRY_DELAY_MS` from `packages/ai/src/utils/retry.ts`.
pub const DEFAULT_MAX_AGENT_RETRY_DELAY_MS: i64 = 60_000;
/// `DEFAULT_HTTP_IDLE_TIMEOUT_MS` from `core/http-dispatcher.ts`.
pub const DEFAULT_HTTP_IDLE_TIMEOUT_MS: i64 = 300_000;

/// Runtime defaults shared by settings accessors and the published JSON Schema.
pub fn settings_defaults() -> Value {
	json!({
		"transport": "auto",
		"sessionShareDestination": "auto",
		"steeringMode": "one-at-a-time",
		"followUpMode": "one-at-a-time",
		"compaction": {
			"enabled": true,
			"reserveTokens": 16384,
			"keepRecentTokens": 20000
		},
		"branchSummary": {
			"reserveTokens": 16384,
			"skipPrompt": false
		},
		"retry": {
			"enabled": true,
			"maxRetries": 3,
			"baseDelayMs": 2000,
			"maxAgentDelayMs": DEFAULT_MAX_AGENT_RETRY_DELAY_MS,
			"provider": {
				"maxRetryDelayMs": 60000
			}
		},
		"hideThinkingBlock": false,
		"quietStartup": false,
		"defaultProjectTrust": "ask",
		"collapseChangelog": false,
		"enableAnalytics": false,
		"enableSkillCommands": true,
		"terminal": {
			"showImages": true,
			"imageWidthCells": 60,
			"clearOnShrink": false,
			"showTerminalProgress": false
		},
		"images": {
			"autoResize": true,
			"blockImages": false
		},
		"doubleEscapeAction": "tree",
		"treeFilterMode": "default",
		"editorPaddingX": 0,
		"outputPad": 1,
		"autocompleteMaxVisible": 5,
		"markdown": {
			"codeBlockIndent": "  ",
			"mermaid": "streaming",
			"showLinkUrls": false
		},
		"warnings": {
			"anthropicExtraUsage": true
		},
		"notices": {
			"cacheMisses": false,
			"cacheWarming": false,
			"compactionCosts": false,
			"reasoningDrops": false
		},
		"cacheWarming": "idle",
		"tuiMode": "fullscreen",
		"fullscreenExitOutput": "transcript",
		"fullscreenScrollbar": "auto",
		"fullscreenCopyOnSelect": true,
		"fullscreenWheelScrollLines": "auto"
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn defaults_match_reference_values() {
		let defaults = settings_defaults();
		assert_eq!(defaults["compaction"]["reserveTokens"], 16384);
		assert_eq!(defaults["retry"]["maxAgentDelayMs"], 60000);
		assert_eq!(defaults["markdown"]["mermaid"], "streaming");
	}
}
