//! Port of `packages/coding-agent/src/modes/interactive/components/easter-egg-3d.ts`.
//!
//! Fullscreen 3D easter eggs: the pi logo (header logo click), Armin (/arminsayshi), and the Pi → Radius
//! morph (/radius). All are bitmaps built from one block per pixel. The current screen dissolves into
//! braille dust while the model plays in the center. Leaving plays the same timeline backwards, so the
//! screen reassembles.

#![allow(
	clippy::needless_range_loop,
	clippy::manual_clamp,
	clippy::explicit_counter_loop,
	clippy::too_many_arguments
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rusty_tui::colors::{TerminalColorMode, background_ansi, color_to_rgb, foreground_ansi, indexed_color, rgb_color};
use rusty_tui::tui::{
	Component, OverlayAnchor, OverlayHandle, OverlayOptions, SizeValue, TuiMouseEvent, TuiMouseEventResult,
	TuiMouseEventType,
};
use rusty_tui::utils::visible_width;
use unicode_segmentation::UnicodeSegmentation;

use super::armin::{ARMIN_HEIGHT, ARMIN_WIDTH, is_armin_pixel};
use super::easter_egg_radius::{RADIUS_RAINBOW, RadiusCaption, RadiusColors, radius_captions, radius_frame};
use super::keybinding_hints::{KeyTextFormatOptions, format_key_text};
use crate::modes::interactive::theme::theme::{TerminalTheme, get_terminal_colors, theme};
use crate::modes::interactive::tui_host::TuiHost;
use crate::modes::interactive::tui_renderer::InteractiveTui;

pub type Rgb = [f64; 3];

#[derive(Clone)]
struct ScreenCell {
	text: String,
	/// 1 or 2 for a grapheme, 0 for the second column of a wide grapheme.
	width: i64,
	fg: Rgb,
	/// None when the cell uses the terminal's default background.
	bg: Option<Rgb>,
	/// Seconds until the cell turns into braille dust.
	delay: f64,
	/// Number of braille dots the glyph turns into.
	ink: i64,
	seed: f64,
}

#[derive(Clone)]
struct Star {
	/// Braille character with the single dot the star occupies.
	glyph: String,
	/// Color the star leans toward; it only ever shows a small step from the background toward it.
	tint: Rgb,
	/// Largest step from the background toward the tint, from 0 to 1.
	strength: f64,
	phase: f64,
	/// Flicker speed in radians per second.
	speed: f64,
}

struct Block3d {
	min: [f64; 3],
	max: [f64; 3],
	color: Rgb,
}

/// A block extruded from an outline in the x-y plane: front and back faces at `z` ± DEPTH / 2, one wall per edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Prism {
	pub outline: Vec<[f64; 2]>,
	pub z: f64,
	pub color: Rgb,
}

#[derive(Clone, Copy)]
struct Pose {
	center_x: f64,
	center_y: f64,
	/// Braille dots per model pixel at depth 0.
	scale: f64,
	yaw: f64,
	pitch: f64,
	roll: f64,
}

const DEPTH: f64 = 0.7;
const FLY_START: f64 = 0.1;
const FLY_DURATION: f64 = 1.3;
/// Braille dots per pixel when a model without an origin appears, growing from a speck at the center.
const START_SCALE: f64 = 0.1;

/// Grid position of a block: column and row in the bitmap, and layer (-1, 0, 1) in depth.
type Cell3 = [i64; 3];

/// How the blocks move. A puzzle model spins while blocks slide around and back home, until dismissed.
/// The Radius morph plays once, with a still camera, and holds the Radius logo.
enum Motion {
	Puzzle(PuzzleMotion),
	Radius(RadiusMotion),
}

struct RadiusMotion {
	colors: RadiusColors,
	/// Runs `/login radius`, once the easter egg has closed. None when Radius is signed in: no offer shows.
	on_login: Option<Box<dyn FnMut()>>,
}

struct PuzzleBlock {
	home: Cell3,
	color: Rgb,
}

struct PuzzleMotion {
	blocks: Vec<PuzzleBlock>,
	/// Number of blocks the puzzle moves per step, given a random number from 0 to 1.
	puzzle_moves: Box<dyn Fn(f64, usize) -> usize>,
}

struct Model {
	columns: usize,
	rows: usize,
	/// Camera distance from the model's center, in pixels.
	camera_distance: f64,
	/// Farthest distance of any block corner from the center, with blocks on the outer depth layers.
	radius: f64,
	/// Largest share of the screen width the model covers.
	width_share: f64,
	/// Largest share of the rows between the text rows that the model's farthest reach covers.
	height_share: f64,
	/// Top-left cell of the model's half-block rendering on screen. None to grow out of the center.
	origin: Option<(f64, f64)>,
	/// Rows kept free of the model at the top and bottom of the screen, for text.
	text_rows: (f64, f64),
	motion: Motion,
}

/// A line of text over the animation, in parts of one color each.
struct Label {
	row: i64,
	start: i64,
	text: Vec<char>,
	/// Color per character of `text`.
	colors: Vec<Rgb>,
}

fn centered_label(row: i64, width: i64, parts: &[(String, Rgb)]) -> Label {
	let text: Vec<char> = parts.iter().flat_map(|(text, _)| text.chars()).collect();
	let start = (width - text.len() as i64) / 2;
	let colors: Vec<Rgb> = parts
		.iter()
		.flat_map(|(text, color)| text.chars().map(move |_| *color))
		.collect();
	Label {
		row,
		start,
		text,
		colors,
	}
}

/// `text` on one row, or on two rows broken at the space nearest its middle. None when that does not fit.
fn wrap_caption(text: &str, width: usize) -> Option<Vec<String>> {
	if text.chars().count() <= width {
		return Some(vec![text.to_string()]);
	}
	let chars: Vec<char> = text.chars().collect();
	let len = chars.len();
	let mut split: Option<usize> = None;
	for index in 0..len {
		if chars[index] != ' ' {
			continue;
		}
		let distance = (index as f64 - len as f64 / 2.0).abs();
		if split.is_none() || distance < (split.unwrap() as f64 - len as f64 / 2.0).abs() {
			split = Some(index);
		}
	}
	let split = split?;
	let first: String = chars[..split].iter().collect();
	let second: String = chars[split + 1..].iter().collect();
	if first.chars().count() <= width && second.chars().count() <= width {
		Some(vec![first, second])
	} else {
		None
	}
}

struct Scene {
	pose: Pose,
	boxes: Vec<Block3d>,
	prisms: Vec<Prism>,
}

#[derive(Clone)]
enum ExitLanding {
	Spin {
		yaw: f64,
		target_yaw: f64,
		offsets: Vec<[f64; 3]>,
	},
	Rewind,
}

struct ExitState {
	start: Instant,
	time: f64,
	landing: ExitLanding,
}

fn create_model(
	columns: usize,
	rows: usize,
	pixel: impl Fn(usize, usize) -> Option<Rgb>,
	camera_distance: f64,
	width_share: f64,
	origin: Option<(f64, f64)>,
	puzzle_moves: Box<dyn Fn(f64, usize) -> usize>,
) -> Model {
	let mut blocks = Vec::new();
	for row in 0..rows {
		for column in 0..columns {
			if let Some(color) = pixel(column, row) {
				blocks.push(PuzzleBlock {
					home: [column as i64, row as i64, 0],
					color,
				});
			}
		}
	}
	let radius = ((columns as f64 / 2.0).powi(2) + (rows as f64 / 2.0).powi(2) + (1.0 + DEPTH / 2.0).powi(2)).sqrt();
	Model {
		columns,
		rows,
		camera_distance,
		radius,
		width_share,
		height_share: 0.96,
		origin,
		// The hint to leave.
		text_rows: (0.0, 1.0),
		motion: Motion::Puzzle(PuzzleMotion { blocks, puzzle_moves }),
	}
}

const CORAL: Rgb = [228.0, 138.0, 122.0];
const BLUE: Rgb = [79.0, 142.0, 179.0];
const YELLOW: Rgb = [234.0, 182.0, 93.0];
// The swoop's turquoise, matched to the pi logo's terminal colors.
const TEAL: Rgb = [120.0, 190.0, 196.0];
const PI_LOGO_PIXELS: [&str; 4] = ["ccc.", "b.c.", "bb.y", "b..y"];

fn pi_logo_color(letter: char) -> Option<Rgb> {
	match letter {
		'c' => Some(CORAL),
		'b' => Some(BLUE),
		'y' => Some(YELLOW),
		_ => None,
	}
}

fn pi_logo_model(origin: (f64, f64)) -> Model {
	create_model(
		4,
		4,
		|column, row| PI_LOGO_PIXELS[row].chars().nth(column).and_then(pi_logo_color),
		10.0,
		0.35,
		Some(origin),
		Box::new(|random, _| if random < 0.4 { 2 } else { 1 }),
	)
}

/// The pi logo turning into the Radius logo.
fn radius_model(on_login: Option<Box<dyn FnMut()>>) -> Model {
	Model {
		columns: 4,
		rows: 4,
		camera_distance: 10.0,
		// Blocks arc toward the camera as they move, up to about 1.3 pixels.
		radius: (2.0f64.powi(2) + 2.0f64.powi(2) + (1.3 + DEPTH / 2.0).powi(2)).sqrt(),
		width_share: 0.4,
		// The reach counts the blocks' arcs toward the camera, which only last while they move; the finished logo is
		// flat and smaller, so it may take more of the rows.
		height_share: 1.35,
		origin: None,
		// Some air above; the title, a feature on up to two rows, the sign-up offer, and the hint below.
		text_rows: (3.0, 10.0),
		motion: Motion::Radius(RadiusMotion {
			colors: RadiusColors {
				coral: CORAL,
				blue: BLUE,
				yellow: YELLOW,
				teal: TEAL,
			},
			on_login,
		}),
	}
}

fn armin_model(color: Rgb) -> Model {
	create_model(
		ARMIN_WIDTH,
		ARMIN_HEIGHT,
		|column, row| if is_armin_pixel(column, row) { Some(color) } else { None },
		// Far enough that the perspective stays mild for a figure about 36 blocks tall.
		80.0,
		0.45,
		None,
		Box::new(|random, block_count| (block_count as f64 * (0.03 + random * 0.04)).round() as usize),
	)
}

// The sliding puzzle: after the model spun for a while, blocks slide into free neighboring cells, a few at a time.
// Each cycle shuffles, flies every block back home, and holds the model briefly.
const PUZZLE_START: f64 = FLY_START + FLY_DURATION + 3.0;
const PUZZLE_STEP: f64 = 0.3;
const PUZZLE_STEPS: usize = 12;
const PUZZLE_RETURN: f64 = 1.0;
const PUZZLE_HOLD: f64 = 0.6;
const PUZZLE_CYCLE: f64 = PUZZLE_STEP * PUZZLE_STEPS as f64 + PUZZLE_RETURN + PUZZLE_HOLD;

const PUZZLE_MOVES: [Cell3; 10] = [
	[1, 0, 0],
	[-1, 0, 0],
	[0, 1, 0],
	[0, -1, 0],
	[1, 0, 0],
	[-1, 0, 0],
	[0, 1, 0],
	[0, -1, 0],
	[0, 0, 1],
	[0, 0, -1],
];

fn hash(value: f64) -> f64 {
	let mut x = (value.trunc() as i64 as u32 ^ 0x9e3779b9u32).wrapping_mul(0x85ebca6bu32);
	x ^= x >> 13;
	x = x.wrapping_mul(0xc2b2ae35u32);
	x ^= x >> 16;
	(x as f64) / 4294967296.0
}

