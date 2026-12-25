//! `rusty` entrypoint (the combined `cli.ts` wrapper and `main.ts` port lives in `main_entry`).

use rusty_coding_agent::cli::setup::setup_cli;
use rusty_coding_agent::main_entry;

fn main() {
	let args: Vec<String> = std::env::args().skip(1).collect();
	setup_cli();
	let runtime = tokio::runtime::Builder::new_multi_thread()
		.enable_all()
		.build()
		.expect("tokio runtime");
	let code = runtime.block_on(main_entry::main(args, None));
	if code != 0 {
		std::process::exit(code);
	}
}
