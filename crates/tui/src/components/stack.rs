//! Port of `packages/tui/src/components/stack.ts`: shared sizing helpers for VStack/HStack.

use crate::tui::Component;

pub const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutViewport {
	pub width: usize,
	pub height: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Basis {
	Auto,
	Fixed(f64),
}

pub type VisibleFn = Box<dyn Fn(&LayoutViewport) -> bool>;

pub struct StackEntryOptions {
	pub basis: Basis,
	pub grow: f64,
	pub shrink: f64,
	pub min_size: f64,
	pub max_size: f64,
	pub visible: Option<VisibleFn>,
}

impl Default for StackEntryOptions {
	fn default() -> Self {
		Self {
			basis: Basis::Auto,
			grow: 0.0,
			shrink: 1.0,
			min_size: 0.0,
			max_size: MAX_SAFE_INTEGER,
			visible: None,
		}
	}
}

pub struct StackEntry {
	pub component: Box<dyn Component>,
	pub options: StackEntryOptions,
}

impl StackEntry {
	pub fn new(component: Box<dyn Component>) -> Self {
		Self {
			component,
			options: StackEntryOptions::default(),
		}
	}

	pub fn with_options(component: Box<dyn Component>, options: StackEntryOptions) -> Self {
		Self { component, options }
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAlign {
	Stretch,
	Start,
	Center,
	End,
}

#[derive(Debug, Clone, Copy)]
pub struct StackOptions {
	pub gap: usize,
	pub align: StackAlign,
}

impl Default for StackOptions {
	fn default() -> Self {
		Self {
			gap: 0,
			align: StackAlign::Stretch,
		}
	}
}

fn clamp_size(size: f64, entry: &StackEntry) -> f64 {
	let min = entry.options.min_size.max(0.0).floor();
	let max = entry.options.max_size.max(min).floor();
	size.max(0.0).floor().max(min).min(max)
}

fn distribute(sizes: &mut [f64], entries: &[&StackEntry], amount: f64, grow_mode: bool) {
	let mut remaining = amount;
	while remaining > 0.0 {
		let candidates: Vec<usize> = entries
			.iter()
			.enumerate()
			.filter(|(index, entry)| {
				if grow_mode {
					entry.options.grow > 0.0 && sizes[*index] < entry.options.max_size
				} else {
					entry.options.shrink > 0.0 && sizes[*index] > entry.options.min_size
				}
			})
			.map(|(index, _)| index)
			.collect();
		if candidates.is_empty() {
			return;
		}

		let weight_of = |index: usize, sizes: &[f64]| -> f64 {
			if grow_mode {
				entries[index].options.grow
			} else {
				entries[index].options.shrink * sizes[index].max(1.0)
			}
		};
		let total_weight: f64 = candidates.iter().map(|index| weight_of(*index, sizes)).sum();
		let mut distributed = 0.0;
		for index in candidates {
			if remaining <= 0.0 {
				break;
			}
			let weight = weight_of(index, sizes);
			let proposed = ((remaining * weight) / total_weight).floor().max(1.0);
			let capacity = if grow_mode {
				entries[index].options.max_size - sizes[index]
			} else {
				sizes[index] - entries[index].options.min_size
			};
			let delta = remaining.min(proposed).min(capacity);
			if delta <= 0.0 {
				continue;
			}
			sizes[index] += if grow_mode { delta } else { -delta };
			remaining -= delta;
			distributed += delta;
		}
		if distributed == 0.0 {
			return;
		}
	}
}

pub fn visible_stack_entries<'a>(entries: &'a [StackEntry], viewport: &LayoutViewport) -> Vec<&'a StackEntry> {
	entries
		.iter()
		.filter(|entry| match &entry.options.visible {
			Some(visible) => visible(viewport),
			None => true,
		})
		.collect()
}

pub fn allocate_stack_sizes(
	entries: &[&StackEntry],
	intrinsic_sizes: &[f64],
	available_size: Option<f64>,
	gap: f64,
) -> Vec<f64> {
	let mut sizes: Vec<f64> = entries
		.iter()
		.enumerate()
		.map(|(index, entry)| {
			let basis = match entry.options.basis {
				Basis::Auto => intrinsic_sizes.get(index).copied().unwrap_or(0.0),
				Basis::Fixed(value) => value,
			};
			clamp_size(basis, entry)
		})
		.collect();
	let available = match available_size {
		Some(value) => value,
		None => return sizes,
	};

	let content_size = (available.floor() - (entries.len().saturating_sub(1) as f64) * gap).max(0.0);
	let total: f64 = sizes.iter().sum();
	if total < content_size {
		distribute(&mut sizes, entries, content_size - total, true);
	} else if total > content_size {
		distribute(&mut sizes, entries, total - content_size, false);
	}
	sizes
}