/// Block positions after each step of one shuffle cycle, starting at home. Deterministic per cycle.
fn shuffle_steps(model: &Model, motion: &PuzzleMotion, cycle: usize) -> Vec<Vec<Cell3>> {
	let columns = model.columns as i64;
	let rows = model.rows as i64;
	let mut positions: Vec<Cell3> = motion.blocks.iter().map(|block| block.home).collect();
	let mut steps = vec![positions.clone()];
	let mut last_moved: Vec<usize> = Vec::new();
	let mut random = cycle as i64 * 7_919 + 1;
	let mut next = || {
		let value = hash(random as f64);
		random += 1;
		value
	};
	let key = |cell: &Cell3| ((cell[2] + 1) * rows + cell[1]) * columns + cell[0];
	for _ in 0..PUZZLE_STEPS {
		let mut occupied: Vec<i64> = positions.iter().map(key).collect();
		let mut next_positions = positions.clone();
		let mut moved: Vec<usize> = Vec::new();
		let move_count = (motion.puzzle_moves)(next(), positions.len());
		for _ in 0..move_count {
			let mut candidates: Vec<(usize, Cell3)> = Vec::new();
			for block in 0..positions.len() {
				if moved.contains(&block) {
					continue;
				}
				let [x, y, z] = positions[block];
				for [dx, dy, dz] in PUZZLE_MOVES {
					let target: Cell3 = [x + dx, y + dy, z + dz];
					if target[0] < 0 || target[0] >= columns || target[1] < 0 || target[1] >= rows {
						continue;
					}
					if target[2] < -1 || target[2] > 1 || occupied.contains(&key(&target)) {
						continue;
					}
					candidates.push((block, target));
				}
			}
			// Prefer blocks that did not just move, so the puzzle does not look like one block jittering.
			let fresh: Vec<(usize, Cell3)> = candidates
				.iter()
				.copied()
				.filter(|(block, _)| !last_moved.contains(block))
				.collect();
			let pool = if fresh.is_empty() { candidates } else { fresh };
			if pool.is_empty() {
				break;
			}
			let choice = pool[(next() * pool.len() as f64).floor().min(pool.len() as f64 - 1.0) as usize];
			occupied.push(key(&choice.1));
			next_positions[choice.0] = choice.1;
			moved.push(choice.0);
		}
		last_moved = moved;
		positions = next_positions;
		steps.push(positions.clone());
	}
	steps
}

const FRAME_MS: f64 = 1000.0 / 30.0;
const DUST_DURATION: f64 = 0.35;
const WAVE_SPREAD: f64 = 0.55;
const WAVE_JITTER: f64 = 0.12;
const DISSOLVE_END: f64 = FLY_START + WAVE_SPREAD + WAVE_JITTER + DUST_DURATION;
const BACKGROUND_FADE: f64 = 0.5;
const EXIT_DURATION: f64 = 1.1;
// The Radius morph rewinds on exit, which takes longer to read.
const RADIUS_EXIT_DURATION: f64 = 2.4;
// A faint starfield fades in behind the logo once the screen has dissolved.
const STARS_START: f64 = 2.5;
const STARS_FADE: f64 = 2.0;
const STAR_DENSITY: f64 = 0.018;
// Star tints: neutral, pale blue, pale gold, and pale rose, each mixed half with the terminal's foreground.
const STAR_TINTS: [Rgb; 4] = [
	[255.0, 255.0, 255.0],
	[170.0, 195.0, 255.0],
	[255.0, 225.0, 170.0],
	[255.0, 190.0, 205.0],
];
const LOGO_COLOR_STEP: f64 = 5.0;
// On light backgrounds most of each braille cell shows the bright background, which washes the logo out. There,
// the logo gets a halo: its colors and coverage blurred into the cell backgrounds, strongest under the logo and
// fading out over HALO_RADIUS_X columns and HALO_RADIUS_Y rows (cells are about twice as tall as wide).
const LIGHT_HALO_STRENGTH: f64 = 0.3;
const HALO_RADIUS_X: i64 = 6;
const HALO_RADIUS_Y: i64 = 3;
const HALO_LEVELS: f64 = 32.0;
const STAR_ALPHA_LEVELS: f64 = 8.0;
const STAR_FLICKER_LEVELS: f64 = 3.0;
const HINT_FADE: f64 = 0.5;
const CAPTION_SCRAMBLE: f64 = 8.0;
const CAPTION_GLYPHS_PER_SECOND: f64 = 24.0;
const CAPTION_WIDTH: usize = 72;
// "Radius" in the title shimmers in the logo's colors, as in the /login menu.
const SHIMMER_CHARS_PER_COLOR: f64 = 1.5;
const SHIMMER_COLORS_PER_SECOND: f64 = 1.6;
// "free usage" runs through the rainbow: hue degrees per character, and per second.
const RAINBOW_HUE_PER_CHAR: f64 = 36.0;
const RAINBOW_HUE_PER_SECOND: f64 = 240.0;

// Braille dot bits, indexed by row * 2 + column within the 2x4 cell.
const DOT_BITS: [u8; 8] = [0x01, 0x08, 0x02, 0x10, 0x04, 0x20, 0x40, 0x80];

fn braille(bits: u8) -> char {
	char::from_u32(0x2800 + bits as u32).unwrap_or(' ')
}

fn braille_table() -> [char; 256] {
	std::array::from_fn(|bits| braille(bits as u8))
}

fn normalize(v: Rgb) -> Rgb {
	let length = (v[0].powi(2) + v[1].powi(2) + v[2].powi(2)).sqrt();
	[v[0] / length, v[1] / length, v[2] / length]
}

static LIGHT: std::sync::LazyLock<Rgb> = std::sync::LazyLock::new(|| normalize([-0.45, -0.6, 0.75]));
static HALF_VECTOR: std::sync::LazyLock<Rgb> =
	std::sync::LazyLock::new(|| normalize([LIGHT[0], LIGHT[1], LIGHT[2] + 1.0]));

fn clamp01(value: f64) -> f64 {
	if value < 0.0 {
		0.0
	} else if value > 1.0 {
		1.0
	} else {
		value
	}
}

