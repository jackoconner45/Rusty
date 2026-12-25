//! Port of `packages/tui/src/oklab.ts`: Oklab and OKHSL <-> sRGB conversion.
//!
//! Oklab and OKHSL are Björn Ottosson's color spaces; this is a port of his reference
//! implementation (https://bottosson.github.io/posts/colorpicker/), MIT licensed.

use crate::terminal_colors::RgbColor;

pub type Vector = [f64; 3];
pub type Matrix = [Vector; 3];

fn multiply(m: &Matrix, v: Vector) -> Vector {
	let [x, y, z] = v;
	[
		m[0][0] * x + m[0][1] * y + m[0][2] * z,
		m[1][0] * x + m[1][1] * y + m[1][2] * z,
		m[2][0] * x + m[2][1] * y + m[2][2] * z,
	]
}

#[allow(clippy::excessive_precision)]
const LINEAR_SRGB_TO_LMS: Matrix = [
	[0.4122214694707629, 0.5363325372617349, 0.0514459932675022],
	[0.2119034958178251, 0.6806995506452344, 0.1073969535369405],
	[0.0883024591900564, 0.2817188391361215, 0.6299787016738222],
];
#[allow(clippy::excessive_precision)]
const LMS_TO_LAB: Matrix = [
	[0.210454268309314, 0.793617774702305, -0.0040720430116193],
	[1.9779985324311684, -2.42859224204858, 0.450593709617411],
	[0.0259040424655478, 0.7827717124575296, -0.8086757549230774],
];
#[allow(clippy::excessive_precision)]
const LAB_TO_LMS: Matrix = [
	[1.0, 0.3963377773761749, 0.2158037573099136],
	[1.0, -0.1055613458156586, -0.0638541728258133],
	[1.0, -0.0894841775298119, -1.2914855480194092],
];
#[allow(clippy::excessive_precision)]
const LMS_TO_LINEAR_SRGB: Matrix = [
	[4.0767416360759583, -3.3077115392580629, 0.2309699031821043],
	[-1.2684379732850315, 2.6097573492876882, -0.341319376002657],
	[-0.0041960761386756, -0.7034186179359362, 1.7076146940746117],
];

const SATURATION_FIT: [([f64; 2], [f64; 5]); 3] = [
	(
		[-1.8817031, -0.80936501],
		[1.19086277, 1.76576728, 0.59662641, 0.75515197, 0.56771245],
	),
	(
		[1.8144408, -1.19445267],
		[0.73956515, -0.45954404, 0.08285427, 0.12541073, -0.14503204],
	),
	(
		[0.13110758, 1.81333971],
		[1.35733652, -0.00915799, -1.1513021, -0.50559606, 0.00692167],
	),
];
const K1: f64 = 0.206;
const K2: f64 = 0.03;
const K3: f64 = (1.0 + K1) / (1.0 + K2);

/// Oklab lightness to OKHSL lightness.
pub fn oklab_to_okhsl_lightness(x: f64) -> f64 {
	0.5 * (K3 * x - K1 + ((K3 * x - K1).powi(2) + 4.0 * K2 * K3 * x).sqrt())
}

/// OKHSL lightness to Oklab lightness.
fn okhsl_to_oklab_lightness(x: f64) -> f64 {
	(x * x + K1 * x) / (K3 * (x + K2))
}

fn linear_to_srgb(value: f64) -> f64 {
	if value > 0.0031308 {
		1.055 * value.powf(1.0 / 2.4) - 0.055
	} else {
		12.92 * value
	}
}

fn srgb_to_linear(value: f64) -> f64 {
	if value <= 0.04045 {
		value / 12.92
	} else {
		((value + 0.055) / 1.055).powf(2.4)
	}
}

/// Oklab [L, a, b] to linear sRGB [r, g, b] (0-1, may leave the gamut).
pub fn oklab_to_linear_srgb(lab: Vector) -> Vector {
	let lms = multiply(&LAB_TO_LMS, lab);
	let cubed = [lms[0].powi(3), lms[1].powi(3), lms[2].powi(3)];
	multiply(&LMS_TO_LINEAR_SRGB, cubed)
}

fn linear_srgb_to_oklab(rgb: Vector) -> Vector {
	let lms = multiply(&LINEAR_SRGB_TO_LMS, rgb);
	let cbrt = [lms[0].cbrt(), lms[1].cbrt(), lms[2].cbrt()];
	multiply(&LMS_TO_LAB, cbrt)
}

