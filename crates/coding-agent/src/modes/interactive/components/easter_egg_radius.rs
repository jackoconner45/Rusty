//! Port of `packages/coding-agent/src/modes/interactive/components/easter-egg-radius.ts`.
//!
//! The Pi → Radius morph for the 3D easter egg (see `easter_egg_3d.rs`): ten blocks rearrange into
//! the Radius logo while the camera holds still. Also times the captions below the finished logo.

use std::sync::LazyLock;

use super::easter_egg_3d::{Prism, Rgb};

/// The pi logo's three colors and the swoop's turquoise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadiusColors {
	pub coral: Rgb,
	pub blue: Rgb,
	pub yellow: Rgb,
	pub teal: Rgb,
}

/// The morph at one time: its blocks as prisms in model space, and the view's tilt.
#[derive(Clone, Debug, PartialEq)]
pub struct RadiusFrame {
	pub prisms: Vec<Prism>,
	pub yaw: f64,
	pub pitch: f64,
}

const LENS_START: f64 = 1.0;
const LENS_END: f64 = 2.6;
const MOVE_START: f64 = 2.8;
const MOVE_END: f64 = 7.4;
const SWOOP_SHAPE_START: f64 = 7.4;
const SWOOP_SHAPE_END: f64 = 8.0;
const SWOOP_SWEEP_START: f64 = 8.0;
const SWOOP_SWEEP_END: f64 = 9.2;
const LEG_TURN_START: f64 = 9.2;
const LEG_TURN_END: f64 = 9.8;
const LEG_GROW_START: f64 = 9.8;
const LEG_GROW_END: f64 = 10.5;
const LENS_BACK_START: f64 = 10.3;
const LENS_BACK_END: f64 = 11.4;
const PACE: f64 = 1.45;
const RUSH: f64 = 1.61;
const RUSH_START: f64 = LENS_END;
const RUSH_END: f64 = LEG_GROW_END;
const RUSH_END_PACED: f64 = RUSH_START + (RUSH_END - RUSH_START) / RUSH;

/// Seconds from the easter egg's start until the morph has finished on the Radius logo.
pub const RADIUS_DURATION: f64 = (RUSH_END_PACED + LENS_BACK_END - RUSH_END) / PACE;

/// A line of text over the morph at one time.
#[derive(Clone, Debug, PartialEq)]
pub enum RadiusCaption {
	Title { reveal: f64, alpha: f64 },
	SignUp { reveal: f64, alpha: f64 },
	Hint { reveal: f64, alpha: f64 },
	Feature { text: String, reveal: f64, alpha: f64 },
}

/// What Radius adds. The captions show one at a time, in this order, then repeat.
pub const RADIUS_FEATURES: &[&str] = &[
	"Curated frontier and open models, language, image and decision models, from hand-picked providers",
	"Memberships from $15, with $1 of free usage for every $5 spent",
	"Web search built in",
	"Virtual models and routing rules, set up from inside Pi",
	"Budgets for people, teams and agents",
	"Usage analytics",
	"Rules that trim context, so you pay for less",
	"Share artifacts with your team",
	"One account for your whole team",
];

/// Text in the features that the easter egg draws in rainbow colors.
pub const RADIUS_RAINBOW: &str = "free usage";

const TITLE_START: f64 = RADIUS_DURATION - 1.1;
const TITLE_REVEAL: f64 = 0.8;
const FEATURES_START: f64 = TITLE_START + 0.9;
const FEATURES_REVEAL: f64 = 0.8;
const FEATURES_FADE: f64 = 0.5;
const SIGN_UP_START: f64 = FEATURES_START + 1.0;
const SIGN_UP_REVEAL: f64 = 0.6;
const HINT_START: f64 = SIGN_UP_START + 0.8;
const HINT_FADE: f64 = 0.5;

fn feature_periods() -> Vec<f64> {
	RADIUS_FEATURES
		.iter()
		.map(|text| FEATURES_REVEAL + 1.0 + text.chars().count() as f64 / 15.0 + FEATURES_FADE)
		.collect()
}

