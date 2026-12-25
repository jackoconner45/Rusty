//! Port of `packages/coding-agent/src/modes/interactive/components/extension-editor.ts` (inert).

use std::rc::Rc;

use rusty_tui::components::editor::{Editor, EditorTheme as TuiEditorTheme};
use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_hint};
use crate::core::keybindings::KeybindingsManager;
use crate::modes::interactive::external_editor::{edit_in_external_editor_sync, stop_for_external_editor};
use crate::modes::interactive::theme::theme::{get_editor_theme, theme};
use crate::modes::interactive::tui_host::TuiHost;

pub struct ExtensionEditorOptions {
	pub description: Option<String>,
	pub padding_x: Option<usize>,
	pub autocomplete_max_visible: Option<usize>,
}

pub struct ExtensionEditorComponent {
	editor: Editor,
	on_cancel: Box<dyn FnMut()>,
	ui: Rc<dyn TuiHost>,
	keybindings: KeybindingsManager,
	external_editor_command: String,
	external_editor_status: Text,
	title: Text,
	description: Option<Text>,
	hint: Text,
	focused: bool,
}

impl ExtensionEditorComponent {
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		ui: Rc<dyn TuiHost>,
		keybindings: KeybindingsManager,
		title: &str,
		prefill: Option<&str>,
		mut on_submit: Box<dyn FnMut(String)>,
		on_cancel: Box<dyn FnMut()>,
		options: Option<ExtensionEditorOptions>,
		external_editor_command: Option<String>,
	) -> Self {
		let options = options.unwrap_or(ExtensionEditorOptions {
			description: None,
			padding_x: None,
			autocomplete_max_visible: None,
		});
		let external_editor_command = external_editor_command
			.filter(|command| !command.is_empty())
			.or_else(|| std::env::var("VISUAL").ok().filter(|value| !value.is_empty()))
			.or_else(|| std::env::var("EDITOR").ok().filter(|value| !value.is_empty()))
			.unwrap_or_else(|| {
				if cfg!(target_os = "windows") {
					"notepad".to_string()
				} else {
					"nano".to_string()
				}
			});
		let th = theme();
		let title_text = Text::with_padding(th.fg("accent", title), 1, 0);
		let description_text = options
			.description
			.as_ref()
			.filter(|description| !description.is_empty())
			.map(|description| Text::with_padding(th.fg("text", description), 1, 0));
		let mut editor = Editor::with_theme(TuiEditorTheme {
			border_color: get_editor_theme().border_color,
			select_list: get_editor_theme().select_list,
		});
		if let Some(padding_x) = options.padding_x {
			editor.set_padding_x(padding_x);
		}
		if let Some(max_visible) = options.autocomplete_max_visible {
			editor.set_autocomplete_max_visible(max_visible);
		}
		if let Some(prefill) = prefill {
			editor.set_text(prefill);
		}
		editor.set_on_submit(Box::new(move |text: &str| on_submit(text.to_string())));
		let hint = Text::with_padding(
			format!(
				"{}  {}  {}  {}",
				key_hint("tui.input.submit", "submit"),
				key_hint("tui.input.newLine", "newline"),
				key_hint("tui.select.cancel", "cancel"),
				key_hint("app.editor.external", "external editor")
			),
			1,
			0,
		);
		Self {
			editor,
			on_cancel,
			ui,
			keybindings,
			external_editor_command,
			external_editor_status: Text::with_padding("", 1, 0),
			title: title_text,
			description: description_text,
			hint,
			focused: false,
		}
	}

	pub fn focused(&self) -> bool {
		self.focused
	}

	pub fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.editor.focused = focused;
	}

	pub fn handle_open_external_editor(&mut self) {
		let content = self.editor.get_text();
		stop_for_external_editor(self.ui.as_ref());
		let result = edit_in_external_editor_sync(crate::modes::interactive::external_editor::ExternalEditorOptions {
			command: self.external_editor_command.clone(),
			content,
		});
		match result {
			crate::modes::interactive::external_editor::ExternalEditorResult::Failed { message } => {
				self.external_editor_status.set_text(theme().fg("warning", &message));
			}
			crate::modes::interactive::external_editor::ExternalEditorResult::Complete { content } => {
				self.external_editor_status.set_text("");
				self.editor.set_text(&content);
			}
		}
		self.ui.resume_after_external_editor();
		self.ui.request_render();
	}
}

impl Component for ExtensionEditorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = DynamicBorder::default().render(width);
		lines.push(String::new());
		lines.extend(self.title.render(width));
		if let Some(description) = &mut self.description {
			lines.push(String::new());
			lines.extend(description.render(width));
		}
		lines.push(String::new());
		lines.extend(self.editor.render(width));
		lines.extend(self.external_editor_status.render(width));
		lines.push(String::new());
		lines.extend(self.hint.render(width));
		lines.push(String::new());
		lines.extend(DynamicBorder::default().render(width));
		lines
	}

	fn handle_input(&mut self, key_data: &str) {
		let keybindings = get_keybindings();
		if keybindings.matches(key_data, "tui.select.cancel") {
			(self.on_cancel)();
			return;
		}
		if self.keybindings.matches(key_data, "app.editor.external") {
			self.handle_open_external_editor();
			return;
		}
		self.editor.handle_input(key_data);
	}

	fn invalidate(&mut self) {
		self.editor.invalidate();
		self.title.invalidate();
		if let Some(description) = &mut self.description {
			description.invalidate();
		}
		self.hint.invalidate();
		self.external_editor_status.invalidate();
	}

	fn is_focusable(&self) -> bool {
		true
	}

	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.editor.focused = focused;
	}

	fn focused(&self) -> bool {
		self.focused
	}

	fn captures_viewport_input(&self) -> bool {
		true
	}
}
