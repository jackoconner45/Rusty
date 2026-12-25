//! Port of `packages/coding-agent/src/modes/interactive/components/login-dialog.ts`.
//!
//! Manual/prompt input uses a oneshot channel seam (`show_manual_input`/`show_prompt` return the
//! receiver), and cancellation uses a `CancellationToken` in place of `AbortController`.

use std::rc::Rc;

use futures::channel::oneshot;
use rusty_ai::auth::types::AuthInfoLink;
use rusty_ai::compat::extension_oauth_types::OAuthDeviceCodeInfo;
use rusty_tui::components::input::Input;
use rusty_tui::components::text::Text;
use rusty_tui::components::truncated_text::TruncatedText;
use rusty_tui::terminal_image::hyperlink;
use rusty_tui::tui::Component;
use rusty_tui::utils::replace_control_characters;
use tokio_util::sync::CancellationToken;

use super::auth_url::AuthUrlComponent;
use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_hint};
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;
use crate::utils::clipboard::copy_to_clipboard;
use crate::utils::open_browser::open_browser;
use crate::utils::web_url::{display_url, web_url};

enum ContentEntry {
	Component(Box<dyn Component>),
	Input,
	AuthUrl,
}

struct DeviceHintState {
	active: bool,
	status: Option<String>,
	message: String,
}

pub struct LoginDialogComponent {
	ui: Rc<dyn TuiHost>,
	signal: CancellationToken,
	on_complete: Box<dyn FnMut(bool, Option<String>)>,
	input: Input,
	title: Text,
	entries: Vec<ContentEntry>,
	auth_url: Option<AuthUrlComponent>,
	device_action: Option<OAuthDeviceCodeInfo>,
	device_hint: Option<DeviceHintState>,
	pending_resolver: Option<oneshot::Sender<Result<String, String>>>,
	aborted: bool,
	focused: bool,
}

fn web_link(text: &str, url: &str) -> String {
	match web_url(url) {
		Some(target) => hyperlink(text, &target),
		None => text.to_string(),
	}
}

impl LoginDialogComponent {
	pub fn new(
		ui: Rc<dyn TuiHost>,
		provider_id: &str,
		on_complete: Box<dyn FnMut(bool, Option<String>)>,
		provider_name_override: Option<&str>,
		title_override: Option<&str>,
	) -> Self {
		let provider_name = provider_name_override
			.filter(|name| !name.is_empty())
			.unwrap_or(provider_id);
		let title = title_override
			.map(str::to_string)
			.unwrap_or_else(|| format!("Login to {provider_name}"));
		let th = theme();
		Self {
			ui,
			signal: CancellationToken::new(),
			on_complete,
			input: Input::default(),
			title: Text::with_padding(th.fg("accent", &th.bold(&title)), 1, 0),
			entries: Vec::new(),
			auth_url: None,
			device_action: None,
			device_hint: None,
			pending_resolver: None,
			aborted: false,
			focused: false,
		}
	}

	pub fn signal(&self) -> CancellationToken {
		self.signal.clone()
	}

	pub fn focused(&self) -> bool {
		self.focused
	}

