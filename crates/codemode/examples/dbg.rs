// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use rusty_codemode::*;
use std::sync::Arc;

fn main() {
	let rt = tokio::runtime::Builder::new_multi_thread()
		.enable_all()
		.build()
		.unwrap();
	rt.block_on(async {
		let sandbox = InlineCodemodeSandbox::new(CodemodeSandboxBaseOptions::default());
		let run = sandbox
			.start(
				"return Date.now();",
				CodemodeRunOptions {
					started_at: 1000,
					seed: 1,
					tools: vec![],
					globals: vec![],
					pending_namespaces: vec![],
					store: Default::default(),
					signal: None,
					timeout_ms: Some(3000),
					on_started: None,
					on_call: Arc::new(|_| {}),
					on_idle: None,
				},
			)
			.unwrap();
		println!("{:?}", run.result().await);
	});
}
