//! Port of `packages/ai/src/auth/context.ts`.

use async_trait::async_trait;

use crate::types::ProviderEnv;

/// Environment access for auth resolution. Injectable for tests and browsers.
#[async_trait]
pub trait AuthContext: Send + Sync {
	async fn env(&self, name: &str) -> Option<String>;
	async fn file_exists(&self, path: &str) -> bool;
}

/// Default auth context: process env vars and filesystem existence with `~` expansion.
pub struct DefaultAuthContext;

#[async_trait]
impl AuthContext for DefaultAuthContext {
	async fn env(&self, name: &str) -> Option<String> {
		std::env::var(name).ok().filter(|value| !value.trim().is_empty())
	}

	async fn file_exists(&self, path: &str) -> bool {
		let resolved = match path.strip_prefix('~') {
			Some(rest) => match home_dir() {
				Some(home) => format!("{home}{rest}"),
				None => return false,
			},
			None => path.to_string(),
		};
		tokio::task::spawn_blocking(move || std::path::Path::new(&resolved).exists())
			.await
			.unwrap_or(false)
	}
}

fn home_dir() -> Option<String> {
	std::env::var("HOME").ok().filter(|home| !home.is_empty())
}

/// Auth context overlaying provider-scoped env values over another context.
pub struct OverlayAuthContext<'a> {
	base: &'a dyn AuthContext,
	env: &'a ProviderEnv,
}

impl<'a> OverlayAuthContext<'a> {
	pub fn new(base: &'a dyn AuthContext, env: &'a ProviderEnv) -> Self {
		Self { base, env }
	}
}

#[async_trait]
impl AuthContext for OverlayAuthContext<'_> {
	async fn env(&self, name: &str) -> Option<String> {
		if let Some(value) = self.env.get(name).filter(|value| !value.is_empty()) {
			return Some(value.clone());
		}
		self.base.env(name).await
	}

	async fn file_exists(&self, path: &str) -> bool {
		self.base.file_exists(path).await
	}
}
