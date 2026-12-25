//! Port of `packages/coding-agent/src/modes/diagnostics-stderr.ts`.

use std::io::IsTerminal;

use crate::core::diagnostics::AgentSessionRuntimeDiagnostic;

fn color_enabled() -> bool {
	if let Ok(value) = std::env::var("FORCE_COLOR") {
		if value == "0" || value.eq_ignore_ascii_case("false") {
			return false;
		}
		if !value.is_empty() {
			return true;
		}
	}
	if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
		return false;
	}
	if std::env::var("TERM").ok().as_deref() == Some("dumb") {
		return false;
	}
	std::io::stderr().is_terminal()
}

fn format_diagnostic(diagnostic: &AgentSessionRuntimeDiagnostic, color: bool) -> String {
	let (prefix, open, close) = match diagnostic.diagnostic_type.as_str() {
		"error" => ("Error: ", "\x1b[31m", "\x1b[39m"),
		"warning" => ("Warning: ", "\x1b[33m", "\x1b[39m"),
		_ => ("", "\x1b[2m", "\x1b[22m"),
	};
	let text = format!("{prefix}{}", diagnostic.message);
	if color { format!("{open}{text}{close}") } else { text }
}

/// Print each diagnostic to stderr as `Error: ...` (red), `Warning: ...` (yellow) or a dim info line.
pub fn write_diagnostics_to_stderr(diagnostics: &[AgentSessionRuntimeDiagnostic]) {
	let color = color_enabled();
	for diagnostic in diagnostics {
		eprintln!("{}", format_diagnostic(diagnostic, color));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn formats_prefixes_without_color_when_captured() {
		let error = AgentSessionRuntimeDiagnostic {
			diagnostic_type: "error".into(),
			message: "bad".into(),
		};
		let warning = AgentSessionRuntimeDiagnostic {
			diagnostic_type: "warning".into(),
			message: "careful".into(),
		};
		let info = AgentSessionRuntimeDiagnostic {
			diagnostic_type: "info".into(),
			message: "note".into(),
		};
		assert_eq!(format_diagnostic(&error, false), "Error: bad");
		assert_eq!(format_diagnostic(&warning, false), "Warning: careful");
		assert_eq!(format_diagnostic(&info, false), "note");
		assert_eq!(format_diagnostic(&error, true), "\x1b[31mError: bad\x1b[39m");
		assert_eq!(format_diagnostic(&warning, true), "\x1b[33mWarning: careful\x1b[39m");
		assert_eq!(format_diagnostic(&info, true), "\x1b[2mnote\x1b[22m");
	}
}
