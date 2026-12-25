//! Port of `packages/ai/src/cli.ts`: the dev login command.

use std::io::Write;

use tokio::io::{AsyncBufReadExt, BufReader};

use crate::auth::credential_store::{CredentialStore, FileCredentialStore};
use crate::auth::oauth;
use crate::auth::types::{AuthEvent, AuthInteraction, AuthPrompt, AuthSelectOption};
use crate::providers::auth::auth_for;
use crate::providers::builtin::builtin_providers;

/// Providers that expose an OAuth login.
pub fn oauth_providers() -> Vec<(String, String)> {
	let mut providers: Vec<(String, String)> = builtin_providers()
		.into_iter()
		.filter(|provider| auth_for(provider.id()).oauth.is_some())
		.map(|provider| (provider.id().to_string(), provider.name().to_string()))
		.collect();
	// Providers whose catalog is loaded at runtime, or whose API another build supplies.
	for (id, name) in [("radius", "Radius"), ("google-ai-ultra", "Google AI Ultra plan")] {
		if providers.iter().any(|(existing, _)| existing == id) {
			continue;
		}
		if auth_for(id).oauth.is_some() {
			providers.push((id.to_string(), name.to_string()));
		}
	}
	providers
}

/// Terminal interaction: prompts on stdout/stdin and prints auth events.
pub struct StdinAuthInteraction {
	cancel: tokio_util::sync::CancellationToken,
}

impl Default for StdinAuthInteraction {
	fn default() -> Self {
		Self {
			cancel: tokio_util::sync::CancellationToken::new(),
		}
	}
}

#[async_trait::async_trait]
impl AuthInteraction for StdinAuthInteraction {
	fn signal(&self) -> tokio_util::sync::CancellationToken {
		self.cancel.clone()
	}

	async fn prompt(&self, prompt: AuthPrompt) -> Result<String, String> {
		let mut stdin = BufReader::new(tokio::io::stdin());
		match prompt {
			AuthPrompt::Select {
				message,
				options,
				default,
				..
			} => {
				println!("\n{message}");
				for (index, option) in options.iter().enumerate() {
					println!("  {}. {}", index + 1, option.label);
				}
				print!("Enter number (1-{}): ", options.len());
				let _ = std::io::stdout().flush();
				let mut line = String::new();
				stdin.read_line(&mut line).await.map_err(|error| error.to_string())?;
				let selected = line
					.trim()
					.parse::<usize>()
					.ok()
					.and_then(|index| options.get(index.saturating_sub(1)));
				match selected {
					Some(option) => Ok(option.id.clone()),
					None => match default {
						Some(default) => Ok(default),
						None => Err(String::from("Invalid selection")),
					},
				}
			}
			AuthPrompt::ManualCode {
				message, placeholder, ..
			} => {
				print!("{message} ({placeholder}): ");
				let _ = std::io::stdout().flush();
				let mut line = String::new();
				stdin.read_line(&mut line).await.map_err(|error| error.to_string())?;
				Ok(line.trim_end().to_string())
			}
			AuthPrompt::Text {
				message, placeholder, ..
			}
			| AuthPrompt::Secret {
				message, placeholder, ..
			} => {
				match &placeholder {
					Some(placeholder) => print!("{message} ({placeholder}): "),
					None => print!("{message}: "),
				}
				let _ = std::io::stdout().flush();
				let mut line = String::new();
				stdin.read_line(&mut line).await.map_err(|error| error.to_string())?;
				Ok(line.trim_end().to_string())
			}
		}
	}

	fn notify(&self, event: AuthEvent) {
		match event {
			AuthEvent::Info { message, links } => {
				println!("{message}");
				for link in links {
					match link.label {
						Some(label) => println!("{label}: {}", link.url),
						None => println!("{}", link.url),
					}
				}
			}
			AuthEvent::AuthUrl { url, instructions } => {
				println!("\nOpen this URL in your browser:\n{url}");
				if let Some(instructions) = instructions {
					println!("{instructions}");
				}
			}
			AuthEvent::Progress { message } => println!("{message}"),
			AuthEvent::DeviceCode {
				user_code,
				verification_uri,
				..
			} => {
				println!("\nOpen this URL in your browser:\n{verification_uri}");
				println!("Enter code: {user_code}");
			}
		}
	}
}

/// Runs `list` or `login <provider>`.
pub async fn run(args: &[String]) -> Result<(), String> {
	let command = args.first().map(String::as_str);
	match command {
		None | Some("help") | Some("--help") | Some("-h") => {
			let providers = oauth_providers()
				.into_iter()
				.map(|(id, name)| format!("  {id:<20} {name}"))
				.collect::<Vec<_>>()
				.join("\n");
			println!(
				"Usage: rusty-ai-login <command> [provider]\n\nCommands:\n  login [provider]  Login to an OAuth provider\n  list              List available providers\n\nProviders:\n{providers}"
			);
			Ok(())
		}
		Some("list") => {
			for (id, name) in oauth_providers() {
				println!("{id:<20} {name}");
			}
			Ok(())
		}
		Some("login") => {
			let providers = oauth_providers();
			let provider_id = match args.get(1) {
				Some(provider_id) => provider_id.clone(),
				None => {
					for (index, (_, name)) in providers.iter().enumerate() {
						println!("  {}. {name}", index + 1);
					}
					let interaction = StdinAuthInteraction::default();
					interaction
						.prompt(AuthPrompt::Select {
							message: String::from("Select a provider:"),
							options: providers
								.iter()
								.map(|(id, name)| AuthSelectOption {
									id: id.clone(),
									label: name.clone(),
									description: None,
								})
								.collect(),
							default: None,
							signal: None,
						})
						.await?
				}
			};
			if !providers.iter().any(|(id, _)| id == &provider_id) {
				return Err(format!("Unknown provider: {provider_id}"));
			}
			let interaction = StdinAuthInteraction::default();
			let credential = oauth::login(&provider_id, &interaction)
				.await
				.map_err(|error| error.to_string())?;
			let store = FileCredentialStore::open_default().map_err(|error| error.to_string())?;
			store
				.modify(&provider_id, &mut |_| Ok(Some(credential.clone())))
				.map_err(|error| error.to_string())?;
			println!("\nCredentials saved.");
			Ok(())
		}
		Some(other) => Err(format!("Unknown command: {other}")),
	}
}
