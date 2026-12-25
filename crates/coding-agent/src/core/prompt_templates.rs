//! Port of `packages/coding-agent/src/core/prompt-templates.ts`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

use crate::config::CONFIG_DIR_NAME;
use crate::core::diagnostics::ResourceDiagnostic;
use crate::core::source_info::{SourceInfo, SourceScope, SyntheticSourceInfoOptions, create_synthetic_source_info};
use crate::utils::frontmatter::{FrontmatterValue, parse_frontmatter_result};
use crate::utils::paths::{PathInputOptions, is_path_within, resolve_path};

#[derive(Debug, Clone, PartialEq)]
pub struct PromptTemplate {
	pub name: String,
	pub description: String,
	pub argument_hint: Option<String>,
	pub content: String,
	pub source_info: SourceInfo,
	pub file_path: String,
}

#[derive(Debug, Clone, Default)]
pub struct LoadPromptTemplatesResult {
	pub templates: Vec<PromptTemplate>,
	pub diagnostics: Vec<ResourceDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct LoadPromptTemplatesOptions {
	pub cwd: String,
	pub agent_dir: String,
	pub prompt_paths: Vec<String>,
	pub include_defaults: bool,
}

/// Parse command arguments respecting quoted strings (bash-style).
pub fn parse_command_args(args_string: &str) -> Vec<String> {
	let chars: Vec<char> = args_string.chars().collect();
	let mut args = Vec::new();
	let mut current = String::new();
	let mut has_token = false;
	let mut in_quote: Option<char> = None;
	let mut quote_start = 0;
	let mut index = 0;
	while index < chars.len() {
		let ch = chars[index];
		if let Some(quote) = in_quote {
			if ch == '\\' && chars.get(index + 1) == Some(&quote) {
				current.push(quote);
				index += 1;
			} else if ch == quote {
				in_quote = None;
			} else {
				current.push(ch);
			}
		} else if (ch == '"' || ch == '\'') && !has_token {
			in_quote = Some(ch);
			quote_start = index;
			has_token = true;
		} else if ch.is_whitespace() {
			if has_token {
				args.push(std::mem::take(&mut current));
				has_token = false;
			}
		} else {
			current.push(ch);
			has_token = true;
		}
		if in_quote.is_some() && index == chars.len() - 1 {
			in_quote = None;
			current = chars[quote_start].to_string();
			index = quote_start;
		}
		index += 1;
	}
	if has_token {
		args.push(current);
	}
	args
}

fn substitute_regex() -> &'static Regex {
	static RE: OnceLock<Regex> = OnceLock::new();
	RE.get_or_init(|| {
		Regex::new(r"\$\{(\d+|ARGUMENTS|@):-([^}]*)\}|\$\{@:(\d+)(?::(\d+))?\}|\$(ARGUMENTS|@|\d+)").unwrap()
	})
}

/// Substitute `$1`, `$@`, `$ARGUMENTS`, `${N:-default}` and `${@:N[:L]}`.
pub fn substitute_args(content: &str, args: &[String]) -> String {
	let all_args = args.join(" ");
	substitute_regex()
		.replace_all(content, |captures: &regex::Captures| {
			if let Some(target) = captures.get(1) {
				let value = match target.as_str() {
					"@" | "ARGUMENTS" => Some(all_args.clone()),
					number => number
						.parse::<usize>()
						.ok()
						.and_then(|index| index.checked_sub(1))
						.and_then(|index| args.get(index).cloned()),
				};
				return match value {
					Some(value) if !value.is_empty() => value,
					_ => captures.get(2).map(|value| value.as_str()).unwrap_or("").to_string(),
				};
			}
			if let Some(start) = captures.get(3) {
				let start = start.as_str().parse::<usize>().unwrap_or(1).saturating_sub(1);
				if let Some(length) = captures.get(4) {
					let length = length.as_str().parse::<usize>().unwrap_or(0);
					return args
						.iter()
						.skip(start)
						.take(length)
						.cloned()
						.collect::<Vec<_>>()
						.join(" ");
				}
				return args.iter().skip(start).cloned().collect::<Vec<_>>().join(" ");
			}
			match captures.get(5).map(|value| value.as_str()).unwrap_or("") {
				"ARGUMENTS" | "@" => all_args.clone(),
				number => number
					.parse::<usize>()
					.ok()
					.and_then(|index| index.checked_sub(1))
					.and_then(|index| args.get(index).cloned())
					.unwrap_or_default(),
			}
		})
		.into_owned()
}

