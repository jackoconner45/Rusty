//! Port of `packages/tui/src/editor-component.ts`: interface for custom editor components.

use crate::autocomplete::AutocompleteProvider;
use crate::tui::Component;

/// Interface for custom editor components (vim mode, emacs mode, ...).
pub trait EditorComponent: Component {
	fn get_text(&self) -> String;
	fn set_text(&mut self, text: &str);

	fn add_to_history(&mut self, _text: &str) {}

	fn insert_text_at_cursor(&mut self, text: &str) {
		let mut current = self.get_text();
		current.push_str(text);
		self.set_text(&current);
	}

	fn get_expanded_text(&self) -> String {
		self.get_text()
	}

	fn set_autocomplete_provider(&mut self, _provider: Box<dyn AutocompleteProvider>) {}

	fn set_border_color(&mut self, _color: std::rc::Rc<dyn Fn(&str) -> String>) {}

	fn set_editor_theme(&mut self, _theme: crate::components::editor::EditorTheme) {}

	fn set_padding_x(&mut self, _padding: usize) {}

	fn set_autocomplete_max_visible(&mut self, _max_visible: usize) {}
}