	pub fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.input.focused = focused;
	}

	pub fn dispose(&mut self) {}

	fn clear_device_code_action(&mut self) {
		self.device_action = None;
		self.device_hint = None;
	}

	fn cancel(&mut self) {
		self.clear_device_code_action();
		self.aborted = true;
		self.signal.cancel();
		if let Some(resolver) = self.pending_resolver.take() {
			let _ = resolver.send(Err("Login cancelled".to_string()));
		}
		(self.on_complete)(false, Some("Login cancelled".to_string()));
		self.ui.request_render();
	}

	fn replace_input_with_submitted_text(&mut self, value: &str) {
		for entry in &mut self.entries {
			if matches!(entry, ContentEntry::Input) {
				*entry = ContentEntry::Component(Box::new(Text::with_padding(format!("> {value}"), 0, 0)));
				break;
			}
		}
	}

	fn set_device_code_status(&mut self, message: &str) {
		if self.aborted || !self.focused {
			return;
		}
		if let Some(hint) = &mut self.device_hint {
			hint.status = Some(message.to_string());
		}
		self.ui.request_render();
	}

	fn activate_device_code(&mut self, info: OAuthDeviceCodeInfo) {
		let copy = info.copy_code_on_confirm.unwrap_or(true);
		let open = info.open_browser_on_confirm.unwrap_or(true);
		self.set_device_code_status(if copy {
			"Copying code..."
		} else {
			"Browser open requested"
		});
		if copy {
			match futures::executor::block_on(copy_to_clipboard(&info.user_code)) {
				Ok(()) => self.set_device_code_status("Code copied to clipboard"),
				Err(_) => self.set_device_code_status("Copy code manually"),
			}
		}
		if open && let Some(target) = web_url(&info.verification_uri) {
			open_browser(&target);
		}
	}

	pub fn show_auth(&mut self, url: &str, instructions: Option<&str>) {
		self.clear_device_code_action();
		self.entries.clear();
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		let target = web_url(url);
		let display = target
			.as_deref()
			.map(str::to_string)
			.unwrap_or_else(|| replace_control_characters(url));
		self.auth_url = Some(AuthUrlComponent::new(Rc::clone(&self.ui), display));
		self.entries.push(ContentEntry::AuthUrl);
		if let Some(instructions) = instructions
			&& !instructions.is_empty()
		{
			self.entries.push(ContentEntry::Component(Box::new(
				rusty_tui::components::spacer::Spacer::new(1.0),
			)));
			self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
				theme().fg("warning", instructions),
				1,
				0,
			))));
		}
		if let Some(target) = target {
			open_browser(&target);
		}
		self.ui.request_render();
	}

	pub fn show_device_code(&mut self, mut info: OAuthDeviceCodeInfo) {
		info.open_browser_on_confirm = Some(info.open_browser_on_confirm.unwrap_or(true));
		info.copy_code_on_confirm = Some(info.copy_code_on_confirm.unwrap_or(true));
		self.auth_url = None;
		self.clear_device_code_action();
		self.entries.clear();
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		let shown_url = display_url(&info.verification_uri);
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("accent", &web_link(&shown_url, &shown_url)),
			1,
			0,
		))));
		let click_hint = if cfg!(target_os = "macos") {
			"Cmd+click to open"
		} else {
			"Ctrl+click to open"
		};
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("dim", &web_link(click_hint, &info.verification_uri)),
			1,
			0,
		))));
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("warning", &format!("Enter code: {}", info.user_code)),
			1,
			0,
		))));
		if !self.aborted && (info.open_browser_on_confirm.unwrap_or(true) || info.copy_code_on_confirm.unwrap_or(true))
		{
			let action_label = if info.open_browser_on_confirm.unwrap_or(true) {
				if info.copy_code_on_confirm.unwrap_or(true) {
					"to open browser and copy code"
				} else {
					"to open browser"
				}
			} else {
				"to copy code"
			};
			let message = format!("({})", key_hint("tui.select.confirm", action_label));
			self.device_action = Some(info);
			self.device_hint = Some(DeviceHintState {
				active: true,
				status: None,
				message,
			});
		}
		self.ui.request_render();
	}

	pub fn show_manual_input(&mut self, prompt: &str) -> oneshot::Receiver<Result<String, String>> {
		self.clear_device_code_action();
		self.input.set_value("");
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("dim", prompt),
			1,
			0,
		))));
		self.entries.push(ContentEntry::Input);
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			format!("({})", key_hint("tui.select.cancel", "to cancel")),
			1,
			0,
		))));
		self.ui.request_render();
		let (sender, receiver) = oneshot::channel();
		self.pending_resolver = Some(sender);
		receiver
	}

	pub fn show_prompt(
		&mut self,
		message: &str,
		placeholder: Option<&str>,
	) -> oneshot::Receiver<Result<String, String>> {
		self.clear_device_code_action();
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("text", message),
			1,
			0,
		))));
		if let Some(placeholder) = placeholder {
			self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
				theme().fg("dim", &format!("e.g., {placeholder}")),
				1,
				0,
			))));
		}
		self.entries.push(ContentEntry::Input);
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			format!(
				"({} {})",
				key_hint("tui.select.cancel", "to cancel,"),
				key_hint("tui.select.confirm", "to submit")
			),
			1,
			0,
		))));
		self.input.set_value("");
		self.ui.request_render();
		let (sender, receiver) = oneshot::channel();
		self.pending_resolver = Some(sender);
		receiver
	}

	pub fn show_details(&mut self, lines: &[String]) {
		self.auth_url = None;
		self.clear_device_code_action();
		self.entries.clear();
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		for line in lines {
			self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
				line.as_str(),
				1,
				0,
			))));
		}
		self.ui.request_render();
	}

	pub fn show_info(&mut self, message: &str, links: &[AuthInfoLink], show_close_hint: bool) {
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("text", message),
			1,
			0,
		))));
		for link in links {
			let url = display_url(&link.url);
			let text = match &link.label {
				Some(label) => format!("{label}: {url}"),
				None => url.clone(),
			};
			self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
				theme().fg("accent", &web_link(&text, &url)),
				1,
				0,
			))));
		}
		if show_close_hint {
			self.entries.push(ContentEntry::Component(Box::new(
				rusty_tui::components::spacer::Spacer::new(1.0),
			)));
			self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
				format!("({})", key_hint("tui.select.cancel", "to close")),
				1,
				0,
			))));
		}
		self.ui.request_render();
	}

	pub fn show_waiting(&mut self, message: &str) {
		self.entries.push(ContentEntry::Component(Box::new(
			rusty_tui::components::spacer::Spacer::new(1.0),
		)));
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("dim", message),
			1,
			0,
		))));
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			format!("({})", key_hint("tui.select.cancel", "to cancel")),
			1,
			0,
		))));
		self.ui.request_render();
	}

	pub fn show_progress(&mut self, message: &str) {
		self.entries.push(ContentEntry::Component(Box::new(Text::with_padding(
			theme().fg("dim", message),
			1,
			0,
		))));
		self.ui.request_render();
	}
}