fn source_info_for(file_path: &str, base_dir: &str, scope: Option<SourceScope>) -> SourceInfo {
	create_synthetic_source_info(
		file_path,
		SyntheticSourceInfoOptions {
			source: "local".into(),
			scope,
			origin: None,
			base_dir: Some(base_dir.to_string()),
			changelog_path: None,
		},
	)
}

struct LoadedTemplate {
	template: Option<PromptTemplate>,
	diagnostics: Vec<ResourceDiagnostic>,
}

fn load_template_from_file(file_path: &Path, source_info: SourceInfo) -> LoadedTemplate {
	let path_string = file_path.to_string_lossy().into_owned();
	let mut diagnostics = Vec::new();
	let raw_content = match std::fs::read_to_string(file_path) {
		Ok(content) => content,
		Err(error) => {
			diagnostics.push(ResourceDiagnostic::warning(error.to_string(), Some(path_string)));
			return LoadedTemplate {
				template: None,
				diagnostics,
			};
		}
	};
	let parsed = match parse_frontmatter_result(&raw_content) {
		Ok(parsed) => parsed,
		Err(error) => {
			diagnostics.push(ResourceDiagnostic::warning(error.to_string(), Some(path_string)));
			return LoadedTemplate {
				template: None,
				diagnostics,
			};
		}
	};
	let name = file_path
		.file_name()
		.map(|name| {
			let name = name.to_string_lossy();
			name.strip_suffix(".md").unwrap_or(&name).to_string()
		})
		.unwrap_or_default();
	let mut description = parsed
		.frontmatter
		.get("description")
		.and_then(FrontmatterValue::as_str)
		.unwrap_or("")
		.to_string();
	if description.is_empty()
		&& let Some(first_line) = parsed.body.split('\n').find(|line| !line.trim().is_empty())
	{
		let chars: Vec<char> = first_line.chars().collect();
		description = chars.iter().take(60).collect();
		if chars.len() > 60 {
			description.push_str("...");
		}
	}
	let argument_hint = parsed
		.frontmatter
		.get("argument-hint")
		.and_then(FrontmatterValue::as_str)
		.filter(|value| !value.is_empty())
		.map(str::to_string);
	LoadedTemplate {
		template: Some(PromptTemplate {
			name,
			description,
			argument_hint,
			content: parsed.body,
			source_info,
			file_path: path_string,
		}),
		diagnostics,
	}
}

fn load_templates_from_dir(dir: &Path, get_source_info: &dyn Fn(&Path) -> SourceInfo) -> LoadPromptTemplatesResult {
	let mut result = LoadPromptTemplatesResult::default();
	let Ok(entries) = std::fs::read_dir(dir) else {
		return result;
	};
	let mut paths: Vec<PathBuf> = entries
		.filter_map(|entry| entry.ok())
		.map(|entry| entry.path())
		.collect();
	paths.sort();
	for path in paths {
		if !path.is_file() {
			continue;
		}
		let name = path
			.file_name()
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_default();
		if !name.ends_with(".md") {
			continue;
		}
		let loaded = load_template_from_file(&path, get_source_info(&path));
		if let Some(template) = loaded.template {
			result.templates.push(template);
		}
		result.diagnostics.extend(loaded.diagnostics);
	}
	result
}

