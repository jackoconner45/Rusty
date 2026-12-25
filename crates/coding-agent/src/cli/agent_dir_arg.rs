//! Port of `packages/coding-agent/src/cli/agent-dir-arg.ts`.

#![allow(unsafe_code)]

use crate::config::{ENV_AGENT_DIR, expand_tilde_path, set_agent_dir_override};
use crate::utils::paths::{PathInputOptions, resolve_path};

/// The arguments without `--agent-dir <dir>`, and the directory it named (the last one wins).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentDirArg {
	Ok {
		args: Vec<String>,
		agent_dir: Option<String>,
	},
	Error {
		message: String,
	},
}

/// Resolve a `--agent-dir` value to an absolute path against the process cwd, as the reference's
/// `resolve(expandTildePath(dir))` does.
fn resolve_agent_dir(dir: &str) -> String {
	let cwd = std::env::current_dir()
		.map(|path| path.to_string_lossy().into_owned())
		.unwrap_or_else(|_| ".".to_string());
	resolve_path(&expand_tilde_path(dir), &cwd, &PathInputOptions::default())
}

/// Take `--agent-dir <dir>` out of the arguments and set the agent dir to it as
/// an absolute path.
pub fn apply_agent_dir_arg(args: &[String]) -> AgentDirArg {
	let result = take_agent_dir_arg(args);
	if let AgentDirArg::Ok {
		agent_dir: Some(dir), ..
	} = &result
	{
		let resolved = resolve_agent_dir(dir);
		set_agent_dir_override(Some(resolved.clone()));
		// The reference sets PI_CODING_AGENT_DIR; child processes and the exported
		// `getAgentDir()` read it from the environment.
		unsafe {
			std::env::set_var(ENV_AGENT_DIR, &resolved);
		}
	}
	result
}

fn take_agent_dir_arg(args: &[String]) -> AgentDirArg {
	let mut rest: Vec<String> = Vec::new();
	let mut agent_dir: Option<String> = None;
	let mut index = 0usize;
	while index < args.len() {
		let arg = &args[index];
		if arg == "--" {
			rest.extend(args[index..].iter().cloned());
			break;
		}
		if arg != "--agent-dir" {
			rest.push(arg.clone());
			index += 1;
			continue;
		}
		index += 1;
		match args.get(index) {
			Some(value) if !value.is_empty() => agent_dir = Some(value.clone()),
			_ => {
				return AgentDirArg::Error {
					message: "--agent-dir requires a directory".into(),
				};
			}
		}
		index += 1;
	}
	AgentDirArg::Ok { args: rest, agent_dir }
}

#[cfg(test)]
mod tests {
	use super::*;

	fn argv(values: &[&str]) -> Vec<String> {
		values.iter().map(|value| value.to_string()).collect()
	}

	fn tree(args: &[String]) -> AgentDirArg {
		take_agent_dir_arg(args)
	}

	#[test]
	fn returns_arguments_unchanged_without_the_flag() {
		assert_eq!(
			tree(&argv(&["--session", "abc"])),
			AgentDirArg::Ok {
				args: argv(&["--session", "abc"]),
				agent_dir: None
			}
		);
	}

	#[test]
	fn takes_the_flag_out_in_any_position() {
		assert_eq!(
			tree(&argv(&["--agent-dir", "/tmp/agent", "install", "npm:foo"])),
			AgentDirArg::Ok {
				args: argv(&["install", "npm:foo"]),
				agent_dir: Some("/tmp/agent".into())
			}
		);
		assert_eq!(
			tree(&argv(&["--session", "abc", "--agent-dir", "/tmp/agent"])),
			AgentDirArg::Ok {
				args: argv(&["--session", "abc"]),
				agent_dir: Some("/tmp/agent".into())
			}
		);
	}

	#[test]
	fn last_agent_dir_wins() {
		assert_eq!(
			tree(&argv(&["--agent-dir", "/a", "--agent-dir", "/b"])),
			AgentDirArg::Ok {
				args: Vec::new(),
				agent_dir: Some("/b".into())
			}
		);
	}

	#[test]
	fn resolves_relative_and_tilde_paths_to_absolute_paths() {
		let cwd = std::env::current_dir().expect("cwd");
		assert_eq!(
			resolve_agent_dir("relative/agent"),
			cwd.join("relative/agent").to_string_lossy()
		);
		let home = crate::utils::paths::home_dir();
		assert_eq!(
			resolve_agent_dir("~/custom-agent"),
			std::path::Path::new(&home).join("custom-agent").to_string_lossy()
		);
	}

	#[test]
	fn leaves_arguments_after_double_dash_as_messages() {
		assert_eq!(
			tree(&argv(&["-p", "--", "--agent-dir", "/a"])),
			AgentDirArg::Ok {
				args: argv(&["-p", "--", "--agent-dir", "/a"]),
				agent_dir: None
			}
		);
	}

	#[test]
	fn reports_a_missing_directory() {
		assert_eq!(
			tree(&argv(&["--agent-dir"])),
			AgentDirArg::Error {
				message: "--agent-dir requires a directory".into()
			}
		);
		assert_eq!(
			tree(&argv(&["--agent-dir", ""])),
			AgentDirArg::Error {
				message: "--agent-dir requires a directory".into()
			}
		);
	}
}
