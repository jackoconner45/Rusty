//! Punycode (RFC 3492), ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/format/puny.ts`.

const PUNYCODE_BASE: i64 = 36;
const PUNYCODE_TMIN: i64 = 1;
const PUNYCODE_TMAX: i64 = 26;
const PUNYCODE_SKEW: i64 = 38;
const PUNYCODE_DAMP: i64 = 700;
const PUNYCODE_INITIAL_BIAS: i64 = 72;
const PUNYCODE_INITIAL_N: i64 = 128;

pub(crate) fn is_ace_prefixed(value: &str) -> bool {
	value.to_lowercase().starts_with("xn--")
}

fn adapt(mut delta: i64, num_points: i64, first_time: bool) -> i64 {
	delta = if first_time { delta / PUNYCODE_DAMP } else { delta >> 1 };
	delta += delta / num_points;
	let mut k = 0;
	while delta > ((PUNYCODE_BASE - PUNYCODE_TMIN) * PUNYCODE_TMAX) >> 1 {
		delta /= PUNYCODE_BASE - PUNYCODE_TMIN;
		k += PUNYCODE_BASE;
	}
	k + ((PUNYCODE_BASE - PUNYCODE_TMIN + 1) * delta) / (delta + PUNYCODE_SKEW)
}

fn digit_to_char(digit: i64) -> char {
	if digit < 26 {
		char::from_u32((digit + 0x61) as u32).unwrap_or('?')
	} else {
		char::from_u32((digit - 26 + 0x30) as u32).unwrap_or('?')
	}
}

pub(crate) fn decode(value: &str) -> Option<String> {
	let bytes = value.as_bytes();
	let mut output: Vec<u32> = Vec::new();
	let mut n = PUNYCODE_INITIAL_N;
	let mut i: i64 = 0;
	let mut bias = PUNYCODE_INITIAL_BIAS;
	let delim = value.rfind('-').map(|index| index as i64).unwrap_or(-1);
	if delim > 0 {
		for byte in &bytes[..delim as usize] {
			if *byte >= 128 {
				return None;
			}
			output.push(*byte as u32);
		}
	}
	let mut in_index = if delim < 0 { 0 } else { (delim + 1) as usize };
	while in_index < value.len() {
		let old_i = i;
		let mut w: i64 = 1;
		let mut k = PUNYCODE_BASE;
		loop {
			let byte = *bytes.get(in_index)?;
			in_index += 1;
			let ch = byte as char;
			let digit = if ch.is_ascii_lowercase() {
				(ch as i64) - 0x61
			} else if ch.is_ascii_digit() {
				(ch as i64) - 0x30 + 26
			} else {
				return None;
			};
			i += digit.checked_mul(w)?;
			let t = if k <= bias {
				PUNYCODE_TMIN
			} else if k >= bias + PUNYCODE_TMAX {
				PUNYCODE_TMAX
			} else {
				k - bias
			};
			if digit < t {
				break;
			}
			w = w.checked_mul(PUNYCODE_BASE - t)?;
			k += PUNYCODE_BASE;
		}
		let out_len = output.len() as i64 + 1;
		bias = adapt(i - old_i, out_len, old_i == 0);
		n += i / out_len;
		i %= out_len;
		output.insert(i as usize, u32::try_from(n).ok()?);
		i += 1;
	}
	let chars: Option<Vec<char>> = output.iter().map(|code| char::from_u32(*code)).collect();
	chars.map(|chars| chars.into_iter().collect())
}

pub(crate) fn encode(input: &str) -> String {
	let code_points: Vec<u32> = input.chars().map(|c| c as u32).collect();
	let basic: String = input.chars().filter(|c| c.is_ascii()).collect();
	let basic_length = basic.chars().count() as i64;
	let mut result = String::new();
	if basic_length > 0 {
		result.push_str(&basic);
		result.push('-');
	}
	let mut n = PUNYCODE_INITIAL_N;
	let mut delta: i64 = 0;
	let mut bias = PUNYCODE_INITIAL_BIAS;
	let mut handled = basic_length;
	while handled < code_points.len() as i64 {
		let m = code_points
			.iter()
			.filter(|cp| (**cp as i64) >= n)
			.map(|cp| *cp as i64)
			.min()
			.unwrap_or(n);
		delta += (m - n) * (handled + 1);
		n = m;
		for cp in &code_points {
			let cp = *cp as i64;
			if cp < n {
				delta += 1;
			}
			if cp == n {
				let mut q = delta;
				let mut k = PUNYCODE_BASE;
				loop {
					let t = if k <= bias {
						PUNYCODE_TMIN
					} else if k >= bias + PUNYCODE_TMAX {
						PUNYCODE_TMAX
					} else {
						k - bias
					};
					if q < t {
						break;
					}
					let digit = t + ((q - t) % (PUNYCODE_BASE - t));
					result.push(digit_to_char(digit));
					q = (q - t) / (PUNYCODE_BASE - t);
					k += PUNYCODE_BASE;
				}
				result.push(digit_to_char(q));
				bias = adapt(delta, handled + 1, handled == basic_length);
				delta = 0;
				handled += 1;
			}
		}
		delta += 1;
		n += 1;
	}
	result
}