/// The captions at `time` seconds since the easter egg started. `sign_up` adds the sign-up offer.
pub fn radius_captions(time: f64, sign_up: bool) -> Vec<RadiusCaption> {
	let mut captions = Vec::new();
	let decode = |captions: &mut Vec<RadiusCaption>, title: bool, start: f64, reveal: f64| {
		if time > start {
			let reveal = ((time - start) / reveal).min(1.0);
			captions.push(if title {
				RadiusCaption::Title { reveal, alpha: 1.0 }
			} else {
				RadiusCaption::SignUp { reveal, alpha: 1.0 }
			});
		}
	};
	decode(&mut captions, true, TITLE_START, TITLE_REVEAL);
	if time > FEATURES_START {
		let periods = feature_periods();
		let cycle: f64 = periods.iter().sum();
		let mut phase = (time - FEATURES_START) % cycle;
		let mut index = 0usize;
		while index < periods.len() - 1 && phase >= periods[index] {
			phase -= periods[index];
			index += 1;
		}
		captions.push(RadiusCaption::Feature {
			text: RADIUS_FEATURES[index].to_string(),
			reveal: (phase / FEATURES_REVEAL).min(1.0),
			alpha: ((periods[index] - phase) / FEATURES_FADE).min(1.0),
		});
	}
	if sign_up {
		decode(&mut captions, false, SIGN_UP_START, SIGN_UP_REVEAL);
	}
	if time > HINT_START {
		captions.push(RadiusCaption::Hint {
			reveal: 1.0,
			alpha: ((time - HINT_START) / HINT_FADE).min(1.0),
		});
	}
	captions
}

/// The morph at `time` seconds since the easter egg started.
pub fn radius_frame(time: f64, colors: &RadiusColors) -> RadiusFrame {
	let story = story_time(time);
	let lens = in_out(span(story, LENS_START, LENS_END)) * (1.0 - in_out(span(story, LENS_BACK_START, LENS_BACK_END)));
	let movement = sine(span(story, MOVE_START, MOVE_END));
	let blocks = &*BLOCKS;
	let mut prisms = Vec::new();
	let mut add = |outline: &[[f64; 2]], position: [f64; 3], color: Rgb| {
		prisms.push(Prism {
			outline: outline
				.iter()
				.map(|[px, py]| [px + position[0] - 2.0, py + position[1] - 2.0])
				.collect(),
			z: position[2],
			color,
		});
	};
	let blue = blocks.place_at(blocks.swoop, movement);
	let yellow = blocks.place_at(blocks.blend, movement);
	// Blue comes from the left and yellow from the right; they overlap once less than a cell apart.
	let overlap = yellow[0] - blue[0] < 1.0;
	for index in 0..blocks.list.len() {
		let block = &blocks.list[index];
		if index == blocks.covered && movement >= 0.97 {
			continue;
		}
		if index == blocks.blend && overlap {
			continue;
		}
		if index == blocks.swoop && overlap && movement < 1.0 {
			let band = |left: f64, right: f64| -> Vec<[f64; 2]> {
				vec![
					[left, blue[1] - 0.5],
					[right, blue[1] - 0.5],
					[right, blue[1] + 0.5],
					[left, blue[1] + 0.5],
				]
			};
			let height = [0.0, 0.0, blue[2]];
			add(&band(blue[0] - 0.5, yellow[0] - 0.5), height, colors.blue);
			add(&band(yellow[0] - 0.5, blue[0] + 0.5), height, colors.teal);
			add(&band(blue[0] + 0.5, yellow[0] + 0.5), height, colors.yellow);
			continue;
		}
		let color = match block.color {
			BlockColor::Coral => colors.coral,
			BlockColor::Blue => {
				if index == blocks.swoop && movement >= 1.0 {
					colors.teal
				} else {
					colors.blue
				}
			}
			BlockColor::Yellow => colors.yellow,
		};
		let outline = blocks.outline(index, story);
		let position = blocks.place_at(index, movement);
		add(&outline, position, color);
	}
	RadiusFrame {
		prisms,
		yaw: -0.5 * lens,
		pitch: 0.62 * lens,
	}
}