impl Component for LoginDialogComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = DynamicBorder::default().render(width);
		lines.extend(self.title.render(width));
		for entry in &mut self.entries {
			match entry {
				ContentEntry::Component(component) => lines.extend(component.render(width)),
				ContentEntry::AuthUrl => {
					if let Some(auth_url) = &mut self.auth_url {
						lines.extend(auth_url.render(width));
					}
				}
				ContentEntry::Input => lines.extend(self.input.render(width)),
			}
		}
		if let Some(hint) = &self.device_hint
			&& hint.active
		{
			let text = hint.status.clone().unwrap_or_else(|| hint.message.clone());
			let text = if hint.status.is_some() {
				theme().fg("dim", &text)
			} else {
				text
			};
			let mut component = TruncatedText::with_padding(text, 1, 0);
			lines.extend(component.render(width));
		}
		lines.extend(DynamicBorder::default().render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.title.invalidate();
		for entry in &mut self.entries {
			if let ContentEntry::Component(component) = entry {
				component.invalidate();
			}
		}
		if let Some(auth_url) = &mut self.auth_url {
			auth_url.invalidate();
		}
		self.input.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		let keybindings = get_keybindings();
		if keybindings.matches(data, "tui.select.cancel") {
			self.cancel();
			return;
		}
		if self.auth_url.is_some() && keybindings.matches(data, "app.message.copy") {
			if let Some(auth_url) = &mut self.auth_url {
				futures::executor::block_on(auth_url.copy());
			}
			return;
		}
		if self.device_action.is_some()
			&& self.pending_resolver.is_none()
			&& !self.aborted
			&& self.focused
			&& keybindings.matches(data, "tui.select.confirm")
		{
			if let Some(info) = self.device_action.take() {
				self.activate_device_code(info);
			}
			self.ui.request_render();
			return;
		}
		if self.pending_resolver.is_some()
			&& (keybindings.matches(data, "tui.select.confirm") || data == "\r" || data == "\n")
		{
			let value = self.input.get_value().to_string();
			self.replace_input_with_submitted_text(&value);
			if let Some(resolver) = self.pending_resolver.take() {
				let _ = resolver.send(Ok(value));
			}
			self.ui.request_render();
			return;
		}
		self.input.handle_input(data);
	}

	fn is_focusable(&self) -> bool {
		true
	}
	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.input.focused = focused;
	}
	fn focused(&self) -> bool {
		self.focused
	}
	fn captures_viewport_input(&self) -> bool {
		true
	}
}
