//! Port of `packages/coding-agent/src/modes/interactive/theme/theme-schema.ts`.
//!
//! The reference compiles a TypeBox schema; the port validates by hand and keeps
//! the same error text, including the grouped "Missing required color tokens"
//! list.

use serde_json::Value;

use crate::modes::interactive::theme::theme_tokens::{THEME_TOKENS, ThemeTokenDescriptor};

fn is_color_value(value: &Value) -> bool {
	match value {
		Value::String(_) => true,
		Value::Number(number) => number.as_i64().map(|n| (0..=255).contains(&n)).unwrap_or(false),
		_ => false,
	}
}

fn is_required(descriptor: &ThemeTokenDescriptor) -> bool {
	descriptor.fallback.is_none()
}

/// Validate one theme document, returning a message that names the offending tokens.
pub fn validate_theme_json(label: &str, json: &Value) -> Result<Value, String> {
	let Some(object) = json.as_object() else {
		return Err(format!(
			"Invalid theme \"{label}\":\n\nOther errors:\n  - /: must be object"
		));
	};

	if let Some(name) = object.get("name").and_then(Value::as_str)
		&& name.contains('/')
	{
		return Err(format!(
			"Invalid theme name \"{name}\": theme names cannot contain \"/\" because it is reserved for automatic light/dark theme settings."
		));
	}

	let mut missing_colors: Vec<&str> = Vec::new();
	let mut other_errors: Vec<String> = Vec::new();
	for key in object.keys() {
		if !matches!(
			key.as_str(),
			"$schema" | "name" | "appearance" | "vars" | "colors" | "export"
		) {
			other_errors.push(format!("  - /{key}: must not have additional properties"));
		}
	}
	if let Some(schema) = object.get("$schema")
		&& !schema.is_string()
	{
		other_errors.push("  - /$schema: must be string".into());
	}

	match object.get("name") {
		Some(Value::String(name)) if name.is_empty() => {
			other_errors.push("  - /name: must not be empty".into());
		}
		Some(Value::String(_)) => {}
		Some(_) => other_errors.push("  - /name: must be string".into()),
		None => other_errors.push("  - /name: must have required property 'name'".into()),
	}

	if let Some(appearance) = object.get("appearance")
		&& !matches!(appearance.as_str(), Some("dark") | Some("light"))
	{
		other_errors.push("  - /appearance: must be \"dark\" or \"light\"".into());
	}

	if let Some(vars) = object.get("vars") {
		match vars.as_object() {
			Some(vars) => {
				for (name, value) in vars {
					if !is_color_value(value) {
						other_errors.push(format!("  - /vars/{name}: must be a color value"));
					}
				}
			}
			None => other_errors.push("  - /vars: must be object".into()),
		}
	}

	match object.get("colors") {
		None => missing_colors.extend(
			THEME_TOKENS
				.iter()
				.filter(|descriptor| is_required(descriptor))
				.map(|descriptor| descriptor.name),
		),
		Some(Value::Object(colors)) => {
			for descriptor in THEME_TOKENS {
				match colors.get(descriptor.name) {
					None if is_required(descriptor) => missing_colors.push(descriptor.name),
					None => {}
					Some(value) if is_color_value(value) => {}
					Some(_) => other_errors.push(format!("  - /colors/{}: must be a color value", descriptor.name)),
				}
			}
			for key in colors.keys() {
				if !THEME_TOKENS.iter().any(|descriptor| descriptor.name == key) {
					other_errors.push(format!("  - /colors/{key}: must not have additional properties"));
				}
			}
		}
		Some(_) => other_errors.push("  - /colors: must be object".into()),
	}

	if let Some(export) = object.get("export") {
		match export.as_object() {
			Some(export) => {
				for key in ["pageBg", "cardBg", "infoBg"] {
					if let Some(value) = export.get(key)
						&& !is_color_value(value)
					{
						other_errors.push(format!("  - /export/{key}: must be a color value"));
					}
				}
				for key in export.keys() {
					if !matches!(key.as_str(), "pageBg" | "cardBg" | "infoBg") {
						other_errors.push(format!("  - /export/{key}: must not have additional properties"));
					}
				}
			}
			None => other_errors.push("  - /export: must be object".into()),
		}
	}

	if !missing_colors.is_empty() || !other_errors.is_empty() {
		let mut message = format!("Invalid theme \"{label}\":\n");
		if !missing_colors.is_empty() {
			missing_colors.sort_unstable();
			message.push_str("\nMissing required color tokens:\n");
			message.push_str(
				&missing_colors
					.iter()
					.map(|color| format!("  - {color}"))
					.collect::<Vec<_>>()
					.join("\n"),
			);
			message.push_str("\n\nPlease add these colors to your theme's \"colors\" object.");
			message.push_str("\nSee the built-in themes (dark.json, light.json) for reference values.");
		}
		if !other_errors.is_empty() {
			message.push_str(&format!("\n\nOther errors:\n{}", other_errors.join("\n")));
		}
		return Err(message);
	}

	Ok(json.clone())
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	fn full_colors() -> Value {
		let mut colors = serde_json::Map::new();
		for descriptor in THEME_TOKENS {
			colors.insert(descriptor.name.into(), json!(""));
		}
		Value::Object(colors)
	}

	#[test]
	fn accepts_valid_theme() {
		let theme = json!({ "name": "dark", "colors": full_colors() });
		assert!(validate_theme_json("dark", &theme).is_ok());
	}

	#[test]
	fn names_missing_tokens() {
		let mut colors = full_colors();
		colors.as_object_mut().unwrap().remove("accent");
		let theme = json!({ "name": "x", "colors": colors });
		let error = validate_theme_json("x", &theme).unwrap_err();
		assert!(error.contains("Missing required color tokens"));
		assert!(error.contains("- accent"));
	}

	#[test]
	fn rejects_slash_in_name() {
		let theme = json!({ "name": "dark/light", "colors": full_colors() });
		assert!(validate_theme_json("x", &theme).unwrap_err().contains("cannot contain"));
	}
}