pub fn load_prompt_templates(options: LoadPromptTemplatesOptions) -> LoadPromptTemplatesResult {
	let resolved_cwd = resolve_path(&options.cwd, &options.cwd, &PathInputOptions::default());
	let resolved_agent_dir = resolve_path(&options.agent_dir, &options.agent_dir, &PathInputOptions::default());
	let global_prompts_dir = Path::new(&resolved_agent_dir).join("prompts");
	let project_prompts_dir = Path::new(&resolved_cwd).join(CONFIG_DIR_NAME).join("prompts");

	let source_info = |resolved: &Path| -> SourceInfo {
		let resolved_string = resolved.to_string_lossy().into_owned();
		if is_path_within(&global_prompts_dir.to_string_lossy(), &resolved_string) {
			return source_info_for(
				&resolved_string,
				&global_prompts_dir.to_string_lossy(),
				Some(SourceScope::User),
			);
		}
		if is_path_within(&project_prompts_dir.to_string_lossy(), &resolved_string) {
			return source_info_for(
				&resolved_string,
				&project_prompts_dir.to_string_lossy(),
				Some(SourceScope::Project),
			);
		}
		let base_dir = if resolved.is_dir() {
			resolved_string.clone()
		} else {
			resolved
				.parent()
				.map(|parent| parent.to_string_lossy().into_owned())
				.unwrap_or_default()
		};
		source_info_for(&resolved_string, &base_dir, None)
	};

	let mut result = LoadPromptTemplatesResult::default();
	if options.include_defaults {
		let global = load_templates_from_dir(&global_prompts_dir, &source_info);
		result.templates.extend(global.templates);
		result.diagnostics.extend(global.diagnostics);
		let project = load_templates_from_dir(&project_prompts_dir, &source_info);
		result.templates.extend(project.templates);
		result.diagnostics.extend(project.diagnostics);
	}

	for raw_path in &options.prompt_paths {
		let resolved = resolve_path(raw_path, &resolved_cwd, &PathInputOptions::default());
		let path = Path::new(&resolved);
		if !path.exists() {
			continue;
		}
		if path.is_dir() {
			let loaded = load_templates_from_dir(path, &source_info);
			result.templates.extend(loaded.templates);
			result.diagnostics.extend(loaded.diagnostics);
		} else if path.is_file() && resolved.ends_with(".md") {
			let loaded = load_template_from_file(path, source_info(path));
			if let Some(template) = loaded.template {
				result.templates.push(template);
			}
			result.diagnostics.extend(loaded.diagnostics);
		}
	}
	result
}

