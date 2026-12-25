//! Port of `packages/coding-agent/src/modes/interactive/components/show-images-selector.ts`.

use rusty_tui::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions};
use rusty_tui::tui::Component;

use super::dynamic_border::DynamicBorder;
use crate::modes::interactive::theme::theme::get_select_list_theme;

pub struct ShowImagesSelectorComponent {
	select_list: SelectList,
	top: DynamicBorder,
	bottom: DynamicBorder,
}

impl ShowImagesSelectorComponent {
	pub fn new(current_value: bool, mut on_select: Box<dyn FnMut(bool)>, on_cancel: Box<dyn FnMut()>) -> Self {
		let items = vec![
			SelectItem {
				value: "yes".into(),
				label: "Yes".into(),
				description: Some("Show images inline in terminal".into()),
			},
			SelectItem {
				value: "no".into(),
				label: "No".into(),
				description: Some("Show text placeholder instead".into()),
			},
		];
		let mut select_list = SelectList::new(
			items,
			5,
			get_select_list_theme(),
			SelectListLayoutOptions {
				min_primary_column_width: Some(12),
				max_primary_column_width: Some(32),
				truncate_primary: None,
			},
		);
		select_list.set_selected_index(if current_value { 0 } else { 1 });
		select_list.on_select = Some(Box::new(move |item| on_select(item.value == "yes")));
		select_list.on_cancel = Some(Box::new(on_cancel));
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

impl Component for ShowImagesSelectorComponent {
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
