//! Port of `packages/coding-agent/src/core/settings-diagnostics.ts`.

use std::collections::HashSet;

use crate::core::diagnostics::AgentSessionRuntimeDiagnostic;
use crate::core::settings_manager::SettingsManager;

pub fn collect_settings_diagnostics(settings_manager: &mut SettingsManager) -> Vec<AgentSessionRuntimeDiagnostic> {
	settings_manager
		.drain_errors()
		.into_iter()
		.map(|error| {
			let message = match &error.path {
				Some(path) => format!("Invalid settings file {path}: {}", error.message),
				None => format!("Invalid {} settings: {}", error.scope.as_str(), error.message),
			};
			AgentSessionRuntimeDiagnostic {
				diagnostic_type: "warning".into(),
				message,
			}
		})
		.collect()
}

/// Remove duplicate type/message diagnostics while preserving their first occurrence.
pub fn deduplicate_diagnostics(diagnostics: Vec<AgentSessionRuntimeDiagnostic>) -> Vec<AgentSessionRuntimeDiagnostic> {
	let mut seen = HashSet::new();
	diagnostics
		.into_iter()
		.filter(|diagnostic| seen.insert((diagnostic.diagnostic_type.clone(), diagnostic.message.clone())))
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::core::settings_manager::SettingsManager;

	#[test]
	fn includes_settings_file_path_for_file_backed_storage() {
		let root = std::env::temp_dir().join(format!("rusty-settings-diag-{}", rand::random::<u64>()));
		let _ = std::fs::remove_dir_all(&root);
		let agent_dir = root.join("agent");
		std::fs::create_dir_all(&agent_dir).unwrap();
		let settings_path = agent_dir.join("settings.json");
		std::fs::write(&settings_path, "{").unwrap();
		let mut manager = SettingsManager::create(&root.to_string_lossy(), &agent_dir.to_string_lossy(), true);
		let diagnostics = collect_settings_diagnostics(&mut manager);
		assert_eq!(diagnostics.len(), 1);
		assert_eq!(diagnostics[0].diagnostic_type, "warning");
		assert!(
			diagnostics[0]
				.message
				.contains(&format!("Invalid settings file {}:", settings_path.to_string_lossy()))
		);
		let _ = std::fs::remove_dir_all(&root);
	}

	#[test]
	fn falls_back_to_scope_without_file_path() {
		let mut manager = crate::core::settings_manager::tests_support::manager_with_error(
			crate::core::settings_manager::SettingsScope::Global,
			"backend failed",
		);
		let diagnostics = collect_settings_diagnostics(&mut manager);
		assert_eq!(diagnostics.len(), 1);
		assert_eq!(diagnostics[0].diagnostic_type, "warning");
		assert_eq!(diagnostics[0].message, "Invalid global settings: backend failed");
	}

	#[test]
	fn deduplicates_by_type_and_message() {
		let warning = AgentSessionRuntimeDiagnostic {
			diagnostic_type: "warning".into(),
			message: "Invalid settings file /tmp/settings.json".into(),
		};
		let duplicate = warning.clone();
		let error = AgentSessionRuntimeDiagnostic {
			diagnostic_type: "error".into(),
			..warning.clone()
		};
		assert_eq!(
			deduplicate_diagnostics(vec![warning.clone(), duplicate, error.clone()]),
			vec![warning, error]
		);
	}
}
