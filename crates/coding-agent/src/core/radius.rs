//! Port of `packages/coding-agent/src/core/radius.ts`.
//!
//! Radius credit-pool state is held per session in `RadiusBillingState` rather than in a
//! module-level WeakMap; callers pass the session's state and current model.

use rusty_ai::providers::radius_config::{DEFAULT_RADIUS_GATEWAY, normalize_radius_gateway_url};
use rusty_ai::types::{Model, ProviderResponse};

pub const RADIUS_PROVIDER_ID: &str = "radius";
pub const ENV_RADIUS_GATEWAY: &str = "RUSTY_RADIUS_GATEWAY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreditPool {
	Plan,
	Payg,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LastPool {
	provider: String,
	model_id: String,
	pool: CreditPool,
}

/// Per-session last observed Radius credit pool.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RadiusBillingState {
	last_pool: Option<LastPool>,
}

impl RadiusBillingState {
	/// Only the latest observed HTTP 2xx response counts. Requests that bypass `onResponse`
	/// (such as WebSocket requests) neither replace the label nor break a warning sequence.
	pub fn handle_response(&mut self, model: &Model, response: &ProviderResponse) -> Option<&'static str> {
		let pool = if model.api == "pi-messages" {
			response.headers.get("x-radius-credit-pool").map(String::as_str)
		} else {
			None
		};
		// Other providers and BYOK routes don't report a Radius credit pool.
		let pool = match pool {
			Some("plan") => Some(CreditPool::Plan),
			Some("payg") => Some(CreditPool::Payg),
			_ => None,
		};
		let Some(pool) = pool else {
			self.last_pool = None;
			return None;
		};

		let previous = self.credit_pool(model);
		self.last_pool = Some(LastPool {
			provider: model.provider.clone(),
			model_id: model.id.clone(),
			pool,
		});
		if previous == Some(CreditPool::Plan) && pool == CreditPool::Payg {
			return Some(
				"Your Radius membership credits have been used up. This model is now using pay-as-you-go credits.",
			);
		}
		None
	}

	pub fn credit_pool(&self, model: &Model) -> Option<CreditPool> {
		if model.api != "pi-messages" {
			return None;
		}
		self.last_pool
			.as_ref()
			.filter(|last| last.provider == model.provider && last.model_id == model.id)
			.map(|last| last.pool)
	}
}

/// Radius gateway origin, honoring the `RUSTY_RADIUS_GATEWAY` override.
pub fn get_radius_gateway_url() -> String {
	let value = std::env::var(ENV_RADIUS_GATEWAY).ok();
	radius_gateway_url(value.as_deref())
}

fn radius_gateway_url(override_url: Option<&str>) -> String {
	normalize_radius_gateway_url(override_url.unwrap_or(DEFAULT_RADIUS_GATEWAY))
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::collections::BTreeMap;

	fn model(api: &str, provider: &str, id: &str) -> Model {
		Model {
			id: id.to_string(),
			name: id.to_string(),
			api: api.to_string(),
			provider: provider.to_string(),
			..Default::default()
		}
	}

	fn response(status: u16, pool: Option<&str>) -> ProviderResponse {
		let mut headers = BTreeMap::new();
		if let Some(pool) = pool {
			headers.insert("x-radius-credit-pool".to_string(), pool.to_string());
		}
		ProviderResponse { status, headers }
	}

	#[test]
	fn tracks_credit_pool_and_warns_when_plan_is_exhausted() {
		let mut state = RadiusBillingState::default();
		let model = model("pi-messages", "radius", "m1");
		assert_eq!(state.handle_response(&model, &response(200, Some("plan"))), None);
		assert_eq!(state.credit_pool(&model), Some(CreditPool::Plan));
		assert_eq!(
			state.handle_response(&model, &response(200, Some("payg"))),
			Some("Your Radius membership credits have been used up. This model is now using pay-as-you-go credits.")
		);
		assert_eq!(state.credit_pool(&model), Some(CreditPool::Payg));
		assert_eq!(state.handle_response(&model, &response(200, Some("payg"))), None);
	}

	#[test]
	fn clears_state_for_other_providers_and_only_matches_current_model() {
		let mut state = RadiusBillingState::default();
		let radius_model = model("pi-messages", "radius", "m1");
		state.handle_response(&radius_model, &response(200, Some("plan")));
		let other_model = model("pi-messages", "radius", "m2");
		assert_eq!(state.credit_pool(&other_model), None);
		let other_provider = model("anthropic-messages", "other", "m1");
		state.handle_response(&other_provider, &response(200, Some("plan")));
		assert_eq!(state.credit_pool(&radius_model), None);
	}

	#[test]
	fn gateway_normalizes_override_or_default() {
		assert_eq!(radius_gateway_url(None), "https://radius.pi.dev");
		assert_eq!(
			radius_gateway_url(Some("https://example.com/path/")),
			"https://example.com/path"
		);
		assert_eq!(radius_gateway_url(Some("example.com")), "https://example.com");
	}
}
