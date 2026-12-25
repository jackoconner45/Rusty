//! Port of `packages/coding-agent/src/modes/interactive/components/theme-selector.ts`.

use rusty_tui::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions};
use rusty_tui::tui::Component;

use super::dynamic_border::DynamicBorder;
use crate::modes::interactive::theme::theme::{get_available_themes, get_select_list_theme};

pub struct ThemeSelectorComponent {
	select_list: SelectList,
	top: DynamicBorder,
	bottom: DynamicBorder,
}

impl ThemeSelectorComponent {
	pub fn new(
		current_theme: &str,
		mut on_select: Box<dyn FnMut(String)>,
		on_cancel: Box<dyn FnMut()>,
		mut on_preview: Box<dyn FnMut(String)>,
	) -> Self {
		let themes = get_available_themes();
		let items: Vec<SelectItem> = themes
			.iter()
			.map(|name| SelectItem {
				value: name.clone(),
				label: name.clone(),
				description: (name == current_theme).then(|| "(current)".to_owned()),
			})
			.collect();
		let mut select_list = SelectList::new(
			items,
			10,
			get_select_list_theme(),
			SelectListLayoutOptions {
				min_primary_column_width: Some(12),
				max_primary_column_width: Some(32),
				truncate_primary: None,
			},
		);
		if let Some(index) = themes.iter().position(|name| name == current_theme) {
			select_list.set_selected_index(index);
		}
		let on_select_preview = Box::new(move |item: &SelectItem| on_preview(item.value.clone()));
		select_list.on_select = Some(Box::new(move |item| on_select(item.value.clone())));
		select_list.on_cancel = Some(Box::new(on_cancel));
		select_list.on_selection_change = Some(on_select_preview);
		Self {
			select_list,
			top: DynamicBorder::default(),
			bottom: DynamicBorder::default(),
		}
	}

	pub fn get_select_list(&self) -> &SelectList {
		&self.select_list
	}

	pub fn get_select_list_mut(&mut self) -> &mut SelectList {
		&mut self.select_list
	}
}

impl Component for ThemeSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = self.top.render(width);
		lines.extend(self.select_list.render(width));
		lines.extend(self.bottom.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.top.invalidate();
		self.select_list.invalidate();
		self.bottom.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		self.select_list.handle_input(data);
	}

	fn handle_mouse(&mut self, event: &rusty_tui::tui::TuiMouseEvent) -> Option<rusty_tui::tui::TuiMouseEventResult> {
		self.select_list.handle_mouse(event)
	}
}
