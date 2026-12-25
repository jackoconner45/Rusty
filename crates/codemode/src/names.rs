//! Port of `packages/codemode/src/names.ts`: how code mode names tools.

/// The identifier a script uses for a tool: characters that are not valid in a JavaScript identifier become `_`.
pub fn to_codemode_identifier(name: &str) -> String {
	let mut identifier = String::new();
	for character in name.chars() {
		let valid = if identifier.is_empty() {
			character.is_ascii_alphabetic() || character == '_' || character == '$'
		} else {
			character.is_ascii_alphanumeric() || character == '_' || character == '$'
		};
		identifier.push(if valid { character } else { '_' });
	}
	if identifier.is_empty() { "_".into() } else { identifier }
}

/// A name as code mode compares the names scripts write: lowercase, without punctuation.
pub fn comparable_name(name: &str) -> String {
	name.to_lowercase()
		.chars()
		.filter(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
		.collect()
}

/// The tool `name` names among `tools`: the exact name, else the only one equal by [`comparable_name`].
pub fn find_tool_named<'a, T: HasName>(tools: &'a [T], name: &str) -> Option<&'a T> {
	if let Some(exact) = tools.iter().find(|tool| tool.name() == name) {
		return Some(exact);
	}
	let wanted = comparable_name(name);
	let close: Vec<&T> = tools
		.iter()
		.filter(|tool| comparable_name(tool.name()) == wanted)
		.collect();
	if close.len() == 1 { Some(close[0]) } else { None }
}

pub trait HasName {
	fn name(&self) -> &str;
}

impl HasName for crate::discovery::DiscoveryTool {
	fn name(&self) -> &str {
		&self.name
	}
}

impl HasName for crate::types::CodemodeDeclaredTool {
	fn name(&self) -> &str {
		&self.name
	}
}

/// The pending namespace a call's name is under: the longest namespace that `name` starts with, followed by `__`.
pub fn pending_namespace_of(name: &str, namespaces: &[String]) -> Option<String> {
	let mut found: Option<&String> = None;
	for namespace in namespaces {
		if name.starts_with(&format!("{namespace}__")) && found.is_none_or(|current| namespace.len() > current.len()) {
			found = Some(namespace);
		}
	}
	found.cloned()
}