/// Expand a `/template args` match, or return the text unchanged.
pub fn expand_prompt_template(text: &str, templates: &[PromptTemplate]) -> String {
	if !text.starts_with('/') {
		return text.to_string();
	}
	static RE: OnceLock<Regex> = OnceLock::new();
	let regex = RE.get_or_init(|| Regex::new(r"^/([^\s]+)(?:\s+([\s\S]*))?$").unwrap());
	let Some(captures) = regex.captures(text) else {
		return text.to_string();
	};
	let template_name = captures.get(1).map(|value| value.as_str()).unwrap_or("");
	let args_string = captures.get(2).map(|value| value.as_str()).unwrap_or("");
	if let Some(template) = templates.iter().find(|template| template.name == template_name) {
		return substitute_args(&template.content, &parse_command_args(args_string));
	}
	text.to_string()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_quoted_arguments() {
		assert_eq!(
			parse_command_args(r#"one "two three" 'four' five"#),
			vec!["one", "two three", "four", "five"]
		);
		assert_eq!(parse_command_args(r#"say "hi""#), vec!["say", "hi"]);
		assert_eq!(parse_command_args("don't"), vec!["don't"]);
		assert_eq!(parse_command_args("\"open"), vec!["\"open"]);
		assert_eq!(parse_command_args("\"\""), vec![""]);
	}

	#[test]
	fn substitutes_positional_and_all_arguments() {
		let args = vec!["a".to_string(), "b".to_string(), "c".to_string()];
		assert_eq!(substitute_args("$1-$2-$@", &args), "a-b-a b c");
		assert_eq!(substitute_args("${ARGUMENTS}", &args), "${ARGUMENTS}");
		assert_eq!(substitute_args("${3:-fallback}", &args), "c");
		assert_eq!(substitute_args("${9:-fallback}", &args), "fallback");
		assert_eq!(substitute_args("${@:2}", &args), "b c");
		assert_eq!(substitute_args("${@:2:1}", &args), "b");
		assert_eq!(substitute_args("$9", &args), "");
	}

	#[test]
	fn loads_and_expands_templates() {
		let dir = std::env::temp_dir().join(format!("rusty-prompts-{}", rand::random::<u64>()));
		let prompts = dir.join("prompts");
		std::fs::create_dir_all(&prompts).unwrap();
		std::fs::write(
			prompts.join("greet.md"),
			"---\ndescription: Greets someone\nargument-hint: name\n---\nHello $1!",
		)
		.unwrap();
		let result = load_prompt_templates(LoadPromptTemplatesOptions {
			cwd: dir.to_string_lossy().into_owned(),
			agent_dir: dir.to_string_lossy().into_owned(),
			prompt_paths: vec![prompts.to_string_lossy().into_owned()],
			include_defaults: false,
		});
		assert_eq!(result.templates.len(), 1);
		assert_eq!(result.templates[0].description, "Greets someone");
		assert_eq!(
			expand_prompt_template("/greet world", &result.templates),
			"Hello world!"
		);
		assert_eq!(expand_prompt_template("/other x", &result.templates), "/other x");
		let _ = std::fs::remove_dir_all(&dir);
	}

	fn sub(template: &str, args: &[&str]) -> String {
		let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
		substitute_args(template, &args)
	}

	#[test]
	fn substitutes_all_documented_patterns() {
		assert_eq!(sub("Test: $ARGUMENTS", &["a", "b", "c"]), "Test: a b c");
		assert_eq!(sub("Test: $@", &["a", "b", "c"]), "Test: a b c");
		assert_eq!(sub("$ARGUMENTS", &["$1", "$ARGUMENTS"]), "$1 $ARGUMENTS");
		assert_eq!(sub("$@", &["$100", "$1"]), "$100 $1");
		assert_eq!(sub("$1: $ARGUMENTS", &["prefix", "a", "b"]), "prefix: prefix a b");
		assert_eq!(sub("Test: $ARGUMENTS", &[]), "Test: ");
		assert_eq!(sub("Test: $1", &[]), "Test: ");
		assert_eq!(sub("$0", &["a", "b"]), "");
		assert_eq!(sub("${0:-fallback}", &["a", "b"]), "fallback");
		assert_eq!(sub("$1.5", &["a"]), "a.5");
		assert_eq!(sub("pre$ARGUMENTS", &["a", "b"]), "prea b");
		assert_eq!(sub("$ARGUMENTS", &["a", "", "c"]), "a  c");
		assert_eq!(sub("$A $$ $ $ARGS", &["a"]), "$A $$ $ $ARGS");
		assert_eq!(
			sub("$arguments $Arguments $ARGUMENTS", &["a", "b"]),
			"$arguments $Arguments a b"
		);
		assert_eq!(sub("Price: \\$100", &[]), "Price: \\");
		let long_args: Vec<String> = (0..100).map(|index| format!("arg{index}")).collect();
		assert_eq!(substitute_args("$ARGUMENTS", &long_args), long_args.join(" "));
		let many: Vec<String> = (0..15).map(|index| format!("val{index}")).collect();
		assert_eq!(substitute_args("$10 $12 $15", &many), "val9 val11 val14");

		assert_eq!(sub("List exactly ${1:-7} next steps", &[]), "List exactly 7 next steps");
		assert_eq!(sub("${@:-default}\n${ARGUMENTS:-default}", &[]), "default\ndefault");
		assert_eq!(
			sub(
				"${@:-default}\n${ARGUMENTS:-default}",
				&["This", "would", "be", "the", "arguments"]
			),
			"This would be the arguments\nThis would be the arguments"
		);
		assert_eq!(sub("Mode: ${1:-brief}", &[""]), "Mode: brief");
		assert_eq!(sub("${1:-7} ${2:-brief}", &["3"]), "3 brief");
		assert_eq!(sub("${1:-7}", &["$ARGUMENTS"]), "$ARGUMENTS");
		assert_eq!(sub("${3:-$ARGUMENTS}", &["a", "b"]), "$ARGUMENTS");
		assert_eq!(sub("${1:-$ARGUMENTS}", &["a", "b"]), "a");
		assert_eq!(sub("${1:-seven steps}", &[]), "seven steps");
		assert_eq!(sub("$1 ${2:-x} $ARGUMENTS", &["a"]), "a x a");

		assert_eq!(sub("${@:2}", &["a", "b", "c", "d"]), "b c d");
		assert_eq!(sub("${@:1}", &["a", "b", "c"]), "a b c");
		assert_eq!(sub("${@:2:2}", &["a", "b", "c", "d"]), "b c");
		assert_eq!(sub("${@:99}", &["a", "b"]), "");
		assert_eq!(sub("${@:2:0}", &["a", "b", "c"]), "");
		assert_eq!(sub("${@:2:99}", &["a", "b", "c"]), "b c");
		assert_eq!(sub("${@:2} vs $@", &["a", "b", "c"]), "b c vs a b c");
		assert_eq!(sub("${@:1}", &["${@:2}", "test"]), "${@:2} test");
		assert_eq!(sub("${@:0}", &["a", "b", "c"]), "a b c");
		assert_eq!(sub("${@:2}", &[]), "");
		assert_eq!(
			sub("Process ${@:2} with $1", &["tool", "file1", "file2"]),
			"Process file1 file2 with tool"
		);
		assert_eq!(sub("prefix${@:2}suffix", &["a", "b", "c"]), "prefixb csuffix");
		let ten_args: Vec<String> = (1..=10).map(|index| format!("arg{index}")).collect();
		assert_eq!(
			substitute_args("${@:5:100}", &ten_args),
			"arg5 arg6 arg7 arg8 arg9 arg10"
		);
	}

	#[test]
	fn parses_command_arguments_like_reference() {
		let parse = |value: &str| parse_command_args(value);
		assert_eq!(parse("a b c"), vec!["a", "b", "c"]);
		assert_eq!(parse("\"first arg\" second"), vec!["first arg", "second"]);
		assert_eq!(parse("'first arg' second"), vec!["first arg", "second"]);
		assert_eq!(
			parse("\"double\" 'single' \"double again\""),
			vec!["double", "single", "double again"]
		);
		assert_eq!(parse(""), Vec::<String>::new());
		assert_eq!(parse("a  b   c"), vec!["a", "b", "c"]);
		assert_eq!(parse("a\tb\tc"), vec!["a", "b", "c"]);
		assert_eq!(parse("\"\" \" \""), vec!["", " "]);
		assert_eq!(parse("a '' c"), vec!["a", "", "c"]);
		assert_eq!(parse("a \"\""), vec!["a", ""]);
		assert_eq!(parse("$100 @user #tag"), vec!["$100", "@user", "#tag"]);
		assert_eq!(parse("日本語 🎉 café"), vec!["日本語", "🎉", "café"]);
		assert_eq!(parse("\"line1\nline2\" second"), vec!["line1\nline2", "second"]);
		assert_eq!(
			parse("label-2\n\nHere is some description #2."),
			vec!["label-2", "Here", "is", "some", "description", "#2."]
		);
		assert_eq!(parse("a\n\n\tb  c"), vec!["a", "b", "c"]);
		assert_eq!(parse("\"quoted \\\"text\\\"\""), vec!["quoted \"text\""]);
		assert_eq!(parse("'it\\'s here' next"), vec!["it's here", "next"]);
		assert_eq!(
			parse("\"C:\\dir\\file\" '\\\\server\\share'"),
			vec!["C:\\dir\\file", "\\\\server\\share"]
		);
		assert_eq!(parse("\"it's\" 'a\\\"b'"), vec!["it's", "a\\\"b"]);
		assert_eq!(parse("say \\\"hi"), vec!["say", "\\\"hi"]);
		assert_eq!(
			parse("why doesn't the user's cache work"),
			vec!["why", "doesn't", "the", "user's", "cache", "work"]
		);
		assert_eq!(parse("'tis the season"), vec!["'tis", "the", "season"]);
		assert_eq!(parse("say \"hello world"), vec!["say", "\"hello", "world"]);
		assert_eq!(parse("a '"), vec!["a", "'"]);
		assert_eq!(parse("\"abc\\\""), vec!["\"abc\\\""]);
		assert_eq!(parse("\"it's\" 'x"), vec!["it's", "'x"]);
		assert_eq!(parse("a b c   "), vec!["a", "b", "c"]);
		assert_eq!(parse("   a b c"), vec!["a", "b", "c"]);
	}

	#[test]
	fn loads_argument_hints_diagnostics_and_expands_integration() {
		let dir = std::env::temp_dir().join(format!("rusty-prompts-load-{}", rand::random::<u64>()));
		let prompts = dir.join("prompts");
		std::fs::create_dir_all(&prompts).unwrap();
		std::fs::write(
			prompts.join("pr.md"),
			"---\ndescription: Review PRs\nargument-hint: \"<PR-URL>\"\n---\nReview: $@",
		)
		.unwrap();
		std::fs::write(
			prompts.join("empty.md"),
			"---\ndescription: Empty hint\nargument-hint: \"\"\n---\nDo something",
		)
		.unwrap();
		std::fs::write(prompts.join("plain.md"), "Plain body").unwrap();
		std::fs::write(
			prompts.join("invalid.md"),
			"---\ndescription: Broken: unquoted colon\n---\nDo something.",
		)
		.unwrap();
		let result = load_prompt_templates(LoadPromptTemplatesOptions {
			cwd: dir.to_string_lossy().into_owned(),
			agent_dir: dir.to_string_lossy().into_owned(),
			prompt_paths: vec![prompts.to_string_lossy().into_owned()],
			include_defaults: false,
		});
		let names: Vec<&str> = result.templates.iter().map(|template| template.name.as_str()).collect();
		assert!(names.contains(&"pr"));
		assert!(names.contains(&"empty"));
		assert!(names.contains(&"plain"));
		assert!(!names.contains(&"invalid"));
		let pr = result.templates.iter().find(|template| template.name == "pr").unwrap();
		assert_eq!(pr.argument_hint.as_deref(), Some("<PR-URL>"));
		assert_eq!(pr.description, "Review PRs");
		let empty = result
			.templates
			.iter()
			.find(|template| template.name == "empty")
			.unwrap();
		assert_eq!(empty.argument_hint, None);
		let plain = result
			.templates
			.iter()
			.find(|template| template.name == "plain")
			.unwrap();
		assert_eq!(plain.description, "Plain body");
		assert_eq!(plain.argument_hint, None);
		assert_eq!(result.diagnostics.len(), 1);
		let diagnostic = &result.diagnostics[0];
		assert_eq!(
			diagnostic.diagnostic_type,
			crate::core::diagnostics::DiagnosticType::Warning
		);
		assert_eq!(
			diagnostic.path.as_deref(),
			Some(prompts.join("invalid.md").to_string_lossy().as_ref())
		);
		assert!(diagnostic.message.contains("line 1, column 14"));

		let review = PromptTemplate {
			name: "review".into(),
			description: "test".into(),
			argument_hint: None,
			content: "Review $2. Focus: ${1:-correctness}.".into(),
			source_info: source_info_for("/tmp/review.md", "/tmp", None),
			file_path: "/tmp/review.md".into(),
		};
		assert_eq!(
			expand_prompt_template("/review \"\" src/index.ts", std::slice::from_ref(&review)),
			"Review src/index.ts. Focus: correctness."
		);
		let arg_test = PromptTemplate {
			name: "arg-test".into(),
			description: "test".into(),
			argument_hint: None,
			content: "- arg1: $1\n- rest: ${@:2}".into(),
			source_info: source_info_for("/tmp/arg-test.md", "/tmp", None),
			file_path: "/tmp/arg-test.md".into(),
		};
		assert_eq!(
			expand_prompt_template("/arg-test label-2\n\nHere is some description #2.", &[arg_test]),
			"- arg1: label-2\n- rest: Here is some description #2."
		);
		let newline = PromptTemplate {
			name: "arg-test".into(),
			description: "test".into(),
			argument_hint: None,
			content: "arg1: $1".into(),
			source_info: source_info_for("/tmp/arg-test.md", "/tmp", None),
			file_path: "/tmp/arg-test.md".into(),
		};
		assert_eq!(
			expand_prompt_template("/arg-test\nlabel-2", &[newline]),
			"arg1: label-2"
		);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
