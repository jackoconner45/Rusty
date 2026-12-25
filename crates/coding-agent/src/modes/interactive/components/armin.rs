//! Port of `packages/coding-agent/src/modes/interactive/components/armin.ts`.
//!
//! Armin says hi! A fun easter egg with animated XBM art.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use rusty_tui::tui::Component;

use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;

/// XBM image: 31x36 pixels, LSB first, 1 = background, 0 = foreground.
pub const ARMIN_WIDTH: usize = 31;
pub const ARMIN_HEIGHT: usize = 36;
const WIDTH: usize = ARMIN_WIDTH;
const HEIGHT: usize = ARMIN_HEIGHT;
const BITS: [u8; 144] = [
	0xff, 0xff, 0xff, 0x7f, 0xff, 0xf0, 0xff, 0x7f, 0xff, 0xed, 0xff, 0x7f, 0xff, 0xdb, 0xff, 0x7f, 0xff, 0xb7, 0xff,
	0x7f, 0xff, 0x77, 0xfe, 0x7f, 0x3f, 0xf8, 0xfe, 0x7f, 0xdf, 0xff, 0xfe, 0x7f, 0xdf, 0x3f, 0xfc, 0x7f, 0x9f, 0xc3,
	0xfb, 0x7f, 0x6f, 0xfc, 0xf4, 0x7f, 0xf7, 0x0f, 0xf7, 0x7f, 0xf7, 0xff, 0xf7, 0x7f, 0xf7, 0xff, 0xe3, 0x7f, 0xf7,
	0x07, 0xe8, 0x7f, 0xef, 0xf8, 0x67, 0x70, 0x0f, 0xff, 0xbb, 0x6f, 0xf1, 0x00, 0xd0, 0x5b, 0xfd, 0x3f, 0xec, 0x53,
	0xc1, 0xff, 0xef, 0x57, 0x9f, 0xfd, 0xee, 0x5f, 0x9f, 0xfc, 0xae, 0x5f, 0x1f, 0x78, 0xac, 0x5f, 0x3f, 0x00, 0x50,
	0x6c, 0x7f, 0x00, 0xdc, 0x77, 0xff, 0xc0, 0x3f, 0x78, 0xff, 0x01, 0xf8, 0x7f, 0xff, 0x03, 0x9c, 0x78, 0xff, 0x07,
	0x8c, 0x7c, 0xff, 0x0f, 0xce, 0x78, 0xff, 0xff, 0xcf, 0x7f, 0xff, 0xff, 0xcf, 0x78, 0xff, 0xff, 0xdf, 0x78, 0xff,
	0xff, 0xdf, 0x7d, 0xff, 0xff, 0x3f, 0x7e, 0xff, 0xff, 0xff, 0x7f,
];

const BYTES_PER_ROW: usize = WIDTH.div_ceil(8);
const DISPLAY_HEIGHT: usize = HEIGHT.div_ceil(2); // Half-block rendering

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
	Typewriter,
	Scanline,
	Rain,
	Fade,
	Crt,
	Glitch,
	Dissolve,
}

const EFFECTS: [Effect; 7] = [
	Effect::Typewriter,
	Effect::Scanline,
	Effect::Rain,
	Effect::Fade,
	Effect::Crt,
	Effect::Glitch,
	Effect::Dissolve,
];

/// Pixel at `(x, y)`: true = foreground, false = background.
pub fn is_armin_pixel(x: usize, y: usize) -> bool {
	if y >= HEIGHT || x >= WIDTH {
		return false;
	}
	let byte_index = y * BYTES_PER_ROW + x / 8;
	let bit_index = x % 8;
	(BITS[byte_index] >> bit_index) & 1 == 0
}

/// Character for a cell (2 vertical pixels packed).
fn get_char(x: usize, row: usize) -> char {
	let upper = is_armin_pixel(x, row * 2);
	let lower = is_armin_pixel(x, row * 2 + 1);
	if upper && lower {
		'█'
	} else if upper {
		'▀'
	} else if lower {
		'▄'
	} else {
		' '
	}
}

fn build_final_grid() -> Vec<Vec<char>> {
	let mut grid = Vec::with_capacity(DISPLAY_HEIGHT);
	for row in 0..DISPLAY_HEIGHT {
		let mut line = Vec::with_capacity(WIDTH);
		for x in 0..WIDTH {
			line.push(get_char(x, row));
		}
		grid.push(line);
	}
	grid
}

fn create_empty_grid() -> Vec<Vec<char>> {
	vec![vec![' '; WIDTH]; DISPLAY_HEIGHT]
}

enum EffectState {
	Typewriter { pos: usize },
	Scanline { row: usize },
	Rain { drops: Vec<RainDrop> },
	Fade { positions: Vec<(usize, usize)>, idx: usize },
	Crt { expansion: usize },
	Glitch { phase: usize, glitch_frames: usize },
	Dissolve { positions: Vec<(usize, usize)>, idx: usize },
}

struct RainDrop {
	y: f64,
	settled: usize,
}

