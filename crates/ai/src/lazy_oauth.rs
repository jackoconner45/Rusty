//! Port of `packages/ai/src/lazy-oauth.ts`.
//!
//! OAuth flows are statically linked in Rust; dynamic-import chunk registration is a JavaScript bundler concern.

pub fn register_lazy_oauth_flows() {
	// Statically linked in this build.
}
