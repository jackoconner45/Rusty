//! Port of `packages/ai/src/auth/oauth/pkce.ts`.

use base64::Engine;
use rand::RngCore;
use sha2::{Digest, Sha256};

fn base64url_encode(bytes: &[u8]) -> String {
	base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn generate_pkce() -> (String, String) {
	let mut verifier_bytes = [0u8; 32];
	rand::rng().fill_bytes(&mut verifier_bytes);
	let verifier = base64url_encode(&verifier_bytes);
	let challenge = base64url_encode(&Sha256::digest(verifier.as_bytes()));
	(verifier, challenge)
}

pub fn pkce_challenge(verifier: &str) -> String {
	base64url_encode(&Sha256::digest(verifier.as_bytes()))
}