fn random_unit() -> f64 {
	rand::random::<f64>()
}

fn shuffle_positions() -> Vec<(usize, usize)> {
	let mut positions = Vec::with_capacity(DISPLAY_HEIGHT * WIDTH);
	for row in 0..DISPLAY_HEIGHT {
		for x in 0..WIDTH {
			positions.push((row, x));
		}
	}
	for i in (1..positions.len()).rev() {
		let j = (random_unit() * (i + 1) as f64).floor() as usize;
		positions.swap(i, j);
	}
	positions
}

struct ArminState {
	effect: Effect,
	final_grid: Vec<Vec<char>>,
	current_grid: Vec<Vec<char>>,
	effect_state: EffectState,
	grid_version: u64,
	cached_version: u64,
	cached_width: usize,
	cached_lines: Vec<String>,
}

impl ArminState {
	fn new() -> Self {
		let effect = EFFECTS[(random_unit() * EFFECTS.len() as f64).floor() as usize];
		let final_grid = build_final_grid();
		let mut current_grid = create_empty_grid();
		let effect_state = match effect {
			Effect::Typewriter => EffectState::Typewriter { pos: 0 },
			Effect::Scanline => EffectState::Scanline { row: 0 },
			Effect::Rain => EffectState::Rain {
				drops: (0..WIDTH)
					.map(|_| RainDrop {
						y: -(random_unit() * DISPLAY_HEIGHT as f64 * 2.0).floor(),
						settled: 0,
					})
					.collect(),
			},
			Effect::Fade => EffectState::Fade {
				positions: shuffle_positions(),
				idx: 0,
			},
			Effect::Crt => EffectState::Crt { expansion: 0 },
			Effect::Glitch => EffectState::Glitch {
				phase: 0,
				glitch_frames: 8,
			},
			Effect::Dissolve => {
				let chars = [' ', '░', '▒', '▓', '█', '▀', '▄'];
				current_grid = (0..DISPLAY_HEIGHT)
					.map(|_| {
						(0..WIDTH)
							.map(|_| chars[(random_unit() * chars.len() as f64).floor() as usize])
							.collect()
					})
					.collect();
				EffectState::Dissolve {
					positions: shuffle_positions(),
					idx: 0,
				}
			}
		};
		Self {
			effect,
			final_grid,
			current_grid,
			effect_state,
			grid_version: 0,
			cached_version: u64::MAX,
			cached_width: 0,
			cached_lines: Vec::new(),
		}
	}

	/// Advance the effect one frame; returns true when finished.
	fn tick_effect(&mut self) -> bool {
		match self.effect {
			Effect::Typewriter => {
				let EffectState::Typewriter { pos } = &mut self.effect_state else {
					return true;
				};
				let pixels_per_frame = 3;
				for _ in 0..pixels_per_frame {
					let row = *pos / WIDTH;
					let x = *pos % WIDTH;
					if row >= DISPLAY_HEIGHT {
						return true;
					}
					self.current_grid[row][x] = self.final_grid[row][x];
					*pos += 1;
				}
				false
			}
			Effect::Scanline => {
				let EffectState::Scanline { row } = &mut self.effect_state else {
					return true;
				};
				if *row >= DISPLAY_HEIGHT {
					return true;
				}
				for x in 0..WIDTH {
					self.current_grid[*row][x] = self.final_grid[*row][x];
				}
				*row += 1;
				false
			}
			Effect::Rain => {
				let EffectState::Rain { drops } = &mut self.effect_state else {
					return true;
				};
				let mut all_settled = true;
				self.current_grid = create_empty_grid();
				for (x, drop) in drops.iter_mut().enumerate() {
					for row in (0..DISPLAY_HEIGHT.saturating_sub(drop.settled)).rev() {
						if row < DISPLAY_HEIGHT {
							self.current_grid[row][x] = self.final_grid[row][x];
						}
					}
					if drop.settled >= DISPLAY_HEIGHT {
						continue;
					}
					all_settled = false;
					let mut target_row: isize = -1;
					let start_row = (DISPLAY_HEIGHT - 1).saturating_sub(drop.settled);
					for row in (0..=start_row).rev() {
						if self.final_grid[row][x] != ' ' {
							target_row = row as isize;
							break;
						}
					}
					drop.y += 1.0;
					if drop.y >= 0.0 && (drop.y as isize) < DISPLAY_HEIGHT as isize {
						if target_row >= 0 && drop.y as isize >= target_row {
							drop.settled = DISPLAY_HEIGHT - target_row as usize;
							drop.y = -(random_unit() * 5.0).floor() - 1.0;
						} else {
							self.current_grid[drop.y as usize][x] = '▓';
						}
					}
				}
				all_settled
			}
			Effect::Fade => {
				let EffectState::Fade { positions, idx } = &mut self.effect_state else {
					return true;
				};
				let pixels_per_frame = 15;
				for _ in 0..pixels_per_frame {
					if *idx >= positions.len() {
						return true;
					}
					let (row, x) = positions[*idx];
					self.current_grid[row][x] = self.final_grid[row][x];
					*idx += 1;
				}
				false
			}
			Effect::Crt => {
				let EffectState::Crt { expansion } = &mut self.effect_state else {
					return true;
				};
				let mid_row = DISPLAY_HEIGHT / 2;
				self.current_grid = create_empty_grid();
				let top = mid_row.saturating_sub(*expansion);
				let bottom = (mid_row + *expansion).min(DISPLAY_HEIGHT.saturating_sub(1));
				for row in top..=bottom {
					for x in 0..WIDTH {
						self.current_grid[row][x] = self.final_grid[row][x];
					}
				}
				*expansion += 1;
				*expansion > DISPLAY_HEIGHT
			}
			Effect::Glitch => {
				let EffectState::Glitch { phase, glitch_frames } = &mut self.effect_state else {
					return true;
				};
				if *phase < *glitch_frames {
					let mut next = Vec::with_capacity(DISPLAY_HEIGHT);
					for row in &self.final_grid {
						let offset = (random_unit() * 7.0).floor() as isize - 3;
						let mut glitch_row = row.clone();
						if random_unit() < 0.3 {
							let len = glitch_row.len();
							let shift = offset.rem_euclid(len as isize) as usize;
							glitch_row.rotate_left(shift);
							glitch_row.truncate(WIDTH);
							next.push(glitch_row);
							continue;
						}
						if random_unit() < 0.2 {
							let swap_row = (random_unit() * DISPLAY_HEIGHT as f64).floor() as usize;
							next.push(self.final_grid[swap_row].clone());
							continue;
						}
						next.push(glitch_row);
					}
					self.current_grid = next;
					*phase += 1;
					return false;
				}
				self.current_grid = self.final_grid.clone();
				true
			}
			Effect::Dissolve => {
				let EffectState::Dissolve { positions, idx } = &mut self.effect_state else {
					return true;
				};
				let pixels_per_frame = 20;
				for _ in 0..pixels_per_frame {
					if *idx >= positions.len() {
						return true;
					}
					let (row, x) = positions[*idx];
					self.current_grid[row][x] = self.final_grid[row][x];
					*idx += 1;
				}
				false
			}
		}
	}