fn story_time(time: f64) -> f64 {
	let paced = time * PACE;
	if paced <= RUSH_START {
		return paced;
	}
	if paced <= RUSH_END_PACED {
		return RUSH_START + (paced - RUSH_START) * RUSH;
	}
	RUSH_END + paced - RUSH_END_PACED
}

type Point = [f64; 2];
type Vec3 = [f64; 3];

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockColor {
	Coral,
	Blue,
	Yellow,
}

#[derive(Clone)]
struct Block {
	color: BlockColor,
	/// Centers of the block's cell before and after the move.
	from: Point,
	to: Point,
	/// Height of the arc the block moves on, toward the camera.
	lift: f64,
}

struct Blocks {
	list: Vec<Block>,
	covered: usize,
	swoop: usize,
	blend: usize,
	leg: usize,
}

/// Outlines have SIDE points per side, so a square can morph point by point into the swoop and the leg.
const SIDE: usize = 12;
/// The swoop is a quarter of the ring around (1, 1) between radii 1.5 and 2.5.
const RING_X: f64 = 1.0;
const RING_Y: f64 = 1.0;
const RING_INNER: f64 = 1.5;
const RING_OUTER: f64 = 2.5;
/// Before it sweeps, the swoop is a wedge one cell long, measured along the ring's middle.
const SEED_ANGLE: f64 = 1.0 / ((RING_INNER + RING_OUTER) / 2.0);

fn on_ring(radius: f64, angle: f64) -> Point {
	[RING_X + angle.cos() * radius, RING_Y + angle.sin() * radius]
}

/// Where the coral, blue and yellow blocks meet: the middle of that wedge, so the turquoise block bends in place.
fn meet() -> Point {
	on_ring((RING_INNER + RING_OUTER) / 2.0, SEED_ANGLE / 2.0)
}

fn block(color: BlockColor, from: Point, to: Point) -> Block {
	Block {
		color,
		from,
		to,
		lift: 0.5 + 0.55 * (to[0] - from[0]).hypot(to[1] - from[1]),
	}
}

fn build_blocks() -> Blocks {
	let meet = meet();
	let covered = Block {
		color: BlockColor::Coral,
		from: [2.5, 1.5],
		to: meet,
		lift: 0.0,
	};
	let swoop = Block {
		color: BlockColor::Blue,
		from: [1.5, 2.5],
		to: meet,
		lift: 0.5 + 0.55 * std::f64::consts::SQRT_2,
	};
	let blend = Block {
		color: BlockColor::Yellow,
		from: [3.5, 2.5],
		to: swoop.to,
		lift: swoop.lift,
	};
	let leg = block(BlockColor::Yellow, [3.5, 3.5], [3.5, 3.5]);
	let mut list = vec![
		block(BlockColor::Blue, [0.5, 1.5], [0.5, 1.5]),
		block(BlockColor::Blue, [0.5, 2.5], [0.5, 2.5]),
		block(BlockColor::Blue, [0.5, 3.5], [0.5, 3.5]),
		block(BlockColor::Coral, [0.5, 0.5], [1.5, 0.5]),
		block(BlockColor::Coral, [1.5, 0.5], [2.5, 0.5]),
		block(BlockColor::Coral, [2.5, 0.5], [3.5, 0.5]),
	];
	let covered_index = list.len();
	list.push(covered);
	let swoop_index = list.len();
	list.push(swoop);
	let blend_index = list.len();
	list.push(blend);
	let leg_index = list.len();
	list.push(leg);
	Blocks {
		list,
		covered: covered_index,
		swoop: swoop_index,
		blend: blend_index,
		leg: leg_index,
	}
}