/// sRGB channels (0-255) to Oklab [L, a, b].
pub fn rgb_to_oklab(color: RgbColor) -> Vector {
	linear_srgb_to_oklab([
		srgb_to_linear(color.r as f64 / 255.0),
		srgb_to_linear(color.g as f64 / 255.0),
		srgb_to_linear(color.b as f64 / 255.0),
	])
}

/// Linear sRGB [r, g, b] to sRGB channels (0-255, rounded), clipping out-of-gamut channels.
pub fn linear_srgb_to_rgb(linear: Vector) -> RgbColor {
	let channel = |value: f64| (linear_to_srgb(value).clamp(0.0, 1.0) * 255.0).round() as i32;
	RgbColor {
		r: channel(linear[0]),
		g: channel(linear[1]),
		b: channel(linear[2]),
	}
}

fn lms_slopes(a: f64, b: f64) -> Vector {
	let mut out = [0.0; 3];
	for (i, row) in LAB_TO_LMS.iter().enumerate() {
		out[i] = row[1] * a + row[2] * b;
	}
	out
}

fn max_saturation(a: f64, b: f64) -> f64 {
	let mut channel = 2usize;
	for (index, ([x, y], _)) in SATURATION_FIT.iter().enumerate() {
		if index == 2 || x * a + y * b > 1.0 {
			channel = index;
			break;
		}
	}
	let (_half, coeff) = SATURATION_FIT[channel];
	let k0 = coeff[0];
	let k1 = coeff[1];
	let k2 = coeff[2];
	let k3 = coeff[3];
	let k4 = coeff[4];
	let weights = LMS_TO_LINEAR_SRGB[channel];
	let saturation = k0 + k1 * a + k2 * b + k3 * a * a + k4 * a * b;

	let slopes = lms_slopes(a, b);
	let base: [f64; 3] = [
		1.0 + saturation * slopes[0],
		1.0 + saturation * slopes[1],
		1.0 + saturation * slopes[2],
	];
	let dot = |values: [f64; 3]| weights[0] * values[0] + weights[1] * values[1] + weights[2] * values[2];
	let f = dot([base[0].powi(3), base[1].powi(3), base[2].powi(3)]);
	let f1 = dot([
		3.0 * slopes[0] * base[0].powi(2),
		3.0 * slopes[1] * base[1].powi(2),
		3.0 * slopes[2] * base[2].powi(2),
	]);
	let f2 = dot([
		6.0 * slopes[0] * slopes[0] * base[0],
		6.0 * slopes[1] * slopes[1] * base[1],
		6.0 * slopes[2] * slopes[2] * base[2],
	]);
	saturation - (f * f1) / (f1 * f1 - 0.5 * f * f2)
}

fn cusp(a: f64, b: f64) -> (f64, f64) {
	let saturation = max_saturation(a, b);
	let linear = oklab_to_linear_srgb([1.0, saturation * a, saturation * b]);
	let max = linear[0].max(linear[1]).max(linear[2]);
	let lightness = (1.0 / max).cbrt();
	(lightness, lightness * saturation)
}

fn max_chroma(a: f64, b: f64, lightness: f64, cusp_pair: (f64, f64)) -> f64 {
	let (cusp_l, cusp_c) = cusp_pair;
	if lightness <= cusp_l {
		return (cusp_c * lightness) / cusp_l;
	}
	let t = (cusp_c * (lightness - 1.0)) / (cusp_l - 1.0);
	let slopes = lms_slopes(a, b);
	let lms = [
		lightness + t * slopes[0],
		lightness + t * slopes[1],
		lightness + t * slopes[2],
	];
	let cubes = [lms[0].powi(3), lms[1].powi(3), lms[2].powi(3)];
	let first = [
		3.0 * slopes[0] * lms[0].powi(2),
		3.0 * slopes[1] * lms[1].powi(2),
		3.0 * slopes[2] * lms[2].powi(2),
	];
	let second = [
		6.0 * slopes[0] * slopes[0] * lms[0],
		6.0 * slopes[1] * slopes[1] * lms[1],
		6.0 * slopes[2] * slopes[2] * lms[2],
	];
	let dot = |row: Vector, values: [f64; 3]| row[0] * values[0] + row[1] * values[1] + row[2] * values[2];
	let mut min_step = f64::MAX;
	for row in LMS_TO_LINEAR_SRGB.iter() {
		let f = dot(*row, cubes) - 1.0;
		let f1 = dot(*row, first);
		let f2 = dot(*row, second);
		let u = f1 / (f1 * f1 - 0.5 * f * f2);
		let step = if u >= 0.0 { -f * u } else { f64::MAX };
		if step < min_step {
			min_step = step;
		}
	}
	t + min_step
}

