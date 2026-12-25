//! Port of `packages/ai/src/utils/hash.ts`.

/// Fast deterministic hash to shorten long strings.
pub fn short_hash(input: &str) -> String {
	let mut h1: u32 = 0xdead_beef;
	let mut h2: u32 = 0x41c6_ce57;
	for unit in input.encode_utf16() {
		let ch = u32::from(unit);
		h1 = (h1 ^ ch).wrapping_mul(2_654_435_761);
		h2 = (h2 ^ ch).wrapping_mul(1_597_334_677);
	}
	h1 = (h1 ^ (h1 >> 16)).wrapping_mul(2_246_822_507) ^ (h2 ^ (h2 >> 13)).wrapping_mul(3_266_489_909);
	h2 = (h2 ^ (h2 >> 16)).wrapping_mul(2_246_822_507) ^ (h1 ^ (h1 >> 13)).wrapping_mul(3_266_489_909);
	format!("{}{}", to_base36(u64::from(h2)), to_base36(u64::from(h1)))
}

fn to_base36(mut value: u64) -> String {
	if value == 0 {
		return String::from("0");
	}
	let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
	let mut out = Vec::new();
	while value > 0 {
		out.push(digits[(value % 36) as usize]);
		value /= 36;
	}
	out.reverse();
	String::from_utf8(out).expect("base36 digits are ASCII")
}
