//! The host surface interactive components drive. The Rust TUI screens are split between main and
//! alt-screen wrappers without a shared public trait; this trait names the operations components use.

use rusty_tui::program_status::ProgramStatus;

/// The part of the interactive UI components call back into.
pub trait TuiHost {
	fn request_render(&self);
	fn terminal_rows(&self) -> usize {
		24
	}
	fn terminal_columns(&self) -> usize {
		80
	}
	fn invalidate(&self) {}
	/// Host timer seam for components that need periodic ticks (countdowns, retries).
	fn set_interval(&self, _interval_ms: u64, _callback: Box<dyn FnMut()>) -> Option<u64> {
		None
	}
	fn clear_interval(&self, _id: u64) {}
	/// Raw terminal output for OSC reporters.
	fn terminal_write(&self, _data: &str) {}
	/// Report program status (OSC 7501).
	fn set_program_status(&self, _status: ProgramStatus) {}
	fn set_title(&self, _title: &str) {}
	fn set_progress(&self, _active: bool) {}
	/// Drain pending terminal input before stopping or leaving the screen.
	fn drain_input(&self, _timeout_ms: u64) {}
	fn is_fullscreen(&self) -> bool {
		false
	}
	fn mode(&self) -> &'static str {
		"regular"
	}
	/// Whether a deferred external-editor request is pending (the run loop performs the stop/launch).
	fn take_external_editor_request(&self) -> Option<(String, String)> {
		None
	}
	/// Leave the transcript in scrollback while an external editor owns the terminal.
	fn prepare_external_editor(&self) {}
	/// Resume the TUI after the external editor exits.
	fn resume_after_external_editor(&self) {
		self.request_render();
	}
}
