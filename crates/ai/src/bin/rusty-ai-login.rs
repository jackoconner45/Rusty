//! Dev login command, mirroring `packages/ai/src/cli.ts`.

#[tokio::main]
async fn main() {
	let args: Vec<String> = std::env::args().skip(1).collect();
	if let Err(error) = rusty_ai::cli::run(&args).await {
		eprintln!("Error: {error}");
		std::process::exit(1);
	}
}