/// Quintic smoothstep.
fn smooth(value: f64) -> f64 {
	let t = clamp01(value);
	t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn ease_out(value: f64) -> f64 {
	let t = 1.0 - clamp01(value);
	1.0 - t * t * t
}

fn mix(a: Rgb, b: Rgb, amount: f64) -> Rgb {
	[
		a[0] + (b[0] - a[0]) * amount,
		a[1] + (b[1] - a[1]) * amount,
		a[2] + (b[2] - a[2]) * amount,
	]
}

/// Whether a background is light, by relative luminance.
fn is_light([r, g, b]: Rgb) -> bool {
	0.2126 * r + 0.7152 * g + 0.0722 * b > 128.0
}

fn to_rgb(color: rusty_tui::colors::Color) -> Rgb {
	let rgb = color_to_rgb(color);
	[rgb.r as f64, rgb.g as f64, rgb.b as f64]
}

/// Braille dots a glyph turns into, a rough measure of how much ink it has.
fn glyph_ink(text: &str, seed: f64) -> i64 {
	if text.trim().is_empty() {
		return 0;
	}
	let chars: Vec<char> = text.chars().collect();
	if chars.len() == 1 && matches!(chars[0], '.' | ',' | ':' | ';' | '\'' | '`' | '-' | '_' | '·') {
		return 2;
	}
	if chars.len() == 1 && ('\u{2500}'..='\u{257f}').contains(&chars[0]) {
		return 3;
	}
	4 + (seed * 3.0).floor() as i64
}

fn theme_rgb(token: &str, fallback: Rgb) -> Rgb {
	theme().color(token).map(to_rgb).unwrap_or(fallback)
}

fn apply_sgr(params: &str, fg: &mut Option<Rgb>, bg: &mut Option<Rgb>, dim: &mut bool, inverse: &mut bool) {
	let codes: Vec<&str> = if params.is_empty() {
		vec!["0"]
	} else {
		params.split(';').collect()
	};
	let mut i = 0usize;
	while i < codes.len() {
		let code_parts: Vec<Option<i32>> = codes[i].split(':').map(parse_leading_int).collect();
		let code = code_parts.first().copied().flatten().unwrap_or(0);
		if code == 38 || code == 48 {
			let mut args: Vec<i32> = Vec::new();
			if code_parts.len() > 1 {
				args = code_parts[1..].iter().filter_map(|part| *part).collect();
			} else {
				let kind = codes.get(i + 1).and_then(|value| parse_leading_int(value)).unwrap_or(0);
				let count = if kind == 5 {
					2
				} else if kind == 2 {
					4
				} else {
					1
				};
				for offset in 1..=count {
					if let Some(value) = codes.get(i + offset).and_then(|value| parse_leading_int(value)) {
						args.push(value);
					}
				}
				i += count as usize;
			}
			let mut color: Option<Rgb> = None;
			if args.first() == Some(&5)
				&& let Some(index) = args.get(1)
			{
				color = Some(to_rgb(indexed_color((*index).rem_euclid(256) as u8)));
			} else if args.first() == Some(&2) && args.len() >= 4 {
				color = Some([args[1] as f64, args[2] as f64, args[3] as f64]);
			}
			if let Some(color) = color {
				if code == 38 {
					*fg = Some(color);
				} else {
					*bg = Some(color);
				}
			}
		} else if code == 0 {
			*fg = None;
			*bg = None;
			*dim = false;
			*inverse = false;
		} else if code == 2 {
			*dim = true;
		} else if code == 22 {
			*dim = false;
		} else if code == 7 {
			*inverse = true;
		} else if code == 27 {
			*inverse = false;
		} else if (30..=37).contains(&code) {
			*fg = Some(to_rgb(indexed_color((code - 30) as u8)));
		} else if (90..=97).contains(&code) {
			*fg = Some(to_rgb(indexed_color((code - 90 + 8) as u8)));
		} else if code == 39 {
			*fg = None;
		} else if (40..=47).contains(&code) {
			*bg = Some(to_rgb(indexed_color((code - 40) as u8)));
		} else if (100..=107).contains(&code) {
			*bg = Some(to_rgb(indexed_color((code - 100 + 8) as u8)));
		} else if code == 49 {
			*bg = None;
		}
		i += 1;
	}
}

#[allow(clippy::too_many_arguments)]
fn push_text(
	text: &str,
	fg: Option<Rgb>,
	bg: Option<Rgb>,
	dim: bool,
	inverse: bool,
	cells: &mut Vec<ScreenCell>,
	width: usize,
	foreground: Rgb,
	background: Rgb,
) {
	for grapheme in text.graphemes(true) {
		let glyph_width = visible_width(grapheme) as i64;
		if glyph_width == 0 || cells.len() as i64 + glyph_width > width as i64 {
			continue;
		}
		let mut cell_fg = fg.unwrap_or(foreground);
		let mut cell_bg = bg;
		if inverse {
			cell_fg = bg.unwrap_or(background);
			cell_bg = Some(fg.unwrap_or(foreground));
		}
		if dim {
			cell_fg = mix(cell_fg, cell_bg.unwrap_or(background), 0.4);
		}
		let cell = ScreenCell {
			text: grapheme.to_string(),
			width: glyph_width,
			fg: cell_fg,
			bg: cell_bg,
			delay: 0.0,
			ink: 0,
			seed: 0.0,
		};
		cells.push(cell.clone());
		if glyph_width == 2 {
			cells.push(ScreenCell {
				text: String::new(),
				width: 0,
				..cell
			});
		}
	}
}

/// Parse rendered lines into cells with resolved colors. Other escape sequences (OSC, APC, cursor) are skipped.
fn parse_screen(lines: &[String], width: usize, foreground: Rgb, background: Rgb) -> Vec<Vec<ScreenCell>> {
	lines
		.iter()
		.map(|line| {
			let mut cells: Vec<ScreenCell> = Vec::new();
			let mut fg: Option<Rgb> = None;
			let mut bg: Option<Rgb> = None;
			let mut dim = false;
			let mut inverse = false;
			let bytes = line.as_bytes();
			let mut i = 0usize;
			while i < line.len() {
				let rel = line[i..].find('\x1b');
				let Some(sequence_start) = rel.map(|offset| i + offset) else {
					push_text(
						&line[i..],
						fg,
						bg,
						dim,
						inverse,
						&mut cells,
						width,
						foreground,
						background,
					);
					break;
				};
				if sequence_start > i {
					push_text(
						&line[i..sequence_start],
						fg,
						bg,
						dim,
						inverse,
						&mut cells,
						width,
						foreground,
						background,
					);
				}
				let kind = bytes.get(sequence_start + 1).copied();
				if kind == Some(b'[') {
					let mut end = sequence_start + 2;
					while end < bytes.len() && !(0x40..=0x7e).contains(&bytes[end]) {
						end += 1;
					}
					if bytes.get(end) == Some(&b'm') {
						let params = &line[sequence_start + 2..end];
						apply_sgr(params, &mut fg, &mut bg, &mut dim, &mut inverse);
					}
					i = end + 1;
				} else if matches!(kind, Some(b']') | Some(b'_') | Some(b'P') | Some(b'^')) {
					// String sequences end at BEL or ST (ESC \).
					let bell = line[sequence_start + 2..]
						.find('\x07')
						.map(|offset| sequence_start + 2 + offset);
					let st = line[sequence_start + 2..]
						.find("\x1b\\")
						.map(|offset| sequence_start + 2 + offset);
					if bell.is_none() && st.is_none() {
						break;
					}
					i = match (bell, st) {
						(Some(bell), Some(st)) if bell < st => bell + 1,
						(Some(bell), None) => bell + 1,
						(_, Some(st)) => st + 2,
						(None, None) => break,
					};
				} else {
					i = sequence_start + 2;
				}
			}
			cells
		})
		.collect()
}

fn parse_leading_int(text: &str) -> Option<i32> {
	let trimmed = text.trim_start();
	let mut end = 0usize;
	let bytes = trimmed.as_bytes();
	if end < bytes.len() && (bytes[end] == b'-' || bytes[end] == b'+') {
		end += 1;
	}
	let start = end;
	while end < bytes.len() && bytes[end].is_ascii_digit() {
		end += 1;
	}
	if end == start {
		return None;
	}
	trimmed[..end].parse::<i32>().ok()
}

/// Row-major 3x3 rotation matrix for yaw (y), then pitch (x), then roll (z).
fn rotation(yaw: f64, pitch: f64, roll: f64) -> [f64; 9] {
	let (sy, cy) = (yaw.sin(), yaw.cos());
	let (sx, cx) = (pitch.sin(), pitch.cos());
	let (sz, cz) = (roll.sin(), roll.cos());
	// Rz * Rx * Ry
	let ry = [cy, 0.0, sy, 0.0, 1.0, 0.0, -sy, 0.0, cy];
	let rx = [1.0, 0.0, 0.0, 0.0, cx, -sx, 0.0, sx, cx];
	let rz = [cz, -sz, 0.0, sz, cz, 0.0, 0.0, 0.0, 1.0];
	multiply(&rz, &multiply(&rx, &ry))
}

fn multiply(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
	let mut result = [0.0f64; 9];
	for row in 0..3 {
		for column in 0..3 {
			result[row * 3 + column] =
				a[row * 3] * b[column] + a[row * 3 + 1] * b[3 + column] + a[row * 3 + 2] * b[6 + column];
		}
	}
	result
}

// The spin is locked to the puzzle: one turn per cycle, facing the camera in the middle of each hold.
const SPIN_RAMP: f64 = 1.4;
const SPIN_SPEED: f64 = (PI * 2.0) / PUZZLE_CYCLE;
// How much the spin slows down while facing the camera (and speeds up while facing away), from 0 to 1.
const SPIN_LINGER: f64 = 0.6;
const FIRST_FRONT_VIEW: f64 = PUZZLE_START + PUZZLE_STEP * PUZZLE_STEPS as f64 + PUZZLE_RETURN + PUZZLE_HOLD / 2.0;

/// Uniform spin that accelerates from rest over SPIN_RAMP, then turns at SPIN_SPEED.
fn base_spin_phase(time: f64) -> f64 {
	let elapsed = time - FLY_START;
	if elapsed <= 0.0 {
		return 0.0;
	}
	let u = elapsed / SPIN_RAMP;
	// Integral of the quintic smoothstep ramp.
	if u < 1.0 {
		return SPIN_SPEED * SPIN_RAMP * (u.powi(6) - 3.0 * u.powi(5) + 2.5 * u.powi(4));
	}
	SPIN_SPEED * (SPIN_RAMP * 0.5 + elapsed - SPIN_RAMP)
}

/// Spin phase: whole turns exactly when the reassembled logo faces the camera.
fn spin_phase(time: f64) -> f64 {
	let alignment = PI * 2.0 - (base_spin_phase(FIRST_FRONT_VIEW) % (PI * 2.0));
	base_spin_phase(time) + alignment * smooth((time - FLY_START) / FLY_DURATION)
}

/// Yaw of the logo. It matches the phase at whole turns but lingers there, so the logo reads from the front.
fn spin_angle(time: f64) -> f64 {
	let phase = spin_phase(time);
	phase - SPIN_LINGER * phase.sin()
}

/// A flat face's color, lit from its camera-space normal.
fn shade_face(color: Rgb, nx: f64, ny: f64, nz: f64, light_background: bool) -> Rgb {
	let diffuse = (nx * LIGHT[0] + ny * LIGHT[1] + nz * LIGHT[2]).max(0.0);
	let rim = (nx * 0.8 - nz * 0.3).max(0.0);
	// On light backgrounds, highlights toward white would vanish, so faces only get darker than the brand colors there.
	let specular = if light_background {
		0.0
	} else {
		(nx * HALF_VECTOR[0] + ny * HALF_VECTOR[1] + nz * HALF_VECTOR[2])
			.max(0.0)
			.powf(24.0)
			* 0.6 * 255.0
	};
	let light = if light_background {
		(0.55 + diffuse * 0.45 + rim * 0.1).min(1.0)
	} else {
		0.45 + diffuse * 0.78 + rim * 0.25
	};
	[
		(color[0] * light + specular).min(255.0),
		(color[1] * light + specular).min(255.0),
		(color[2] * light + specular).min(255.0),
	]
}

struct Face {
	axis: usize,
	/// Plane coordinate on `axis` in object space.
	plane: f64,
	u_min: f64,
	u_max: f64,
	v_min: f64,
	v_max: f64,
	/// Projected bounds in braille dots, inclusive.
	min_x: i64,
	min_y: i64,
	max_x: i64,
	max_y: i64,
	red: f64,
	green: f64,
	blue: f64,
}

/// A face of a prism: a flat polygon, rasterized by scanlines over its projection.
struct PolygonFace {
	/// Projected corners in braille dots.
	points: Vec<[f64; 2]>,
	min_x: i64,
	min_y: i64,
	max_x: i64,
	max_y: i64,
	/// The face's plane in camera space, n . p = d, for the depth of each dot.
	nx: f64,
	ny: f64,
	nz: f64,
	d: f64,
	red: f64,
	green: f64,
	blue: f64,
}

#[derive(Clone, Copy)]
struct DirtyRect {
	min_x: i64,
	min_y: i64,
	max_x: i64,
	max_y: i64,
}

/// Renders the model's blocks into braille cells. Only faces that point at the camera and are not covered by a
/// touching block are drawn.
struct BlockRaster {
	/// Braille dot bits per cell.
	bits: Vec<u8>,
	/// Lit dots per cell.
	counts: Vec<u8>,
	/// Summed RGB of the lit dots per cell.
	rgb: Vec<f32>,
	/// Halo tint strength per cell, from 0 to 1. Only set when a halo was requested.
	halo_amount: Vec<f32>,
	/// Halo color per cell.
	halo_rgb: Vec<f32>,
	width: usize,
	height: usize,
	/// Ray parameter of the nearest hit per dot; smaller is nearer.
	depth: Vec<f32>,
	/// Face index + 1 of the nearest hit per dot, 0 for none.
	face_ids: Vec<u16>,
	/// Cells written by the previous frame, cleared before the next one.
	dirty: Option<DirtyRect>,
	/// Cells with a halo from the previous frame, cleared before the next one.
	halo_dirty: Option<DirtyRect>,
	camera_distance: f64,
}

impl BlockRaster {
	fn new(camera_distance: f64) -> Self {
		Self {
			bits: Vec::new(),
			counts: Vec::new(),
			rgb: Vec::new(),
			halo_amount: Vec::new(),
			halo_rgb: Vec::new(),
			width: 0,
			height: 0,
			depth: Vec::new(),
			face_ids: Vec::new(),
			dirty: None,
			halo_dirty: None,
			camera_distance,
		}
	}

	fn render(
		&mut self,
		width: usize,
		height: usize,
		pose: Pose,
		boxes: &[Block3d],
		prisms: &[Prism],
		background: Rgb,
		halo_strength: f64,
	) {
		let dot_width = width * 2;
		let dot_height = height * 4;
		if width != self.width || height != self.height {
			self.width = width;
			self.height = height;
			self.bits = vec![0; width * height];
			self.counts = vec![0; width * height];
			self.rgb = vec![0.0; width * height * 3];
			self.halo_amount = vec![0.0; width * height];
			self.halo_rgb = vec![0.0; width * height * 3];
			self.halo_dirty = None;
			self.depth = vec![f32::INFINITY; dot_width * dot_height];
			self.face_ids = vec![0; dot_width * dot_height];
			self.dirty = None;
		} else if let Some(dirty) = self.dirty.take() {
			for row in dirty.min_y.max(0)..=dirty.max_y.min(height as i64 - 1) {
				let row_start = row as usize * width;
				let start = row_start + dirty.min_x.max(0) as usize;
				let end = row_start + dirty.max_x.min(width as i64 - 1) as usize + 1;
				for cell in start..end {
					self.bits[cell] = 0;
					self.counts[cell] = 0;
				}
				let rgb_start = start * 3;
				let rgb_end = end * 3;
				for value in &mut self.rgb[rgb_start..rgb_end] {
					*value = 0.0;
				}
			}
		}
		if let Some(dirty) = self.halo_dirty.take() {
			for row in dirty.min_y.max(0)..=dirty.max_y.min(height as i64 - 1) {
				let row_start = row as usize * width;
				let start = row_start + dirty.min_x.max(0) as usize;
				let end = row_start + dirty.max_x.min(width as i64 - 1) as usize + 1;
				for cell in start..end {
					self.halo_amount[cell] = 0.0;
				}
				let rgb_start = start * 3;
				let rgb_end = end * 3;
				for value in &mut self.halo_rgb[rgb_start..rgb_end] {
					*value = 0.0;
				}
			}
		}

		let m = rotation(pose.yaw, pose.pitch, pose.roll);
		let (center_x, center_y, scale) = (pose.center_x, pose.center_y, pose.scale);
		let camera_distance = self.camera_distance;
		// The camera sits at (0, 0, cameraDistance) in camera space; object space is the transpose rotation.
		let origin = [m[6] * camera_distance, m[7] * camera_distance, m[8] * camera_distance];
		let light = is_light(background);
		let faces = self.visible_faces(&m, &origin, pose, boxes, dot_width as i64, dot_height as i64, light);
		let polygons = self.visible_polygons(&m, pose, prisms, dot_width as i64, dot_height as i64, light);
		if faces.is_empty() && polygons.is_empty() {
			return;
		}
		let mut min_x = dot_width as i64;
		let mut min_y = dot_height as i64;
		let mut max_x = -1i64;
		let mut max_y = -1i64;
		for face in faces
			.iter()
			.map(|f| (f.min_x, f.min_y, f.max_x, f.max_y))
			.chain(polygons.iter().map(|f| (f.min_x, f.min_y, f.max_x, f.max_y)))
		{
			min_x = min_x.min(face.0);
			min_y = min_y.min(face.1);
			max_x = max_x.max(face.2);
			max_y = max_y.max(face.3);
		}
		if max_x < min_x || max_y < min_y {
			return;
		}

		for (face_index, face) in faces.iter().enumerate() {
			let a = face.axis;
			let u = (a + 1) % 3;
			let v = (a + 2) % 3;
			let origin_a = origin[a];
			let origin_u = origin[u];
			let origin_v = origin[v];
			// The ray direction in object space is linear in the dot position, so it is stepped per dot.
			let step_a = m[a] / scale;
			let step_u = m[u] / scale;
			let step_v = m[v] / scale;
			let sx = (face.min_x as f64 + 0.5 - center_x) / scale;
			for dot_y in face.min_y..=face.max_y {
				let sy = (dot_y as f64 + 0.5 - center_y) / scale;
				let mut direction_a = m[a] * sx + m[3 + a] * sy - m[6 + a] * camera_distance;
				let mut direction_u = m[u] * sx + m[3 + u] * sy - m[6 + u] * camera_distance;
				let mut direction_v = m[v] * sx + m[3 + v] * sy - m[6 + v] * camera_distance;
				let mut index = dot_y * dot_width as i64 + face.min_x;
				for _dot_x in face.min_x..=face.max_x {
					let t = (face.plane - origin_a) / direction_a;
					let idx = index as usize;
					if t > 0.0 && t < self.depth[idx] as f64 {
						let hit_u = origin_u + t * direction_u;
						let hit_v = origin_v + t * direction_v;
						if hit_u >= face.u_min && hit_u <= face.u_max && hit_v >= face.v_min && hit_v <= face.v_max {
							self.depth[idx] = t as f32;
							self.face_ids[idx] = (face_index + 1) as u16;
						}
					}
					direction_a += step_a;
					direction_u += step_u;
					direction_v += step_v;
					index += 1;
				}
			}
		}
		self.rasterize_polygons(&polygons, faces.len(), pose, dot_width);

		// Shade the hit dots, pack them into braille cells, and reset the dot buffers for the next frame.
		let mut cell_min_x = width as i64;
		let mut cell_min_y = height as i64;
		let mut cell_max_x = -1i64;
		let mut cell_max_y = -1i64;
		for dot_y in min_y..=max_y {
			let mut index = dot_y * dot_width as i64 + min_x;
			for _dot_x in min_x..=max_x {
				let idx = index as usize;
				let id = self.face_ids[idx] as usize;
				if id != 0 {
					let (red, green, blue) = if id <= faces.len() {
						let face = &faces[id - 1];
						(face.red, face.green, face.blue)
					} else {
						let face = &polygons[id - 1 - faces.len()];
						(face.red, face.green, face.blue)
					};
					// Points farther from the camera fade slightly toward the background for depth.
					let fog = clamp01(0.15 - camera_distance * (1.0 - self.depth[idx] as f64) * 0.12)
						* if light { 0.5 } else { 1.0 };
					self.face_ids[idx] = 0;
					self.depth[idx] = f32::INFINITY;
					// Dot coordinates within the cell and the cell they pack into.
					let dot_y_index = index / dot_width as i64;
					let dot_x_index = index - dot_y_index * dot_width as i64;
					let dot_x_in_cell = (dot_x_index & 1) as usize;
					let dot_y_in_cell = (dot_y_index & 3) as usize;
					let cell_column = (dot_x_index >> 1) as usize;
					let cell_row = (dot_y_index >> 2) as usize;
					let cell = cell_row * width + cell_column;
					self.bits[cell] |= DOT_BITS[dot_y_in_cell * 2 + dot_x_in_cell];
					self.counts[cell] = self.counts[cell].saturating_add(1);
					self.rgb[cell * 3] += (red + (background[0] - red) * fog) as f32;
					self.rgb[cell * 3 + 1] += (green + (background[1] - green) * fog) as f32;
					self.rgb[cell * 3 + 2] += (blue + (background[2] - blue) * fog) as f32;
					if cell_column as i64 > cell_max_x {
						cell_max_x = cell_column as i64;
					}
					if (cell_column as i64) < cell_min_x {
						cell_min_x = cell_column as i64;
					}
					if cell_row as i64 > cell_max_y {
						cell_max_y = cell_row as i64;
					}
					if (cell_row as i64) < cell_min_y {
						cell_min_y = cell_row as i64;
					}
				}
				index += 1;
			}
		}
		if cell_max_x >= 0 {
			self.dirty = Some(DirtyRect {
				min_x: cell_min_x,
				min_y: cell_min_y,
				max_x: cell_max_x,
				max_y: cell_max_y,
			});
		}
		if halo_strength > 0.0 {
			self.render_halo(halo_strength);
		}
	}

	/// Blur the logo's coverage and color over neighboring cells with a separable tent filter.
	fn render_halo(&mut self, strength: f64) {
		let Some(cells) = self.dirty else {
			return;
		};
		let width = self.width;
		let height = self.height;
		let min_x = (cells.min_x - HALO_RADIUS_X).max(0);
		let max_x = (cells.max_x + HALO_RADIUS_X).min(width as i64 - 1);
		let min_y = (cells.min_y - HALO_RADIUS_Y).max(0);
		let max_y = (cells.max_y + HALO_RADIUS_Y).min(height as i64 - 1);
		let region_width = (max_x - min_x + 1) as usize;
		let tent = |radius: i64| -> Vec<f64> {
			let weights: Vec<f64> = (0..radius * 2 + 1)
				.map(|i| (radius + 1 - (i - radius).abs()) as f64)
				.collect();
			let total: f64 = weights.iter().sum();
			weights.iter().map(|weight| weight / total).collect()
		};
		let weights_x = tent(HALO_RADIUS_X);
		let weights_y = tent(HALO_RADIUS_Y);

		let rows = (cells.max_y - cells.min_y + 1) as usize;
		let mut horizontal = vec![0.0f32; rows * region_width * 4];
		for y in cells.min_y..=cells.max_y {
			for x in min_x..=max_x {
				let mut coverage = 0.0f64;
				let mut red = 0.0f64;
				let mut green = 0.0f64;
				let mut blue = 0.0f64;
				for dx in -HALO_RADIUS_X..=HALO_RADIUS_X {
					let source_x = x + dx;
					if source_x < cells.min_x || source_x > cells.max_x {
						continue;
					}
					let source = y * width as i64 + source_x;
					let source = source as usize;
					let count = self.counts[source];
					if count == 0 {
						continue;
					}
					let weight = weights_x[(dx + HALO_RADIUS_X) as usize] / 8.0;
					coverage += count as f64 * weight;
					red += self.rgb[source * 3] as f64 * weight;
					green += self.rgb[source * 3 + 1] as f64 * weight;
					blue += self.rgb[source * 3 + 2] as f64 * weight;
				}
				let target = ((y - cells.min_y) as usize * region_width + (x - min_x) as usize) * 4;
				horizontal[target] = coverage as f32;
				horizontal[target + 1] = red as f32;
				horizontal[target + 2] = green as f32;
				horizontal[target + 3] = blue as f32;
			}
		}

		for y in min_y..=max_y {
			for x in min_x..=max_x {
				let mut coverage = 0.0f64;
				let mut red = 0.0f64;
				let mut green = 0.0f64;
				let mut blue = 0.0f64;
				for dy in -HALO_RADIUS_Y..=HALO_RADIUS_Y {
					let source_y = y + dy;
					if source_y < cells.min_y || source_y > cells.max_y {
						continue;
					}
					let weight = weights_y[(dy + HALO_RADIUS_Y) as usize];
					let source = ((source_y - cells.min_y) as usize * region_width + (x - min_x) as usize) * 4;
					coverage += horizontal[source] as f64 * weight;
					red += horizontal[source + 1] as f64 * weight;
					green += horizontal[source + 2] as f64 * weight;
					blue += horizontal[source + 3] as f64 * weight;
				}
				let target = (y * width as i64 + x) as usize;
				// Cells under the logo keep at least their own coverage, so faces stay solidly tinted.
				let count = self.counts[target] as f64;
				if count > 0.0 && count / 8.0 > coverage {
					coverage = count / 8.0;
					red = (self.rgb[target * 3] as f64 / count) * coverage;
					green = (self.rgb[target * 3 + 1] as f64 / count) * coverage;
					blue = (self.rgb[target * 3 + 2] as f64 / count) * coverage;
				}
				if coverage <= 0.0 {
					continue;
				}
				// Quantized so neighboring cells usually share a background and its escape sequence.
				let amount = (strength * coverage.min(1.0).powf(0.7) * HALO_LEVELS).round() / HALO_LEVELS;
				if amount <= 0.0 {
					continue;
				}
				self.halo_amount[target] = amount as f32;
				self.halo_rgb[target * 3] = ((red / coverage / LOGO_COLOR_STEP).round() * LOGO_COLOR_STEP) as f32;
				self.halo_rgb[target * 3 + 1] = ((green / coverage / LOGO_COLOR_STEP).round() * LOGO_COLOR_STEP) as f32;
				self.halo_rgb[target * 3 + 2] = ((blue / coverage / LOGO_COLOR_STEP).round() * LOGO_COLOR_STEP) as f32;
			}
		}
		self.halo_dirty = Some(DirtyRect {
			min_x,
			min_y,
			max_x,
			max_y,
		});
	}

	/// Scan-converts prism faces into the depth buffer, sampling dot centers.
	fn rasterize_polygons(&mut self, polygons: &[PolygonFace], first_id: usize, pose: Pose, dot_width: usize) {
		let camera_distance = self.camera_distance;
		let mut crossings: Vec<f64> = Vec::new();
		for (polygon_index, polygon) in polygons.iter().enumerate() {
			let numerator = polygon.d - polygon.nz * camera_distance;
			for dot_y in polygon.min_y..=polygon.max_y {
				let y = dot_y as f64 + 0.5;
				crossings.clear();
				let point_count = polygon.points.len();
				for i in 0..point_count {
					let [xa, ya] = polygon.points[i];
					let [xb, yb] = polygon.points[(i + 1) % point_count];
					if (ya <= y && yb > y) || (yb <= y && ya > y) {
						crossings.push(xa + ((y - ya) / (yb - ya)) * (xb - xa));
					}
				}
				if crossings.len() < 2 {
					continue;
				}
				crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
				let sy = (y - pose.center_y) / pose.scale;
				let mut k = 0usize;
				while k + 1 < crossings.len() {
					let first = polygon.min_x.max((crossings[k] - 0.5).ceil() as i64);
					let last = polygon.max_x.min((crossings[k + 1] - 0.5).ceil() as i64 - 1);
					for dot_x in first..=last {
						let sx = (dot_x as f64 + 0.5 - pose.center_x) / pose.scale;
						let t = numerator / (polygon.nx * sx + polygon.ny * sy - polygon.nz * camera_distance);
						let index = dot_y as usize * dot_width + dot_x as usize;
						if t > 0.0 && t < self.depth[index] as f64 {
							self.depth[index] = t as f32;
							self.face_ids[index] = (first_id + polygon_index + 1) as u16;
						}
					}
					k += 2;
				}
			}
		}
	}

	/// The faces of the prisms that point at the camera: front and back faces and one wall per outline edge.
	fn visible_polygons(
		&self,
		m: &[f64; 9],
		pose: Pose,
		prisms: &[Prism],
		dot_width: i64,
		dot_height: i64,
		light_background: bool,
	) -> Vec<PolygonFace> {
		let mut polygons = Vec::new();
		let camera_distance = self.camera_distance;
		let to_camera = |x: f64, y: f64, z: f64| -> [f64; 3] {
			[
				m[0] * x + m[1] * y + m[2] * z,
				m[3] * x + m[4] * y + m[5] * z,
				m[6] * x + m[7] * y + m[8] * z,
			]
		};
		let mut add = |corners: &[[f64; 3]], normal: [f64; 3], color: Rgb| {
			let [nx, ny, nz] = to_camera(normal[0], normal[1], normal[2]);
			let [px, py, pz] = corners[0];
			let d = nx * px + ny * py + nz * pz;
			// Back faces point away from the camera at (0, 0, cameraDistance).
			if nz * camera_distance - d <= 0.0 {
				return;
			}
			let mut min_x = f64::INFINITY;
			let mut min_y = f64::INFINITY;
			let mut max_x = f64::NEG_INFINITY;
			let mut max_y = f64::NEG_INFINITY;
			let points: Vec<[f64; 2]> = corners
				.iter()
				.map(|[x, y, z]| {
					let perspective = (pose.scale * camera_distance) / (camera_distance - z);
					let screen_x = pose.center_x + x * perspective;
					let screen_y = pose.center_y + y * perspective;
					min_x = min_x.min(screen_x);
					min_y = min_y.min(screen_y);
					max_x = max_x.max(screen_x);
					max_y = max_y.max(screen_y);
					[screen_x, screen_y]
				})
				.collect();
			let bounds = (
				(0).max(min_x.floor() as i64),
				(0).max(min_y.floor() as i64),
				(dot_width - 1).min(max_x.ceil() as i64),
				(dot_height - 1).min(max_y.ceil() as i64),
			);
			if bounds.2 < bounds.0 || bounds.3 < bounds.1 {
				return;
			}
			let [red, green, blue] = shade_face(color, nx, ny, nz, light_background);
			polygons.push(PolygonFace {
				points,
				min_x: bounds.0,
				min_y: bounds.1,
				max_x: bounds.2,
				max_y: bounds.3,
				nx,
				ny,
				nz,
				d,
				red,
				green,
				blue,
			});
		};
		let half = DEPTH / 2.0;
		for prism in prisms {
			let front: Vec<[f64; 3]> = prism
				.outline
				.iter()
				.map(|[x, y]| to_camera(*x, *y, prism.z + half))
				.collect();
			let back: Vec<[f64; 3]> = prism
				.outline
				.iter()
				.map(|[x, y]| to_camera(*x, *y, prism.z - half))
				.collect();
			add(&front, [0.0, 0.0, 1.0], prism.color);
			add(&back, [0.0, 0.0, -1.0], prism.color);
			// Outward wall normals depend on the outline's winding: the shoelace sign.
			let mut area = 0.0;
			for i in 0..prism.outline.len() {
				let [xa, ya] = prism.outline[i];
				let [xb, yb] = prism.outline[(i + 1) % prism.outline.len()];
				area += xa * yb - xb * ya;
			}
			let winding = if area > 0.0 { 1.0 } else { -1.0 };
			for i in 0..prism.outline.len() {
				let j = (i + 1) % prism.outline.len();
				let [xa, ya] = prism.outline[i];
				let [xb, yb] = prism.outline[j];
				let length = (xb - xa).hypot(yb - ya);
				if length < 1e-9 {
					continue;
				}
				let normal = [((yb - ya) / length) * winding, (-(xb - xa) / length) * winding, 0.0];
				add(&[front[i], front[j], back[j], back[i]], normal, prism.color);
			}
		}
		polygons
	}

	fn visible_faces(
		&self,
		m: &[f64; 9],
		origin: &[f64; 3],
		pose: Pose,
		boxes: &[Block3d],
		dot_width: i64,
		dot_height: i64,
		light_background: bool,
	) -> Vec<Face> {
		let mut faces = Vec::new();
		let camera_distance = self.camera_distance;
		for (box_index, box3d) in boxes.iter().enumerate() {
			for a in 0..3usize {
				let u = (a + 1) % 3;
				let v = (a + 2) % 3;
				for side in [-1.0f64, 1.0] {
					let plane = if side > 0.0 { box3d.max[a] } else { box3d.min[a] };
					// Back faces point away from the camera.
					if (origin[a] - plane) * side <= 0.0 {
						continue;
					}
					// Faces pressed against a neighboring block are hidden. Positions are exact while blocks rest.
					let covered = boxes.iter().enumerate().any(|(other_index, other)| {
						other_index != box_index
							&& (if side > 0.0 { other.min[a] } else { other.max[a] }) == plane
							&& other.min[u] <= box3d.min[u]
							&& other.max[u] >= box3d.max[u]
							&& other.min[v] <= box3d.min[v]
							&& other.max[v] >= box3d.max[v]
					});
					if covered {
						continue;
					}
					let mut min_x = f64::INFINITY;
					let mut min_y = f64::INFINITY;
					let mut max_x = f64::NEG_INFINITY;
					let mut max_y = f64::NEG_INFINITY;
					let mut corner = [0.0f64; 3];
					for corner_u in [box3d.min[u], box3d.max[u]] {
						for corner_v in [box3d.min[v], box3d.max[v]] {
							corner[a] = plane;
							corner[u] = corner_u;
							corner[v] = corner_v;
							let x = m[0] * corner[0] + m[1] * corner[1] + m[2] * corner[2];
							let y = m[3] * corner[0] + m[4] * corner[1] + m[5] * corner[2];
							let z = m[6] * corner[0] + m[7] * corner[1] + m[8] * corner[2];
							let perspective = (pose.scale * camera_distance) / (camera_distance - z);
							let screen_x = pose.center_x + x * perspective;
							let screen_y = pose.center_y + y * perspective;
							min_x = min_x.min(screen_x);
							min_y = min_y.min(screen_y);
							max_x = max_x.max(screen_x);
							max_y = max_y.max(screen_y);
						}
					}
					let face_bounds = (
						(0).max(min_x.floor() as i64),
						(0).max(min_y.floor() as i64),
						(dot_width - 1).min(max_x.ceil() as i64),
						(dot_height - 1).min(max_y.ceil() as i64),
					);
					if face_bounds.2 < face_bounds.0 || face_bounds.3 < face_bounds.1 {
						continue;
					}
					// Faces are flat, so lighting is computed once per face.
					let [red, green, blue] = shade_face(
						box3d.color,
						m[a] * side,
						m[3 + a] * side,
						m[6 + a] * side,
						light_background,
					);
					faces.push(Face {
						axis: a,
						plane,
						u_min: box3d.min[u],
						u_max: box3d.max[u],
						v_min: box3d.min[v],
						v_max: box3d.max[v],
						min_x: face_bounds.0,
						min_y: face_bounds.1,
						max_x: face_bounds.2,
						max_y: face_bounds.3,
						red,
						green,
						blue,
					});
				}
			}
		}
		faces
	}
}

/// Which easter egg to play. The pi logo lifts off the header logo, whose top-left cell is at `column`, `row`.
pub enum EasterEgg3d {
	PiLogo { column: i64, row: i64 },
	Armin,
	Radius { on_login: Option<Box<dyn FnMut()>> },
}

static PLAYING: AtomicBool = AtomicBool::new(false);

/// Show the animation as a fullscreen overlay until it is dismissed.
pub fn play_easter_egg_3d(
	tui: &mut InteractiveTui,
	host: Rc<dyn TuiHost>,
	screen: Vec<String>,
	egg: EasterEgg3d,
) -> bool {
	if PLAYING.swap(true, Ordering::SeqCst) {
		return false;
	}
	// Fading needs the terminal's actual default colors; use the colors the theme already recorded.
	let reported = get_terminal_colors();
	let dark = theme().appearance() == TerminalTheme::Dark;
	let to_rgb_tuple = |rgb: Option<rusty_tui::terminal_colors::RgbColor>, fallback: Rgb| -> Rgb {
		match rgb {
			Some(rgb) => [rgb.r as f64, rgb.g as f64, rgb.b as f64],
			None => fallback,
		}
	};
	let foreground = to_rgb_tuple(reported.foreground, theme_rgb("text", [255.0, 255.0, 255.0]));
	let background = to_rgb_tuple(
		reported.background,
		if dark { [0.0, 0.0, 0.0] } else { [255.0, 255.0, 255.0] },
	);
	if tui.has_overlay() {
		PLAYING.store(false, Ordering::SeqCst);
		return false;
	}
	let model = match egg {
		EasterEgg3d::Armin => armin_model(theme_rgb("accent", [255.0, 255.0, 255.0])),
		EasterEgg3d::Radius { on_login } => radius_model(on_login),
		EasterEgg3d::PiLogo { column, row } => pi_logo_model((column as f64, row as f64)),
	};
	let overlay_slot: Rc<RefCell<Option<Rc<OverlayHandle>>>> = Rc::new(RefCell::new(None));
	let slot = Rc::clone(&overlay_slot);
	let animation = EasterEgg3dAnimation::new(
		Rc::clone(&host),
		screen,
		model,
		foreground,
		background,
		Box::new(move || {
			PLAYING.store(false, Ordering::SeqCst);
			if let Some(handle) = slot.borrow().as_ref() {
				handle.hide();
			}
		}),
	);
	let handle = tui.show_overlay(
		Box::new(animation),
		Some(OverlayOptions {
			anchor: Some(OverlayAnchor::TopLeft),
			width: Some(SizeValue::Percent(100.0)),
			max_height: Some(SizeValue::Percent(100.0)),
			..OverlayOptions::default()
		}),
	);
	*overlay_slot.borrow_mut() = Some(Rc::new(handle));
	true
}

struct Shared {
	start_time: Instant,
	exit: Option<(Instant, f64)>,
	last_render: Instant,
	timer: Option<u64>,
	finished: bool,
	on_done: Box<dyn FnMut()>,
}

fn finish_animation(shared: &Rc<RefCell<Shared>>, host: &dyn TuiHost) {
	let (timer, mut on_done) = {
		let mut state = shared.borrow_mut();
		if state.finished {
			return;
		}
		state.finished = true;
		(
			state.timer.take(),
			std::mem::replace(&mut state.on_done, Box::new(|| {})),
		)
	};
	if let Some(id) = timer {
		host.clear_interval(id);
	}
	on_done();
}

struct Shuffle {
	cycle: usize,
	steps: Vec<Vec<Cell3>>,
}

pub struct EasterEgg3dAnimation {
	host: Rc<dyn TuiHost>,
	/// The screen to dissolve, as rendered lines.
	screen: Vec<String>,
	model: Model,
	foreground: Rgb,
	background: Rgb,
	shared: Rc<RefCell<Shared>>,
	exit: Option<ExitState>,
	shuffle: Option<Shuffle>,
	screen_width: i64,
	screen_height: i64,
	/// Star per cell index, or None.
	stars: Vec<Option<Star>>,
	cells: Vec<Vec<ScreenCell>>,
	ansi_cache: HashMap<u32, String>,
	raster: BlockRaster,
	keybindings: rusty_tui::keybindings::KeybindingsManager,
}

impl EasterEgg3dAnimation {
	fn new(
		host: Rc<dyn TuiHost>,
		screen: Vec<String>,
		model: Model,
		foreground: Rgb,
		background: Rgb,
		on_done: Box<dyn FnMut()>,
	) -> Self {
		let now = Instant::now();
		let shared = Rc::new(RefCell::new(Shared {
			start_time: now,
			exit: None,
			last_render: now,
			timer: None,
			finished: false,
			on_done,
		}));
		let raster = BlockRaster::new(model.camera_distance);
		let keybindings = rusty_tui::keybindings::get_keybindings();
		let weak_shared = Rc::downgrade(&shared);
		let callback_host: Rc<dyn TuiHost> = Rc::clone(&host);
		let id = host.set_interval(
			FRAME_MS as u64,
			Box::new(move || {
				let Some(shared) = weak_shared.upgrade() else {
					return;
				};
				let now = Instant::now();
				let (exit_done, stale) = {
					let state = shared.borrow();
					let exit_done = state
						.exit
						.as_ref()
						.is_some_and(|(start, duration)| now.duration_since(*start).as_secs_f64() / duration >= 1.0);
					let stale = now.duration_since(state.last_render) > Duration::from_millis(1000);
					(exit_done, stale)
				};
				if exit_done || stale {
					finish_animation(&shared, callback_host.as_ref());
				} else {
					callback_host.request_render();
				}
			}),
		);
		shared.borrow_mut().timer = id;
		Self {
			host,
			screen,
			model,
			foreground,
			background,
			shared,
			exit: None,
			shuffle: None,
			screen_width: -1,
			screen_height: -1,
			stars: Vec::new(),
			cells: Vec::new(),
			ansi_cache: HashMap::new(),
			raster,
			keybindings,
		}
	}

	/// Play the exit animation. A second call skips it.
	pub fn close(&mut self) {
		if self.exit.is_some() {
			finish_animation(&self.shared, self.host.as_ref());
			return;
		}
		let time = self.elapsed();
		let start = Instant::now();
		let duration;
		let allow_rewind = matches!(self.model.motion, Motion::Radius(_));
		if allow_rewind {
			duration = RADIUS_EXIT_DURATION;
			self.exit = Some(ExitState {
				start,
				time,
				landing: ExitLanding::Rewind,
			});
		} else {
			let yaw = spin_angle(time);
			let turn = PI * 2.0;
			let target_yaw = (yaw / turn).ceil() * turn;
			let offsets = self.block_offsets(time);
			duration = EXIT_DURATION;
			self.exit = Some(ExitState {
				start,
				time,
				landing: ExitLanding::Spin {
					yaw,
					target_yaw,
					offsets,
				},
			});
		}
		self.shared.borrow_mut().exit = Some((start, duration));
	}

	fn start_login(&mut self) -> bool {
		if self.exit.is_some() {
			return false;
		}
		let Motion::Radius(motion) = &mut self.model.motion else {
			return false;
		};
		if motion.on_login.is_none() {
			return false;
		}
		let mut on_login = motion.on_login.take().expect("checked");
		finish_animation(&self.shared, self.host.as_ref());
		on_login();
		true
	}

	fn elapsed(&self) -> f64 {
		self.shared.borrow().start_time.elapsed().as_secs_f64()
	}

	fn exit_progress(&self) -> f64 {
		let Some(exit) = &self.exit else {
			return 0.0;
		};
		let duration = if matches!(exit.landing, ExitLanding::Rewind) {
			RADIUS_EXIT_DURATION
		} else {
			EXIT_DURATION
		};
		clamp01(exit.start.elapsed().as_secs_f64() / duration)
	}

	/// The spinning puzzle's pose at `time`, `progress` of the way to the center.
	fn spin_pose(&self, width: usize, height: usize, progress: f64, time: f64) -> Pose {
		let placement = self.placement(width, height, progress);
		Pose {
			center_x: placement.0,
			center_y: placement.1,
			scale: placement.2,
			yaw: spin_angle(time),
			// Tilts are zero at whole turns, so the camera looks straight at the front of the reassembled logo.
			pitch: 0.3 * spin_phase(time).sin() * progress,
			roll: 0.06 * (2.0 * spin_phase(time)).sin() * progress,
		}
	}

	/// The Radius morph at `time`: its prisms, seen from the morph's still camera.
	fn morph_scene(&self, width: usize, height: usize, progress: f64, time: f64, motion: &RadiusMotion) -> Scene {
		let frame = radius_frame(time, &motion.colors);
		let placement = self.placement(width, height, progress);
		Scene {
			pose: Pose {
				center_x: placement.0,
				center_y: placement.1,
				scale: placement.2,
				yaw: frame.yaw,
				pitch: frame.pitch,
				roll: 0.0,
			},
			boxes: Vec::new(),
			prisms: frame.prisms,
		}
	}

	/// The puzzle's blocks, displaced from their places in the model by `offsets`.
	fn boxes(&self, motion: &PuzzleMotion, offsets: &[[f64; 3]]) -> Vec<Block3d> {
		let columns = self.model.columns as f64;
		let rows = self.model.rows as f64;
		motion
			.blocks
			.iter()
			.enumerate()
			.map(|(index, block)| {
				let [dx, dy, dz] = offsets[index];
				let x = block.home[0] as f64 - columns / 2.0 + dx;
				let y = block.home[1] as f64 - rows / 2.0 + dy;
				Block3d {
					min: [x, y, dz - DEPTH / 2.0],
					max: [x + 1.0, y + 1.0, dz + DEPTH / 2.0],
					color: block.color,
				}
			})
			.collect()
	}

	/// Each block's displacement from its place in the model at `time`, in grid units.
	fn block_offsets(&mut self, time: f64) -> Vec<[f64; 3]> {
		let block_count = match &self.model.motion {
			Motion::Puzzle(motion) => motion.blocks.len(),
			Motion::Radius(_) => return Vec::new(),
		};
		let home = || vec![[0.0f64, 0.0, 0.0]; block_count];
		if time < PUZZLE_START {
			return home();
		}
		let cycle = ((time - PUZZLE_START) / PUZZLE_CYCLE).floor() as usize;
		let local = time - PUZZLE_START - cycle as f64 * PUZZLE_CYCLE;
		if self.shuffle.as_ref().map(|shuffle| shuffle.cycle) != Some(cycle) {
			let steps = match &self.model.motion {
				Motion::Puzzle(motion) => shuffle_steps(&self.model, motion, cycle),
				Motion::Radius(_) => return home(),
			};
			self.shuffle = Some(Shuffle { cycle, steps });
		}
		let shuffle = self.shuffle.as_ref().expect("shuffle initialized");
		let Motion::Puzzle(motion) = &self.model.motion else {
			return home();
		};
		let steps = &shuffle.steps;
		let blocks = &motion.blocks;
		let offset = |position: Cell3, index: usize| -> [f64; 3] {
			let block = blocks[index].home;
			[
				(position[0] - block[0]) as f64,
				(position[1] - block[1]) as f64,
				(position[2] - block[2]) as f64,
			]
		};
		let shuffle_end = PUZZLE_STEP * PUZZLE_STEPS as f64;
		if local < shuffle_end {
			let step = ((local / PUZZLE_STEP).floor() as usize).min(PUZZLE_STEPS - 1);
			let progress = smooth((local - step as f64 * PUZZLE_STEP) / PUZZLE_STEP);
			return steps[step]
				.iter()
				.enumerate()
				.map(|(index, &from)| {
					let a = offset(from, index);
					let b = offset(steps[step + 1][index], index);
					[
						a[0] + (b[0] - a[0]) * progress,
						a[1] + (b[1] - a[1]) * progress,
						a[2] + (b[2] - a[2]) * progress,
					]
				})
				.collect();
		}
		if local < shuffle_end + PUZZLE_RETURN {
			// All blocks fly home at once. Alternating arcs in depth keep them from passing through each other.
			let u = (local - shuffle_end) / PUZZLE_RETURN;
			let remaining = 1.0 - smooth(u);
			let arc = (PI * clamp01(u)).sin() * 0.8;
			return steps[PUZZLE_STEPS]
				.iter()
				.enumerate()
				.map(|(index, &position)| {
					let [x, y, z] = offset(position, index);
					[
						x * remaining,
						y * remaining,
						z * remaining + if index % 2 == 0 { arc } else { -arc },
					]
				})
				.collect();
		}
		home()
	}

	fn fly_progress(&self, time: f64) -> f64 {
		smooth((time - FLY_START) / FLY_DURATION)
	}

	fn star_alpha(&self, time: f64) -> f64 {
		smooth((time - STARS_START) / STARS_FADE)
	}

	fn hint_alpha(&self, time: f64) -> f64 {
		smooth((time - FLY_START - FLY_DURATION) / HINT_FADE)
	}

	/// Where the model is drawn and how large, `progress` of the way from its start to the center.
	fn placement(&self, width: usize, height: usize, progress: f64) -> (f64, f64, f64) {
		let model = &self.model;
		let columns = model.columns as f64;
		let rows = model.rows as f64;
		let camera_distance = model.camera_distance;
		let radius = model.radius;
		let reach = radius * (camera_distance / (camera_distance - radius));
		// Lifting off, the front face must cover exactly the half-block cells (2x2 dots per pixel) despite perspective.
		let start_scale = match model.origin {
			Some(_) => (2.0 * (camera_distance - DEPTH / 2.0)) / camera_distance,
			None => START_SCALE,
		};
		// The model ends centered between the text rows, one row clear of them.
		let free_rows = height as f64 - model.text_rows.0 - model.text_rows.1 - 1.0;
		let end_scale = start_scale
			.max((width as f64 * 2.0 * model.width_share).min((free_rows * 4.0 * model.height_share) / 2.0) / reach);
		let end_x = width as f64;
		let end_y = (height as f64 + model.text_rows.0 - model.text_rows.1) * 2.0;
		let (start_x, start_y) = match model.origin {
			Some((column, row)) => (column * 2.0 + columns, row * 4.0 + rows),
			None => (end_x, end_y),
		};
		(
			start_x + (end_x - start_x) * progress,
			start_y + (end_y - start_y) * progress,
			// Interpolate the zoom geometrically so it feels uniform.
			start_scale * (end_scale / start_scale).powf(progress),
		)
	}

	/// The Radius morph's captions at `time`, faded by `fade`, at the bottom.
	fn caption_labels(
		&self,
		width: usize,
		height: usize,
		time: f64,
		fade: f64,
		background: Rgb,
		motion: &RadiusMotion,
	) -> Vec<Option<Label>> {
		let dim = theme_rgb("dim", [128.0, 128.0, 128.0]);
		let muted = theme_rgb("muted", [128.0, 128.0, 128.0]);
		let accent = theme_rgb("accent", [255.0, 255.0, 255.0]);
		let text = theme_rgb("text", [255.0, 255.0, 255.0]);
		let mut labels: Vec<Option<Label>> = Vec::new();
		let sign_up = motion.on_login.is_some();
		for caption in radius_captions(time, sign_up) {
			let (alpha, reveal) = match &caption {
				RadiusCaption::Title { reveal, alpha }
				| RadiusCaption::SignUp { reveal, alpha }
				| RadiusCaption::Hint { reveal, alpha }
				| RadiusCaption::Feature { reveal, alpha, .. } => (*alpha * fade, *reveal),
			};
			match &caption {
				RadiusCaption::Title { .. } => {
					let mut parts: Vec<(String, Rgb)> = "Radius"
						.chars()
						.enumerate()
						.map(|(index, ch)| (ch.to_string(), self.shimmer(index, &motion.colors)))
						.collect();
					parts.push((" extends your Pi".to_string(), text));
					labels.push(self.decoded_label(height as i64 - 9, width as i64, &parts, reveal, alpha, background));
				}
				RadiusCaption::Feature { text, .. } => {
					let Some(lines) = wrap_caption(text, (width.saturating_sub(4)).min(CAPTION_WIDTH)) else {
						continue;
					};
					// A second row starts decoding when the first is halfway.
					let first_row = height as i64 - 5 - lines.len() as i64;
					for (index, line) in lines.iter().enumerate() {
						let reveal = clamp01(reveal * (1.0 + index as f64 / 2.0) - index as f64 / 2.0);
						let parts: Vec<(String, Rgb)> = match line.find(RADIUS_RAINBOW) {
							None => vec![(line.clone(), muted)],
							Some(at_byte) => {
								let before = &line[..at_byte];
								let after = &line[at_byte + RADIUS_RAINBOW.len()..];
								let mut parts = Vec::new();
								if !before.is_empty() {
									parts.push((before.to_string(), muted));
								}
								for (offset, ch) in RADIUS_RAINBOW.chars().enumerate() {
									parts.push((ch.to_string(), self.rainbow(offset, background)));
								}
								if !after.is_empty() {
									parts.push((after.to_string(), muted));
								}
								parts
							}
						};
						labels.push(self.decoded_label(
							first_row + index as i64,
							width as i64,
							&parts,
							reveal,
							alpha,
							background,
						));
					}
				}
				RadiusCaption::SignUp { .. } => {
					let key = format_key_text(
						&rusty_tui::keybindings::get_keybindings()
							.get_keys("tui.select.confirm")
							.into_iter()
							.next()
							.unwrap_or_else(|| "enter".to_string()),
						KeyTextFormatOptions::default(),
					);
					let parts = vec![(key, muted), (" to ".to_string(), dim), ("sign up".to_string(), accent)];
					labels.push(self.decoded_label(height as i64 - 4, width as i64, &parts, reveal, alpha, background));
				}
				RadiusCaption::Hint { .. } => {
					labels.push(self.hint(width, height, alpha, background));
				}
			}
		}
		labels
	}

	/// A centered label `reveal` of the way through decoding.
	fn decoded_label(
		&self,
		row: i64,
		width: i64,
		parts: &[(String, Rgb)],
		reveal: f64,
		alpha: f64,
		background: Rgb,
	) -> Option<Label> {
		if alpha <= 0.0 || reveal <= 0.0 || row < 0 {
			return None;
		}
		let mut label = centered_label(row, width, parts);
		if label.text.len() as i64 > width {
			return None;
		}
		let front = reveal * (label.text.len() as f64 + CAPTION_SCRAMBLE);
		let glyph_frame = (self.elapsed() * CAPTION_GLYPHS_PER_SECOND).floor();
		let glyphs = caption_dust();
		let mut text = Vec::with_capacity(label.text.len());
		for index in 0..label.text.len() {
			let ch = label.text[index];
			let color = label.colors[index];
			if (index as f64) < front - CAPTION_SCRAMBLE || ch == ' ' {
				text.push(ch);
				label.colors[index] = mix(background, color, alpha);
			} else if (index as f64) < front {
				let glyph_index = (hash(index as f64 * 977.0 + glyph_frame * 131.0 + row as f64) * glyphs.len() as f64)
					.floor() as usize;
				text.push(glyphs[glyph_index.min(glyphs.len() - 1)]);
				label.colors[index] = mix(background, color, alpha * 0.6);
			} else {
				text.push(' ');
			}
		}
		label.text = text;
		Some(label)
	}

	/// Color of character `index` of a rainbow text, flowing over time; darker on light backgrounds to stay legible.
	fn rainbow(&self, index: usize, background: Rgb) -> Rgb {
		let hue =
			((index as f64 * RAINBOW_HUE_PER_CHAR - self.elapsed() * RAINBOW_HUE_PER_SECOND) % 360.0 + 360.0) % 360.0;
		let value = if is_light(background) { 0.7 } else { 1.0 };
		let channel = |n: f64| {
			let k = (n + hue / 60.0) % 6.0;
			255.0 * value * (1.0 - 0.55 * k.min(4.0 - k).min(1.0).max(0.0))
		};
		[channel(5.0), channel(3.0), channel(1.0)]
	}

	/// Color of character `index` of "Radius": the logo's colors flow through it.
	fn shimmer(&self, index: usize, colors: &RadiusColors) -> Rgb {
		let palette = [colors.blue, colors.teal, colors.yellow, colors.coral];
		let flow = index as f64 / SHIMMER_CHARS_PER_COLOR - self.elapsed() * SHIMMER_COLORS_PER_SECOND;
		let position = ((flow % palette.len() as f64) + palette.len() as f64) % palette.len() as f64;
		let band = position.floor() as usize;
		mix(
			palette[band % palette.len()],
			palette[(band + 1) % palette.len()],
			smooth(position - band as f64),
		)
	}

	fn hint(&self, width: usize, height: usize, alpha: f64, background: Rgb) -> Option<Label> {
		if alpha <= 0.0 {
			return None;
		}
		let key = format_key_text(
			&rusty_tui::keybindings::get_keybindings()
				.get_keys("tui.select.cancel")
				.into_iter()
				.next()
				.unwrap_or_else(|| "escape".to_string()),
			KeyTextFormatOptions::default(),
		);
		let muted = theme_rgb("muted", [128.0, 128.0, 128.0]);
		let dim = theme_rgb("dim", [128.0, 128.0, 128.0]);
		let result = centered_label(
			height as i64 - 2,
			width as i64,
			&[
				(key, mix(background, muted, alpha)),
				(" to return".to_string(), mix(background, dim, alpha)),
			],
		);
		if result.text.len() > width { None } else { Some(result) }
	}

	/// A sparse, deterministic starfield: one braille dot in about STAR_DENSITY of all cells.
	fn prepare_stars(&self, width: usize, height: usize) -> Vec<Option<Star>> {
		let mut stars: Vec<Option<Star>> = vec![None; width * height];
		let braille = braille_table();
		for index in 0..width * height {
			if hash(index as f64 * 3.0 + 0x51ed as f64) >= STAR_DENSITY {
				continue;
			}
			let random = |salt: f64| hash(index as f64 * 7.0 + salt * 0x9e37 as f64);
			let bit = DOT_BITS[(random(1.0) * 8.0).floor() as usize % 8];
			let tint = STAR_TINTS[(random(2.0) * STAR_TINTS.len() as f64).floor() as usize % STAR_TINTS.len()];
			stars[index] = Some(Star {
				glyph: braille[bit as usize].to_string(),
				tint,
				strength: 0.1 + random(3.0) * 0.12,
				phase: random(4.0) * PI * 2.0,
				speed: 0.4 + random(5.0) * 0.8,
			});
		}
		stars
	}

	fn prepare_cells(&self, width: usize, foreground: Rgb) -> Vec<Vec<ScreenCell>> {
		let mut cells = parse_screen(&self.screen, width, foreground, self.background);
		let height = self.host.terminal_rows().max(1);
		let columns = self.model.columns as f64;
		let rows = self.model.rows as f64;
		// The dust spreads out from where the model starts.
		let center_x = match self.model.origin {
			Some((column, _)) => column + columns / 2.0,
			None => width as f64 / 2.0,
		};
		let center_y = match self.model.origin {
			Some((_, row)) => row + rows / 4.0,
			None => height as f64 / 2.0,
		};
		let farthest = center_x
			.max(width as f64 - center_x)
			.hypot((center_y.max(height as f64 - center_y)) * 2.0)
			.max(1e-9);
		for row in 0..cells.len() {
			let line_len = cells[row].len();
			for column in 0..line_len {
				let cell_width = cells[row][column].width;
				let seed = hash(row as f64 * 65_537.0 + column as f64);
				if cell_width != 0 {
					let distance = (column as f64 - center_x).hypot((row as f64 - center_y) * 2.0) / farthest;
					cells[row][column].delay = FLY_START + distance * WAVE_SPREAD + seed * WAVE_JITTER;
				} else {
					let owner_delay = if column > 0 { cells[row][column - 1].delay } else { 0.0 };
					cells[row][column].delay = owner_delay;
				}
				cells[row][column].seed = row as f64 * 65_537.0 + column as f64;
				let owner_text = if cell_width == 0 && column > 0 {
					cells[row][column - 1].text.clone()
				} else {
					cells[row][column].text.clone()
				};
				cells[row][column].ink = glyph_ink(&owner_text, seed);
			}
		}
		// The 3D model replaces its half-block rendering on screen.
		if let Some((origin_column, origin_row)) = self.model.origin {
			let origin_column = origin_column as usize;
			let origin_row = origin_row as usize;
			let row_end = origin_row + self.model.rows.div_ceil(2);
			for row in origin_row..row_end {
				if row >= cells.len() {
					continue;
				}
				for column in origin_column..origin_column + self.model.columns {
					if column >= cells[row].len() {
						continue;
					}
					let cell = &mut cells[row][column];
					cell.text = " ".to_string();
					cell.width = 1;
					cell.ink = 0;
					cell.bg = None;
				}
			}
		}
		cells
	}

	fn pack(color: Rgb) -> u32 {
		((color[0].round() as u32) << 16) | ((color[1].round() as u32) << 8) | (color[2].round() as u32)
	}

	fn ansi(cache: &mut HashMap<u32, String>, key: u32, is_background: bool, mode: TerminalColorMode) -> String {
		let cache_key = key * 2 + u32::from(is_background);
		if let Some(value) = cache.get(&cache_key) {
			return value.clone();
		}
		let color = rgb_color(
			((key >> 16) & 255) as i32,
			((key >> 8) & 255) as i32,
			(key & 255) as i32,
		);
		let value = if is_background {
			background_ansi(color, mode)
		} else {
			foreground_ansi(color, mode)
		};
		cache.insert(cache_key, value.clone());
		value
	}
}

fn caption_dust() -> Vec<char> {
	DOT_BITS
		.iter()
		.flat_map(|&a| DOT_BITS.iter().map(move |&b| braille(a | b)))
		.collect()
}

impl Component for EasterEgg3dAnimation {
	fn render(&mut self, width: usize) -> Vec<String> {
		let height = self.host.terminal_rows().max(1);
		let foreground = self.foreground;
		let background = self.background;
		let now = Instant::now();
		self.shared.borrow_mut().last_render = now;
		if width as i64 != self.screen_width || height as i64 != self.screen_height {
			self.screen_width = width as i64;
			self.screen_height = height as i64;
			self.cells = self.prepare_cells(width, foreground);
			self.stars = self.prepare_stars(width, height);
		}

		// Dissolve time runs forward on entry and backward on exit, so the screen reassembles in reverse order.
		let dissolve_time: f64;
		// Captions stop where they were on exit and fade out.
		let caption_time: f64;
		let caption_fade: f64;
		let star_alpha: f64;
		let scene: Scene;
		let exit_data = self.exit.as_ref().map(|exit| {
			let rewind = matches!(exit.landing, ExitLanding::Rewind);
			(exit.time, rewind, exit.landing.clone())
		});
		if let Some((time, rewind, landing)) = exit_data {
			let progress = self.exit_progress();
			let arrival = clamp01(progress / 0.8);
			let settle = 1.0 - smooth(arrival);
			dissolve_time = time.min(DISSOLVE_END) * (1.0 - progress);
			caption_time = time;
			caption_fade = 1.0 - smooth(progress / 0.2);
			star_alpha = self.star_alpha(time) * (1.0 - smooth(progress / 0.3));
			let flight = self.fly_progress(time) * settle;
			if !rewind {
				let ExitLanding::Spin {
					yaw,
					target_yaw,
					offsets,
				} = landing
				else {
					unreachable!()
				};
				let mut pose = self.spin_pose(width, height, flight, time);
				pose.yaw = yaw + (target_yaw - yaw) * ease_out(arrival);
				pose.pitch *= settle;
				pose.roll *= settle;
				// Blocks are home well before the logo lands.
				let gather = 1.0 - smooth(progress / 0.5);
				let offsets: Vec<[f64; 3]> = offsets
					.iter()
					.map(|[x, y, z]| [x * gather, y * gather, z * gather])
					.collect();
				let boxes = match &self.model.motion {
					Motion::Puzzle(motion) => self.boxes(motion, &offsets),
					Motion::Radius(_) => Vec::new(),
				};
				scene = Scene {
					pose,
					boxes,
					prisms: Vec::new(),
				};
			} else {
				// The morph rewinds while the logo flies back, so it lands as the pi logo it started from.
				let rewind_time = time * (1.0 - smooth(progress / 0.75));
				match &self.model.motion {
					Motion::Radius(motion) => {
						scene = self.morph_scene(width, height, flight, rewind_time, motion);
					}
					Motion::Puzzle(_) => {
						let pose = self.spin_pose(width, height, flight, time);
						scene = Scene {
							pose,
							boxes: Vec::new(),
							prisms: Vec::new(),
						};
					}
				}
			}
		} else {
			let time = self.elapsed();
			dissolve_time = time;
			caption_time = time;
			caption_fade = 1.0;
			star_alpha = self.star_alpha(time);
			let flight = self.fly_progress(time);
			if matches!(&self.model.motion, Motion::Puzzle(_)) {
				let offsets = self.block_offsets(time);
				let pose = self.spin_pose(width, height, flight, time);
				let boxes = match &self.model.motion {
					Motion::Puzzle(motion) => self.boxes(motion, &offsets),
					Motion::Radius(_) => Vec::new(),
				};
				scene = Scene {
					pose,
					boxes,
					prisms: Vec::new(),
				};
			} else {
				scene = match &self.model.motion {
					Motion::Radius(motion) => self.morph_scene(width, height, flight, time, motion),
					Motion::Puzzle(_) => unreachable!(),
				};
			}
		}

		self.render_scene(
			width,
			height,
			dissolve_time,
			caption_time,
			caption_fade,
			star_alpha,
			scene,
			background,
		)
	}

	fn handle_input(&mut self, data: &str) {
		if self.keybindings.matches(data, "tui.select.cancel") || self.keybindings.matches(data, "app.clear") {
			self.close();
			// Enter, like a click, signs up where the easter egg offers it, and leaves elsewhere.
		} else if self.keybindings.matches(data, "tui.select.confirm") && !self.start_login() {
			self.close();
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if event.event_type == TuiMouseEventType::Click && !self.start_login() {
			self.close();
		}
		Some(TuiMouseEventResult {
			handled: true,
			render: Some(false),
			..Default::default()
		})
	}

	fn invalidate(&mut self) {
		self.screen_width = -1;
		self.screen_height = -1;
		self.ansi_cache.clear();
	}
}

impl EasterEgg3dAnimation {
	#[allow(clippy::too_many_arguments)]
	fn render_scene(
		&mut self,
		width: usize,
		height: usize,
		dissolve_time: f64,
		caption_time: f64,
		caption_fade: f64,
		star_alpha: f64,
		scene: Scene,
		background: Rgb,
	) -> Vec<String> {
		let halo_strength = if is_light(background) { LIGHT_HALO_STRENGTH } else { 0.0 };
		self.raster.render(
			width,
			height,
			scene.pose,
			&scene.boxes,
			&scene.prisms,
			background,
			halo_strength,
		);
		let background_fade = smooth(dissolve_time / BACKGROUND_FADE);
		let text_fade = smooth(dissolve_time / 0.6) * 0.3;
		// Once the screen has fully dissolved, the text layer is empty and can be skipped.
		let text_active = dissolve_time < DISSOLVE_END || background_fade < 1.0;
		let labels = match &self.model.motion {
			Motion::Puzzle(_) => {
				vec![self.hint(width, height, self.hint_alpha(caption_time) * caption_fade, background)]
			}
			Motion::Radius(motion) => {
				self.caption_labels(width, height, caption_time, caption_fade, background, motion)
			}
		};
		let frame = (dissolve_time * 14.0).floor();
		let now = self.elapsed();
		// Star brightness is quantized, so a row only changes when one of its stars steps to another level.
		let star_level = (star_alpha * STAR_ALPHA_LEVELS).round() / STAR_ALPHA_LEVELS;
		let foreground = self.foreground;
		let mode = theme().get_color_mode();
		let braille = braille_table();
		let dust_table = caption_dust();
		let _ = &dust_table;
		let mut lines: Vec<String> = Vec::with_capacity(height);
		let Self {
			raster,
			cells,
			stars,
			ansi_cache,
			..
		} = self;
		for row in 0..height {
			let row_cells = cells.get(row);
			let label = labels
				.iter()
				.filter_map(|label| label.as_ref())
				.find(|label| label.row == row as i64);
			let mut line = String::new();
			let mut current_fg: i64 = -1;
			let mut current_bg: i64 = -1;
			let mut column = 0usize;
			{
				let mut emit = |text: &str,
				                fg: Option<Rgb>,
				                bg: Option<Rgb>,
				                line: &mut String,
				                current_fg: &mut i64,
				                current_bg: &mut i64| {
					let fg_key = fg.map(|color| Self::pack(color) as i64).unwrap_or(-1);
					let bg_key = bg.map(|color| Self::pack(color) as i64).unwrap_or(-1);
					if fg_key != *current_fg && text != " " {
						let sequence = match fg {
							Some(_) => Self::ansi(ansi_cache, fg_key as u32, false, mode),
							None => "\x1b[39m".to_string(),
						};
						line.push_str(&sequence);
						*current_fg = fg_key;
					}
					if bg_key != *current_bg {
						let sequence = match bg {
							Some(_) => Self::ansi(ansi_cache, bg_key as u32, true, mode),
							None => "\x1b[49m".to_string(),
						};
						line.push_str(&sequence);
						*current_bg = bg_key;
					}
					line.push_str(text);
				};
				while column < width {
					let index = row * width + column;
					let cell = if text_active {
						row_cells.and_then(|row_cells| row_cells.get(column))
					} else {
						None
					};
					let cell_bg = halo_color(
						raster,
						index,
						cell.and_then(|cell| cell.bg)
							.filter(|_| background_fade < 1.0)
							.map(|bg| mix(bg, background, background_fade)),
						background,
					);
					if let Some(label) = label
						&& column as i64 >= label.start
						&& (column as i64) < label.start + label.text.len() as i64
					{
						let offset = (column as i64 - label.start) as usize;
						let text: String = label.text[offset].to_string();
						let fg = label.colors.get(offset).copied();
						emit(&text, fg, cell_bg, &mut line, &mut current_fg, &mut current_bg);
						column += 1;
						continue;
					}
					let dots = raster.bits.get(index).copied().unwrap_or(0);
					if dots != 0 {
						// Quantized so neighboring cells on one face usually share a color and its escape sequence.
						let step = LOGO_COLOR_STEP * raster.counts[index] as f64;
						let rgb = &raster.rgb;
						let color: Rgb = [
							(rgb[index * 3] as f64 / step).round() * LOGO_COLOR_STEP,
							(rgb[index * 3 + 1] as f64 / step).round() * LOGO_COLOR_STEP,
							(rgb[index * 3 + 2] as f64 / step).round() * LOGO_COLOR_STEP,
						];
						let text = braille[dots as usize].to_string();
						emit(&text, Some(color), cell_bg, &mut line, &mut current_fg, &mut current_bg);
						column += 1;
						continue;
					}
					let Some(cell) = cell else {
						match starfield(index, stars, foreground, background, now, star_level) {
							Some((text, fg)) => {
								emit(&text, Some(fg), cell_bg, &mut line, &mut current_fg, &mut current_bg)
							}
							None => emit(" ", None, cell_bg, &mut line, &mut current_fg, &mut current_bg),
						}
						column += 1;
						continue;
					};
					let dust_value = (dissolve_time - cell.delay) / DUST_DURATION;
					if dust_value < 0.0 && cell.width == 2 && raster.bits.get(index + 1).copied().unwrap_or(0) == 0 {
						emit(
							&cell.text,
							Some(mix(cell.fg, background, text_fade)),
							cell_bg,
							&mut line,
							&mut current_fg,
							&mut current_bg,
						);
						column += 2;
						continue;
					}
					if dust_value < 0.0 && cell.width == 1 {
						emit(
							&cell.text,
							Some(mix(cell.fg, background, text_fade)),
							cell_bg,
							&mut line,
							&mut current_fg,
							&mut current_bg,
						);
						column += 1;
						continue;
					}
					let dot_count = if dust_value < 0.0 {
						cell.ink
					} else {
						(cell.ink as f64 * (1.0 - clamp01(dust_value))).round() as i64
					};
					if dot_count <= 0 {
						match starfield(index, stars, foreground, background, now, star_level) {
							Some((text, fg)) => {
								emit(&text, Some(fg), cell_bg, &mut line, &mut current_fg, &mut current_bg)
							}
							None => emit(" ", None, cell_bg, &mut line, &mut current_fg, &mut current_bg),
						}
						column += 1;
						continue;
					}
					// Pick `dotCount` distinct dots; the choice changes a few times per second so the dust shimmers.
					let mut bits: u8 = 0;
					let mut placed = 0i64;
					let mut attempt = 0usize;
					while placed < dot_count && attempt < 32 {
						let bit = DOT_BITS
							[(hash(cell.seed * 7919.0 + frame * 131.0 + attempt as f64) * 8.0).floor() as usize % 8];
						attempt += 1;
						if bits & bit != 0 {
							continue;
						}
						bits |= bit;
						placed += 1;
					}
					let fade = text_fade + (1.0 - text_fade) * clamp01(dust_value).powf(0.8);
					let text = braille[bits as usize].to_string();
					emit(
						&text,
						Some(mix(cell.fg, background, fade)),
						cell_bg,
						&mut line,
						&mut current_fg,
						&mut current_bg,
					);
					column += 1;
				}
			}
			line.push_str("\x1b[0m");
			lines.push(line);
		}
		lines
	}
}

fn halo_color(raster: &BlockRaster, index: usize, base: Option<Rgb>, background: Rgb) -> Option<Rgb> {
	let amount = raster.halo_amount.get(index).copied().unwrap_or(0.0) as f64;
	if amount <= 0.0 {
		return base;
	}
	let color = &raster.halo_rgb;
	Some(mix(
		base.unwrap_or(background),
		[
			color[index * 3] as f64,
			color[index * 3 + 1] as f64,
			color[index * 3 + 2] as f64,
		],
		amount,
	))
}

fn starfield(
	index: usize,
	stars: &[Option<Star>],
	foreground: Rgb,
	background: Rgb,
	now: f64,
	star_level: f64,
) -> Option<(String, Rgb)> {
	if star_level <= 0.0 {
		return None;
	}
	let star = stars.get(index)?.as_ref()?;
	let flicker =
		((0.5 + 0.5 * (now * star.speed + star.phase).sin()) * STAR_FLICKER_LEVELS).round() / STAR_FLICKER_LEVELS;
	Some((
		star.glyph.clone(),
		mix(
			background,
			mix(foreground, star.tint, 0.5),
			star.strength * (0.7 + 0.3 * flicker) * star_level,
		),
	))
}