static BLOCKS: LazyLock<Blocks> = LazyLock::new(build_blocks);

impl Blocks {
	fn place_at(&self, index: usize, u: f64) -> Vec3 {
		// A block's center at move progress `u`: a cubic arc that rises toward the camera.
		let block = &self.list[index];
		let v = 1.0 - u;
		let along = u * u * (3.0 - 2.0 * u);
		[
			block.from[0] + (block.to[0] - block.from[0]) * along,
			block.from[1] + (block.to[1] - block.from[1]) * along,
			3.0 * v * u * block.lift,
		]
	}

	/// A block's outline relative to its center: a square, or on its way to the swoop or the leg.
	fn outline(&self, index: usize, story: f64) -> Vec<Point> {
		let block = &self.list[index];
		if index == self.swoop {
			let sweep = sine(span(story, SWOOP_SWEEP_START, SWOOP_SWEEP_END));
			if sweep > 0.0 {
				return relative(
					&wedge(SEED_ANGLE + (std::f64::consts::FRAC_PI_2 - SEED_ANGLE) * sweep),
					meet(),
				);
			}
			return morph(
				&SQUARE,
				&relative(&wedge(SEED_ANGLE), meet()),
				in_out(span(story, SWOOP_SHAPE_START, SWOOP_SHAPE_END)),
			);
		}
		if index == self.leg {
			let grow = in_out(span(story, LEG_GROW_START, LEG_GROW_END));
			if grow > 0.0 {
				return morph(&relative(&LEG_FOOT, block.to), &relative(&LEG, block.to), grow);
			}
			// The square turns 45 degrees while its center moves onto the foot's.
			let turn = in_out(span(story, LEG_TURN_START, LEG_TURN_END));
			let [cx, cy] = foot_center();
			let angle = turn * std::f64::consts::PI / 4.0;
			let (cos, sin) = (angle.cos(), angle.sin());
			return SQUARE
				.iter()
				.map(|[x, y]| [x * cos - y * sin + cx * turn, x * sin + y * cos + cy * turn])
				.collect();
		}
		SQUARE.to_vec()
	}
}

