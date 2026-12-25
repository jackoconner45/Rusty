//! Port of `packages/coding-agent/src/rpc-entry.ts`.
//!
//! Runs the CLI in RPC mode; the Rust binary combines the `pi` wrapper and `main.ts`, so this
//! module supplies the alternate RPC entry point for embedders/tests.

use crate::cli::setup::setup_cli;
use crate::main_entry::{MainOptions, main};

/// Run the CLI with `--mode rpc` prepended and return the process exit code.
pub async fn run_rpc_entry(args: Vec<String>) -> i32 {
	setup_cli();
	let mut full_args = vec!["--mode".to_string(), "rpc".to_string()];
	full_args.extend(args);
	main(full_args, Some(MainOptions::default())).await
}
