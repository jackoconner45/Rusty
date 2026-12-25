//! Port of `packages/coding-agent/src/core/billing.ts`.

use rusty_ai::types::{Model, ProviderResponse};

use crate::core::radius::{CreditPool, RadiusBillingState};

/// Return any billing warning at HTTP 2xx, without waiting for the stream to finish.
pub fn handle_billing_response(
	state: &mut RadiusBillingState,
	model: &Model,
	response: &ProviderResponse,
) -> Option<&'static str> {
	if !(200..300).contains(&response.status) {
		return None;
	}
	state.handle_response(model, response)
}

/// The selected model's billing label, not a breakdown of the session total.
pub fn get_billing_label(
	state: &RadiusBillingState,
	model: Option<&Model>,
	is_using_subscription: &dyn Fn(&str) -> bool,
) -> Option<&'static str> {
	let model = model?;
	match state.credit_pool(model) {
		Some(CreditPool::Plan) => return Some("(sub)"),
		Some(CreditPool::Payg) => return Some("(payg)"),
		None => {}
	}
	// Kimi Coding is subscription-backed despite using API-key authentication.
	if model.provider == "kimi-coding" {
		return Some("(sub)");
	}
	if is_using_subscription(&model.provider) {
		return Some("(sub)");
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::collections::BTreeMap;

	fn model(provider: &str) -> Model {
		Model {
			id: "m1".to_string(),
			name: "m1".to_string(),
			api: "pi-messages".to_string(),
			provider: provider.to_string(),
			..Default::default()
		}
	}

	#[test]
	fn label_uses_pool_then_subscription_rules() {
		let mut state = RadiusBillingState::default();
		let radius = model("radius");
		assert_eq!(get_billing_label(&state, Some(&radius), &|_| false), None);
		let mut headers = BTreeMap::new();
		headers.insert("x-radius-credit-pool".to_string(), "plan".to_string());
		handle_billing_response(&mut state, &radius, &ProviderResponse { status: 200, headers });
		assert_eq!(get_billing_label(&state, Some(&radius), &|_| false), Some("(sub)"));

		let kimi = model("kimi-coding");
		assert_eq!(get_billing_label(&state, Some(&kimi), &|_| false), Some("(sub)"));
		let other = model("other");
		assert_eq!(
			get_billing_label(&state, Some(&other), &|provider| provider == "other"),
			Some("(sub)")
		);
		assert_eq!(get_billing_label(&state, Some(&other), &|_| false), None);
		assert_eq!(get_billing_label(&state, None, &|_| false), None);

		let failed = ProviderResponse {
			status: 500,
			headers: BTreeMap::new(),
		};
		assert_eq!(handle_billing_response(&mut state, &radius, &failed), None);
	}
}