fn line(a: Point, b: Point) -> Vec<Point> {
	(0..SIDE)
		.map(|i| {
			let t = i as f64 / SIDE as f64;
			[a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
		})
		.collect()
}

fn arc(radius: f64, from: f64, to: f64) -> Vec<Point> {
	(0..SIDE)
		.map(|i| {
			let t = i as f64 / SIDE as f64;
			on_ring(radius, from + (to - from) * t)
		})
		.collect()
}

/// The ring from angle 0 to `to`, starting at its edge at angle 0, as a square starts at its top-left corner.
fn wedge(to_angle: f64) -> Vec<Point> {
	let mut points = Vec::new();
	points.extend(line(on_ring(RING_INNER, 0.0), on_ring(RING_OUTER, 0.0)));
	points.extend(arc(RING_OUTER, 0.0, to_angle));
	points.extend(line(on_ring(RING_OUTER, to_angle), on_ring(RING_INNER, to_angle)));
	points.extend(arc(RING_INNER, to_angle, 0.0));
	points
}

fn square() -> Vec<Point> {
	let mut points = Vec::new();
	points.extend(line([-0.5, -0.5], [0.5, -0.5]));
	points.extend(line([0.5, -0.5], [0.5, 0.5]));
	points.extend(line([0.5, 0.5], [-0.5, 0.5]));
	points.extend(line([-0.5, 0.5], [-0.5, -0.5]));
	points
}

static SQUARE: LazyLock<Vec<Point>> = LazyLock::new(square);

// Corners of the Radius logo's leg, from its SVG (560 units, 140 per cell). Its inner end follows the ring's outside.
fn svg(x: f64, y: f64) -> Point {
	[x / 140.0, y / 140.0]
}

static LEG_TOP: LazyLock<Point> = LazyLock::new(|| svg(432.014, 333.019));
static LEG_RIGHT: LazyLock<Point> = LazyLock::new(|| svg(560.0, 461.005));
static LEG_BOTTOM: LazyLock<Point> = LazyLock::new(|| svg(461.005, 560.0));
static LEG_LEFT: LazyLock<Point> = LazyLock::new(|| svg(333.019, 432.014));

fn angle_of(point: Point) -> f64 {
	(point[1] - RING_Y).atan2(point[0] - RING_X)
}

fn leg() -> Vec<Point> {
	let mut points = Vec::new();
	points.extend(line(*LEG_TOP, *LEG_RIGHT));
	points.extend(line(*LEG_RIGHT, *LEG_BOTTOM));
	points.extend(line(*LEG_BOTTOM, *LEG_LEFT));
	points.extend(arc(RING_OUTER, angle_of(*LEG_LEFT), angle_of(*LEG_TOP)));
	points
}

/// The leg's outer end, one cell turned 45 degrees: what the last yellow block becomes before it stretches.
fn leg_foot() -> Vec<Point> {
	let back = std::f64::consts::FRAC_1_SQRT_2;
	let top = [LEG_RIGHT[0] - back, LEG_RIGHT[1] - back];
	let left = [LEG_BOTTOM[0] - back, LEG_BOTTOM[1] - back];
	let mut points = Vec::new();
	points.extend(line(top, *LEG_RIGHT));
	points.extend(line(*LEG_RIGHT, *LEG_BOTTOM));
	points.extend(line(*LEG_BOTTOM, left));
	points.extend(line(left, top));
	points
}

static LEG: LazyLock<Vec<Point>> = LazyLock::new(leg);
static LEG_FOOT: LazyLock<Vec<Point>> = LazyLock::new(leg_foot);

/// The foot's center relative to the last yellow block's center.
fn foot_center() -> Point {
	centroid(&relative(&LEG_FOOT, [3.5, 3.5]))
}

fn relative(points: &[Point], origin: Point) -> Vec<Point> {
	points.iter().map(|[px, py]| [px - origin[0], py - origin[1]]).collect()
}

fn morph(from: &[Point], to: &[Point], amount: f64) -> Vec<Point> {
	from.iter()
		.enumerate()
		.map(|(i, [x, y])| {
			let target = to.get(i).copied().unwrap_or([0.0, 0.0]);
			[x + (target[0] - x) * amount, y + (target[1] - y) * amount]
		})
		.collect()
}

fn centroid(points: &[Point]) -> Point {
	let mut x = 0.0;
	let mut y = 0.0;
	for [px, py] in points {
		x += px;
		y += py;
	}
	let count = points.len().max(1) as f64;
	[x / count, y / count]
}

fn span(time: f64, start: f64, end: f64) -> f64 {
	((time - start) / (end - start)).clamp(0.0, 1.0)
}

fn in_out(u: f64) -> f64 {
	if u < 0.5 {
		4.0 * u * u * u
	} else {
		1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
	}
}

fn sine(u: f64) -> f64 {
	(1.0 - (std::f64::consts::PI * u).cos()) / 2.0
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn radius_clock_and_captions() {
		assert!(radius_captions(0.0, true).is_empty());
		let late = radius_captions(RADIUS_DURATION + 3.0, true);
		assert!(
			late.iter()
				.any(|caption| matches!(caption, RadiusCaption::Title { .. }))
		);
		assert!(late.iter().any(|caption| matches!(caption, RadiusCaption::Hint { .. })));
	}

	#[test]
	fn radius_frame_has_ten_blocks_at_start() {
		let colors = RadiusColors {
			coral: [228.0, 138.0, 122.0],
			blue: [79.0, 142.0, 179.0],
			yellow: [234.0, 182.0, 93.0],
			teal: [120.0, 190.0, 196.0],
		};
		let frame = radius_frame(0.0, &colors);
		assert_eq!(frame.prisms.len(), 10);
	}
}
