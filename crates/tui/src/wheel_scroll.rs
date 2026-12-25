//! Port of `packages/tui/src/wheel-scroll.ts`.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelScrollLines {
	Auto,
	Fixed(f64),
}

const BURST_GAP_MS: f64 = 5.0;
const GESTURE_GAP_MS: f64 = 200.0;
const REFERENCE_GAP_MS: f64 = 100.0;
const MAX_AUTO_LINES: f64 = 6.0;

fn terminal_accelerates_wheel() -> bool {
	let has = |name: &str| std::env::var_os(name).map(|v| !v.is_empty()).unwrap_or(false);
	std::env::consts::OS == "macos" && !has("SSH_CONNECTION") && !has("SSH_CLIENT") && !has("SSH_TTY")
}

pub struct WheelScrollAccelerator {
	lines: WheelScrollLines,
	accelerate: bool,
	last_time: f64,
	last_direction: i32,
	average_gap: Option<f64>,
	carry: f64,
}

impl WheelScrollAccelerator {
	pub fn new(lines: WheelScrollLines) -> Self {
		let accelerate = !terminal_accelerates_wheel();
		Self {
			lines,
			accelerate,
			last_time: f64::NEG_INFINITY,
			last_direction: 0,
			average_gap: None,
			carry: 0.0,
		}
	}

	pub fn with_accelerate(lines: WheelScrollLines, accelerate: bool) -> Self {
		Self {
			lines,
			accelerate,
			last_time: f64::NEG_INFINITY,
			last_direction: 0,
			average_gap: None,
			carry: 0.0,
		}
	}

	pub fn set_lines(&mut self, lines: WheelScrollLines) {
		self.lines = lines;
		self.reset();
	}

	/// Positive line count for a wheel event in `direction` at time `now` (milliseconds).
	pub fn next(&mut self, direction: i32, now: f64) -> i64 {
		match self.lines {
			WheelScrollLines::Fixed(value) => {
				if value.is_finite() {
					1.max(value.floor() as i64)
				} else {
					1
				}
			}
			WheelScrollLines::Auto => {
				if !self.accelerate {
					return 1;
				}
				let gap = now - self.last_time;
				let same_gesture = direction == self.last_direction && gap <= GESTURE_GAP_MS;
				self.last_time = now;
				self.last_direction = direction;
				if !same_gesture {
					self.average_gap = None;
					self.carry = 0.0;
					return 1;
				}
				if gap < BURST_GAP_MS {
					return 1;
				}
				self.average_gap = Some(match self.average_gap {
					None => gap,
					Some(average) => (average + gap) / 2.0,
				});
				let lines = MAX_AUTO_LINES.min(1.0f64.max(REFERENCE_GAP_MS / self.average_gap.unwrap())) + self.carry;
				let whole = lines.floor();
				self.carry = lines - whole;
				whole as i64
			}
		}
	}

	fn reset(&mut self) {
		self.last_time = f64::NEG_INFINITY;
		self.last_direction = 0;
		self.average_gap = None;
		self.carry = 0.0;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fixed_lines() {
		let mut accel = WheelScrollAccelerator::new(WheelScrollLines::Fixed(3.0));
		assert_eq!(accel.next(1, 0.0), 3);
	}

	#[test]
	fn isolated_notch_one_line() {
		let mut accel = WheelScrollAccelerator::with_accelerate(WheelScrollLines::Auto, true);
		assert_eq!(accel.next(1, 1000.0), 1);
		assert_eq!(accel.next(1, 1100.0), 1);
	}

	#[test]
	fn accelerates_fast_spin() {
		let mut accel = WheelScrollAccelerator::with_accelerate(WheelScrollLines::Auto, true);
		assert_eq!(accel.next(1, 0.0), 1);
		assert_eq!(accel.next(1, 50.0), 2);
		assert_eq!(accel.next(1, 100.0), 2);
	}

	#[test]
	fn burst_does_not_accelerate() {
		let mut accel = WheelScrollAccelerator::with_accelerate(WheelScrollLines::Auto, true);
		assert_eq!(accel.next(1, 0.0), 1);
		assert_eq!(accel.next(1, 1.0), 1);
	}
}
