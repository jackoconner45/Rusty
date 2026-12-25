//! Port of `packages/coding-agent/src/modes/interactive/components/bordered-loader.ts`.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use rusty_tui::components::cancellable_loader::CancellableLoader;
use rusty_tui::components::loader::{Loader, LoaderIndicatorOptions, LoaderUi};
use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;
use tokio_util::sync::CancellationToken;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::key_hint;
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;

struct LoaderUiAdapter(Rc<dyn TuiHost>);
impl LoaderUi for LoaderUiAdapter {
	fn request_render(&self) {
		self.0.request_render();
	}
}

pub struct BorderedLoaderOptions {
	pub cancellable: Option<bool>,
}

enum InnerLoader {
	Cancellable(CancellableLoader),
	Plain(Loader),
}

pub struct BorderedLoader {
	loader: InnerLoader,
	cancellable: bool,
	signal: CancellationToken,
	aborted_flag: Arc<AtomicBool>,
	hint: Text,
}

impl BorderedLoader {
	pub fn new(ui: Rc<dyn TuiHost>, message: &str, options: Option<BorderedLoaderOptions>) -> Self {
		let cancellable = options.and_then(|options| options.cancellable).unwrap_or(true);
		let ui_adapter: Rc<dyn LoaderUi> = Rc::new(LoaderUiAdapter(Rc::clone(&ui)));
		let spinner = theme().fg("accent", "");
		let muted = theme().fg("muted", "");
		let _ = (spinner, muted);
		let (loader, signal, aborted_flag) = if cancellable {
			let loader = CancellableLoader::new(
				Some(ui_adapter),
				Box::new(|text| theme().fg("accent", text)),
				Box::new(|text| theme().fg("muted", text)),
				message,
				None::<LoaderIndicatorOptions>,
			);
			let aborted_flag = loader.signal();
			let signal = CancellationToken::new();
			(InnerLoader::Cancellable(loader), signal, aborted_flag)
		} else {
			let loader = Loader::new(
				Some(ui_adapter),
				Box::new(|text| theme().fg("accent", text)),
				Box::new(|text| theme().fg("muted", text)),
				message,
				None,
			);
			(
				InnerLoader::Plain(loader),
				CancellationToken::new(),
				Arc::new(AtomicBool::new(false)),
			)
		};
		Self {
			loader,
			cancellable,
			signal,
			aborted_flag,
			hint: Text::with_padding(key_hint("tui.select.cancel", "cancel"), 1, 0),
		}
	}

	pub fn signal(&self) -> CancellationToken {
		self.signal.clone()
	}

	pub fn aborted(&self) -> bool {
		if self.cancellable {
			self.aborted_flag.load(std::sync::atomic::Ordering::SeqCst)
		} else {
			self.signal.is_cancelled()
		}
	}

	pub fn set_on_abort(&mut self, callback: Option<Box<dyn FnMut()>>) {
		if let InnerLoader::Cancellable(loader) = &mut self.loader {
			loader.on_abort = callback;
		}
	}

	pub fn dispose(&mut self) {
		match &mut self.loader {
			InnerLoader::Cancellable(loader) => loader.dispose(),
			InnerLoader::Plain(loader) => loader.stop(),
		}
	}
}

impl Component for BorderedLoader {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut border = DynamicBorder::new(Some(Box::new(|text| theme().fg("border", text))));
		let mut lines = border.render(width);
		match &mut self.loader {
			InnerLoader::Cancellable(loader) => lines.extend(loader.render(width)),
			InnerLoader::Plain(loader) => lines.extend(loader.render(width)),
		}
		if self.cancellable {
			lines.push(String::new());
			lines.extend(self.hint.render(width));
		}
		lines.push(String::new());
		let mut bottom = DynamicBorder::new(Some(Box::new(|text| theme().fg("border", text))));
		lines.extend(bottom.render(width));
		lines
	}

	fn handle_input(&mut self, data: &str) {
		if let InnerLoader::Cancellable(loader) = &mut self.loader {
			loader.handle_input(data);
			if loader.aborted() && !self.signal.is_cancelled() {
				self.signal.cancel();
			}
		}
	}

	fn invalidate(&mut self) {
		match &mut self.loader {
			InnerLoader::Cancellable(loader) => loader.invalidate(),
			InnerLoader::Plain(loader) => loader.invalidate(),
		}
		self.hint.invalidate();
	}
}