	fn render_lines(&mut self, width: usize) -> Vec<String> {
		if width == self.cached_width && self.cached_version == self.grid_version {
			return self.cached_lines.clone();
		}
		let padding = 1;
		let available_width = width.saturating_sub(padding);
		let th = theme();
		let mut lines: Vec<String> = self
			.current_grid
			.iter()
			.map(|row| {
				let clipped: String = row.iter().take(available_width).collect();
				let clipped_width = rusty_tui::utils::visible_width(&clipped);
				let pad_right = width.saturating_sub(padding + clipped_width);
				format!(" {}{}", th.fg("accent", &clipped), " ".repeat(pad_right))
			})
			.collect();
		let message = "ARMIN SAYS HI";
		let msg_pad_right = width.saturating_sub(padding + message.chars().count());
		lines.push(format!(" {}{}", th.fg("accent", message), " ".repeat(msg_pad_right)));
		self.cached_width = width;
		self.cached_version = self.grid_version;
		self.cached_lines = lines.clone();
		lines
	}
}

pub struct ArminComponent {
	state: Rc<RefCell<ArminState>>,
	ui: Rc<dyn TuiHost>,
	interval_id: Rc<Cell<Option<u64>>>,
}

impl ArminComponent {
	pub fn new(ui: Rc<dyn TuiHost>) -> Self {
		let state = Rc::new(RefCell::new(ArminState::new()));
		let interval_id: Rc<Cell<Option<u64>>> = Rc::new(Cell::new(None));
		let fps = if state.borrow().effect == Effect::Glitch {
			60
		} else {
			30
		};
		let interval_ms = (1000.0 / fps as f64) as u64;
		let weak: Weak<RefCell<ArminState>> = Rc::downgrade(&state);
		let callback_ui = Rc::clone(&ui);
		let callback_id = Rc::clone(&interval_id);
		let id = ui.set_interval(
			interval_ms,
			Box::new(move || {
				let Some(state) = weak.upgrade() else {
					return;
				};
				let done = state.borrow_mut().tick_effect();
				state.borrow_mut().grid_version += 1;
				callback_ui.request_render();
				if done && let Some(id) = callback_id.take() {
					callback_ui.clear_interval(id);
				}
			}),
		);
		interval_id.set(id);
		Self { state, ui, interval_id }
	}

	pub fn dispose(&mut self) {
		if let Some(id) = self.interval_id.take() {
			self.ui.clear_interval(id);
		}
	}
}

impl Drop for ArminComponent {
	fn drop(&mut self) {
		if let Some(id) = self.interval_id.take() {
			self.ui.clear_interval(id);
		}
	}
}

impl Component for ArminComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.state.borrow_mut().render_lines(width)
	}

	fn invalidate(&mut self) {
		self.state.borrow_mut().cached_width = 0;
	}
}
