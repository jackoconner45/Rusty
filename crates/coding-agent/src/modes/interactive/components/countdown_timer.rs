//! Port of `packages/coding-agent/src/modes/interactive/components/countdown-timer.ts`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::modes::interactive::tui_host::TuiHost;

/// Reusable countdown timer for dialog components using the host timer seam.
pub struct CountdownTimer {
	ui: Option<Rc<dyn TuiHost>>,
	interval_id: Rc<Cell<Option<u64>>>,
}

impl CountdownTimer {
	pub fn new(
		timeout_ms: u64,
		ui: Option<Rc<dyn TuiHost>>,
		mut on_tick: Box<dyn FnMut(u64)>,
		on_expire: Box<dyn FnMut()>,
	) -> Self {
		let remaining = Rc::new(Cell::new(timeout_ms.div_ceil(1000) as i64));
		on_tick(remaining.get() as u64);
		let interval_id = Rc::new(Cell::new(None));
		if let Some(host) = &ui {
			let host_weak = Rc::downgrade(host);
			let state = Rc::clone(&remaining);
			let id_cell = Rc::clone(&interval_id);
			let on_expire = Rc::new(RefCell::new(on_expire));
			let id = host.set_interval(
				1000,
				Box::new(move || {
					let next = state.get() - 1;
					state.set(next);
					on_tick(next.max(0) as u64);
					if let Some(host) = host_weak.upgrade() {
						host.request_render();
						if next <= 0 {
							if let Some(id) = id_cell.get() {
								host.clear_interval(id);
								id_cell.set(None);
							}
							(on_expire.borrow_mut())();
						}
					}
				}),
			);
			interval_id.set(id);
		}
		Self { ui, interval_id }
	}

	pub fn dispose(&self) {
		if let (Some(ui), Some(id)) = (&self.ui, self.interval_id.get()) {
			ui.clear_interval(id);
			self.interval_id.set(None);
		}
	}
}

impl Drop for CountdownTimer {
	fn drop(&mut self) {
		self.dispose();
	}
}