fn chroma_stops(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
	let peak = cusp(a, b);
	let c_max = max_chroma(a, b, l, peak);
	let k = c_max / ((l * (peak.1 / peak.0)).min((1.0 - l) * (peak.1 / (1.0 - peak.0))));
	let mid_s = 0.11516993
		+ 1.0
			/ (7.4477897
				+ 4.1590124 * b
				+ a * (-2.19557347
					+ 1.75198401 * b
					+ a * (-2.13704948 - 10.02301043 * b + a * (-4.24894561 + 5.38770819 * b + 4.69891013 * a))));
	let mid_t = 0.11239642
		+ 1.0
			/ (1.6132032 - 0.68124379 * b
				+ a * (0.40370612
					+ 0.90148123 * b
					+ a * (-0.27087943 + 0.6122399 * b + a * (0.00299215 - 0.45399568 * b - 0.14661872 * a))));
	let c_mid = 0.9
		* k * (1.0 / (1.0 / (l * mid_s).powi(4) + 1.0 / ((1.0 - l) * mid_t).powi(4)))
		.sqrt()
		.sqrt();
	let c0 = (1.0 / (1.0 / (l * 0.4).powi(2) + 1.0 / ((1.0 - l) * 0.8).powi(2))).sqrt();
	(c0, c_mid, c_max)
}

/// Convert OKHSL to sRGB channels (0-255, rounded), clipping out-of-gamut channels.
pub fn okhsl_to_rgb(hue: f64, saturation: f64, lightness: f64) -> RgbColor {
	let l = okhsl_to_oklab_lightness(lightness);
	let mut lab: Vector = [l, 0.0, 0.0];
	if l > 0.0 && l < 1.0 && saturation > 0.0 {
		let angle = (2.0 * std::f64::consts::PI * (((hue % 360.0) + 360.0) % 360.0)) / 360.0;
		let a = angle.cos();
		let b = angle.sin();
		let (c0, c_mid, c_max) = chroma_stops(l, a, b);
		let chroma = if saturation < 0.8 {
			let t = 1.25 * saturation;
			let k1 = 0.8 * c0;
			(t * k1) / (1.0 - (1.0 - k1 / c_mid) * t)
		} else {
			let t = 5.0 * (saturation - 0.8);
			let k1 = (0.2 * c_mid * c_mid * 1.25 * 1.25) / c0;
			c_mid + (t * k1) / (1.0 - (1.0 - k1 / (c_max - c_mid)) * t)
		};
		lab = [l, chroma * a, chroma * b];
	}
	linear_srgb_to_rgb(oklab_to_linear_srgb(lab))
}

/// Convert sRGB channels (0-255) to OKHSL.
pub fn rgb_to_okhsl(color: RgbColor) -> (f64, f64, f64) {
	let [l, lab_a, lab_b] = rgb_to_oklab(color);
	let chroma = lab_a.hypot(lab_b);
	let lightness = oklab_to_okhsl_lightness(l);
	if chroma < 1e-9 || lightness <= 0.0 || lightness >= 1.0 {
		return (0.0, 0.0, lightness);
	}
	let hue = ((lab_b.atan2(lab_a) * 180.0) / std::f64::consts::PI + 360.0) % 360.0;
	let (c0, c_mid, c_max) = chroma_stops(l, lab_a / chroma, lab_b / chroma);
	let saturation = if chroma < c_mid {
		let k1 = 0.8 * c0;
		0.8 * (chroma / (k1 + (1.0 - k1 / c_mid) * chroma))
	} else {
		let k1 = (0.2 * c_mid * c_mid * 1.25 * 1.25) / c0;
		let offset = chroma - c_mid;
		0.8 + 0.2 * (offset / (k1 + (1.0 - k1 / (c_max - c_mid)) * offset))
	};
	(hue, saturation.clamp(0.0, 1.0), lightness)
}
