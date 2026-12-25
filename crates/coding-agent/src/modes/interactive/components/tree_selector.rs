//! Port of `packages/coding-agent/src/modes/interactive/components/tree-selector.ts`.

use std::collections::{HashMap, HashSet};

use rusty_tui::components::input::Input;
use rusty_tui::components::text::Text;
use rusty_tui::keys::decode_printable_key;
use rusty_tui::tui::{CURSOR_MARKER, Component, TuiMouseEvent, TuiMouseEventResult};
use rusty_tui::utils::{slice_by_column, truncate_to_width, visible_width, wrap_text_with_ansi};
use serde_json::Value;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{KeyTextFormatOptions, format_key_text, get_keybindings, key_hint};
use crate::core::session_manager::SessionTreeNode;
use crate::core::tools::render_utils::format_read_line_range;
use crate::modes::interactive::theme::theme::theme;
use crate::utils::paths::shorten_home_path;
use crate::utils::time::{now_iso, parse_iso_ms};

const TREE_GUTTER_WIDTH: usize = 2;
const MIN_VISIBLE_ANCHOR_CONTENT_WIDTH: usize = 4;
const MAX_VISIBLE_ANCHOR_CONTENT_WIDTH: usize = 20;
const MIN_ANCHOR_CONTEXT_WIDTH: usize = 2;
const MAX_ANCHOR_CONTEXT_WIDTH: usize = 12;

#[derive(Clone, Debug)]
struct GutterInfo {
	position: usize,
	show: bool,
}

#[derive(Clone)]
struct FlatNode {
	node: SessionTreeNode,
	indent: usize,
	show_connector: bool,
	is_last: bool,
	gutters: Vec<GutterInfo>,
	is_virtual_root_child: bool,
}

struct HorizontalViewportRow {
	gutter: String,
	body: String,
	anchor_col: usize,
	body_width: usize,
	is_selected: bool,
}

fn render_horizontal_viewport(rows: &[HorizontalViewportRow], width: usize) -> Vec<String> {
	let viewport_width = width.saturating_sub(TREE_GUTTER_WIDTH);
	let max_body_width = rows.iter().map(|row| row.body_width).max().unwrap_or(0);
	let max_horizontal_scroll = max_body_width.saturating_sub(viewport_width);
	let selected_row = rows.iter().find(|row| row.is_selected);
	let mut horizontal_scroll = 0usize;
	if let Some(selected) = selected_row
		&& max_horizontal_scroll > 0
	{
		let min_visible =
			MAX_VISIBLE_ANCHOR_CONTENT_WIDTH.min(MIN_VISIBLE_ANCHOR_CONTENT_WIDTH.max(viewport_width / 3));
		let threshold = viewport_width as isize - min_visible as isize;
		if selected.anchor_col as isize > threshold {
			let anchor_context = MAX_ANCHOR_CONTEXT_WIDTH.min(MIN_ANCHOR_CONTEXT_WIDTH.max(viewport_width / 4));
			horizontal_scroll = max_horizontal_scroll.min(selected.anchor_col.saturating_sub(anchor_context));
		}
	}
	rows.iter()
		.map(|row| {
			let line = if horizontal_scroll > 0 {
				format!(
					"{}{}\x1b[0m",
					row.gutter,
					slice_by_column(&row.body, horizontal_scroll, viewport_width, true)
				)
			} else {
				format!("{}{}", row.gutter, row.body)
			};
			truncate_to_width(&line, width, "", false)
		})
		.collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterMode {
	Default,
	NoTools,
	UserOnly,
	LabeledOnly,
	All,
}

impl FilterMode {
	fn next(self) -> Self {
		match self {
			Self::Default => Self::NoTools,
			Self::NoTools => Self::UserOnly,
			Self::UserOnly => Self::LabeledOnly,
			Self::LabeledOnly => Self::All,
			Self::All => Self::Default,
		}
	}

	fn previous(self) -> Self {
		match self {
			Self::Default => Self::All,
			Self::NoTools => Self::Default,
			Self::UserOnly => Self::NoTools,
			Self::LabeledOnly => Self::UserOnly,
			Self::All => Self::LabeledOnly,
		}
	}

	fn status_label(self) -> &'static str {
		match self {
			Self::Default => "",
			Self::NoTools => " [no-tools]",
			Self::UserOnly => " [user]",
			Self::LabeledOnly => " [labeled]",
			Self::All => " [all]",
		}
	}
}

#[derive(Clone)]
struct ToolCallInfo {
	name: String,
	arguments: serde_json::Map<String, Value>,
}

fn entry_str<'a>(entry: &'a serde_json::Map<String, Value>, key: &str) -> &'a str {
	entry.get(key).and_then(Value::as_str).unwrap_or("")
}

fn entry_id(entry: &serde_json::Map<String, Value>) -> String {
	entry_str(entry, "id").to_string()
}

fn entry_parent_id(entry: &serde_json::Map<String, Value>) -> Option<String> {
	entry.get("parentId").and_then(Value::as_str).map(str::to_string)
}

fn entry_type(entry: &serde_json::Map<String, Value>) -> &str {
	entry_str(entry, "type")
}

fn value_text(value: Option<&Value>) -> String {
	match value {
		Some(Value::String(text)) => text.clone(),
		Some(Value::Number(number)) => number.to_string(),
		Some(Value::Bool(flag)) => flag.to_string(),
		Some(Value::Null) | None => String::new(),
		Some(other) => other.to_string(),
	}
}

fn extract_full_content(content: Option<&Value>) -> String {
	match content {
		Some(Value::String(text)) => text.clone(),
		Some(Value::Array(blocks)) => {
			let mut result = String::new();
			for block in blocks {
				if let Some(object) = block.as_object()
					&& object.get("type").and_then(Value::as_str) == Some("text")
					&& let Some(text) = object.get("text").and_then(Value::as_str)
				{
					result.push_str(text);
				}
			}
			result
		}
		_ => String::new(),
	}
}

fn has_text_content(content: Option<&Value>) -> bool {
	match content {
		Some(Value::String(text)) => !text.trim().is_empty(),
		Some(Value::Array(blocks)) => blocks.iter().any(|block| {
			block
				.as_object()
				.filter(|object| object.get("type").and_then(Value::as_str) == Some("text"))
				.and_then(|object| object.get("text").and_then(Value::as_str))
				.is_some_and(|text| !text.trim().is_empty())
		}),
		_ => false,
	}
}

fn normalize_single_line(text: &str) -> String {
	let replaced: String = text
		.chars()
		.map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
		.collect();
	replaced.trim().to_string()
}

fn take_chars(text: &str, count: usize) -> String {
	text.chars().take(count).collect()
}

fn format_label_timestamp(timestamp: &str) -> String {
	let ms = parse_iso_ms(timestamp).unwrap_or(0);
	let (year, month, day, hour, minute) = utc_parts_from_ms(ms);
	let now_ms = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0);
	let (now_year, now_month, now_day, _, _) = utc_parts_from_ms(now_ms);
	let time = format!("{hour:02}:{minute:02}");
	if year == now_year && month == now_month && day == now_day {
		time
	} else if year == now_year {
		format!("{month}/{day} {time}")
	} else {
		format!("{}/{month}/{day} {time}", year.rem_euclid(100))
	}
}

fn utc_parts_from_ms(ms: i64) -> (i64, u32, u32, u32, u32) {
	let total_seconds = ms.div_euclid(1000);
	let days = total_seconds.div_euclid(86_400);
	let seconds_of_day = total_seconds.rem_euclid(86_400);
	let (year, month, day) = civil_from_days(days);
	let hour = (seconds_of_day / 3600) as u32;
	let minute = ((seconds_of_day % 3600) / 60) as u32;
	(year, month, day, hour, minute)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
	let z = days + 719_468;
	let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
	let day_of_era = z - era * 146_097;
	let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
	let year = year_of_era + era * 400;
	let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
	let month_prime = (5 * day_of_year + 2) / 153;
	let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
	let month = if month_prime < 10 {
		month_prime + 3
	} else {
		month_prime - 9
	} as u32;
	let year = if month <= 2 { year + 1 } else { year };
	(year, month, day)
}

/// Flattened tree list component with selection and horizontal viewport.
pub struct TreeList {
	flat_nodes: Vec<FlatNode>,
	filtered_nodes: Vec<FlatNode>,
	selected_index: usize,
	current_leaf_id: Option<String>,
	max_visible_lines: usize,
	filter_mode: FilterMode,
	search_query: String,
	tool_call_map: HashMap<String, ToolCallInfo>,
	multiple_roots: bool,
	show_label_timestamps: bool,
	active_path_ids: HashSet<String>,
	visible_parent_map: HashMap<String, Option<String>>,
	visible_children_map: HashMap<Option<String>, Vec<String>>,
	last_selected_id: Option<String>,
	folded_nodes: HashSet<String>,
	pending_select: Option<String>,
	pending_cancel: bool,
	pending_copy: Option<Option<String>>,
	pending_label_edit: Option<(String, Option<String>)>,
}

impl TreeList {
	pub fn new(
		tree: Vec<SessionTreeNode>,
		current_leaf_id: Option<&str>,
		max_visible_lines: usize,
		initial_selected_id: Option<&str>,
		initial_filter_mode: Option<FilterMode>,
	) -> Self {
		let multiple_roots = tree.len() > 1;
		let current_leaf_id = current_leaf_id.map(str::to_string);
		let mut list = Self {
			flat_nodes: Vec::new(),
			filtered_nodes: Vec::new(),
			selected_index: 0,
			current_leaf_id: current_leaf_id.clone(),
			max_visible_lines,
			filter_mode: initial_filter_mode.unwrap_or(FilterMode::Default),
			search_query: String::new(),
			tool_call_map: HashMap::new(),
			multiple_roots,
			show_label_timestamps: false,
			active_path_ids: HashSet::new(),
			visible_parent_map: HashMap::new(),
			visible_children_map: HashMap::new(),
			last_selected_id: None,
			folded_nodes: HashSet::new(),
			pending_select: None,
			pending_cancel: false,
			pending_copy: None,
			pending_label_edit: None,
		};
		list.flat_nodes = list.flatten_tree(tree);
		list.build_active_path();
		list.apply_filter();
		let target_id = initial_selected_id.map(str::to_string).or(current_leaf_id);
		list.selected_index = list.find_nearest_visible_index(target_id.as_deref());
		list.last_selected_id = list
			.filtered_nodes
			.get(list.selected_index)
			.map(|node| entry_id(&node.node.entry));
		list
	}

	fn find_nearest_visible_index(&self, entry_id: Option<&str>) -> usize {
		if self.filtered_nodes.is_empty() {
			return 0;
		}
		let entry_map: HashMap<String, usize> = self
			.flat_nodes
			.iter()
			.enumerate()
			.map(|(index, node)| (entry_id_fn(&node.node.entry), index))
			.collect();
		let visible_map: HashMap<String, usize> = self
			.filtered_nodes
			.iter()
			.enumerate()
			.map(|(index, node)| (entry_id_fn(&node.node.entry), index))
			.collect();
		let mut current_id = entry_id.map(str::to_string);
		while let Some(id) = current_id.clone() {
			if let Some(index) = visible_map.get(&id) {
				return *index;
			}
			let Some(index) = entry_map.get(&id) else {
				break;
			};
			current_id = entry_parent_id(&self.flat_nodes[*index].node.entry);
		}
		self.filtered_nodes.len() - 1
	}

	fn build_active_path(&mut self) {
		self.active_path_ids.clear();
		let Some(leaf_id) = self.current_leaf_id.clone() else {
			return;
		};
		let entry_map: HashMap<String, usize> = self
			.flat_nodes
			.iter()
			.enumerate()
			.map(|(index, node)| (entry_id_fn(&node.node.entry), index))
			.collect();
		let mut current_id = Some(leaf_id);
		while let Some(id) = current_id.clone() {
			self.active_path_ids.insert(id.clone());
			let Some(index) = entry_map.get(&id) else {
				break;
			};
			current_id = entry_parent_id(&self.flat_nodes[*index].node.entry);
		}
	}

	fn flatten_tree(&mut self, roots: Vec<SessionTreeNode>) -> Vec<FlatNode> {
		let mut result = Vec::new();
		self.tool_call_map.clear();
		let mut contains_active: HashMap<String, bool> = HashMap::new();
		let leaf_id = self.current_leaf_id.clone();
		let mut all_nodes = Vec::new();
		let mut pre_order: Vec<SessionTreeNode> = roots.clone();
		while let Some(node) = pre_order.pop() {
			all_nodes.push(node.clone());
			for child in node.children.iter().rev() {
				pre_order.push(child.clone());
			}
		}
		for node in all_nodes.iter().rev() {
			let mut has = leaf_id.as_deref() == Some(entry_str(&node.entry, "id"));
			for child in &node.children {
				if contains_active.get(&entry_id(&child.entry)).copied().unwrap_or(false) {
					has = true;
				}
			}
			contains_active.insert(entry_id(&node.entry), has);
		}
		let multiple_roots = roots.len() > 1;
		let mut ordered_roots = roots;
		ordered_roots.sort_by(|a, b| {
			let a_active = contains_active.get(&entry_id(&a.entry)).copied().unwrap_or(false);
			let b_active = contains_active.get(&entry_id(&b.entry)).copied().unwrap_or(false);
			b_active.cmp(&a_active)
		});
		struct StackItem {
			node: SessionTreeNode,
			indent: usize,
			just_branched: bool,
			show_connector: bool,
			is_last: bool,
			gutters: Vec<GutterInfo>,
			is_virtual_root_child: bool,
		}
		let mut stack: Vec<StackItem> = Vec::new();
		for (i, root) in ordered_roots.iter().enumerate().rev() {
			let is_last = i == ordered_roots.len() - 1;
			stack.push(StackItem {
				node: root.clone(),
				indent: if multiple_roots { 1 } else { 0 },
				just_branched: multiple_roots,
				show_connector: multiple_roots,
				is_last,
				gutters: Vec::new(),
				is_virtual_root_child: multiple_roots,
			});
		}
		while let Some(item) = stack.pop() {
			let entry = &item.node.entry;
			if entry_type(entry) == "message"
				&& entry
					.get("message")
					.and_then(Value::as_object)
					.and_then(|message| message.get("role"))
					.and_then(Value::as_str)
					== Some("assistant")
				&& let Some(content) = entry
					.get("message")
					.and_then(Value::as_object)
					.and_then(|message| message.get("content"))
					.and_then(Value::as_array)
			{
				for block in content {
					let Some(object) = block.as_object() else { continue };
					if object.get("type").and_then(Value::as_str) != Some("toolCall") {
						continue;
					}
					let Some(id) = object.get("id").and_then(Value::as_str) else {
						continue;
					};
					let Some(name) = object.get("name").and_then(Value::as_str) else {
						continue;
					};
					Some(ToolCallInfo {
						name: name.to_string(),
						arguments: object
							.get("arguments")
							.and_then(Value::as_object)
							.cloned()
							.unwrap_or_default(),
					})
					.map(|info| self.tool_call_map.insert(id.to_string(), info));
				}
			}
			let children = item.node.children.clone();
			let multiple_children = children.len() > 1;
			result.push(FlatNode {
				node: item.node,
				indent: item.indent,
				show_connector: item.show_connector,
				is_last: item.is_last,
				gutters: item.gutters.clone(),
				is_virtual_root_child: item.is_virtual_root_child,
			});
			let mut prioritized: Vec<SessionTreeNode> = Vec::new();
			let mut rest: Vec<SessionTreeNode> = Vec::new();
			for child in children {
				if contains_active.get(&entry_id(&child.entry)).copied().unwrap_or(false) {
					prioritized.push(child);
				} else {
					rest.push(child);
				}
			}
			let ordered_children: Vec<SessionTreeNode> = prioritized.into_iter().chain(rest).collect();
			let child_indent = if multiple_children || (item.just_branched && item.indent > 0) {
				item.indent + 1
			} else {
				item.indent
			};
			let connector_displayed = item.show_connector && !item.is_virtual_root_child;
			let current_display_indent = if self.multiple_roots {
				item.indent.saturating_sub(1)
			} else {
				item.indent
			};
			let connector_position = current_display_indent.saturating_sub(1);
			let child_gutters = if connector_displayed {
				let mut gutters = item.gutters.clone();
				gutters.push(GutterInfo {
					position: connector_position,
					show: !item.is_last,
				});
				gutters
			} else {
				item.gutters
			};
			for (i, child) in ordered_children.iter().enumerate().rev() {
				let child_is_last = i == ordered_children.len() - 1;
				stack.push(StackItem {
					node: child.clone(),
					indent: child_indent,
					just_branched: multiple_children,
					show_connector: multiple_children,
					is_last: child_is_last,
					gutters: child_gutters.clone(),
					is_virtual_root_child: false,
				});
			}
		}
		result
	}

	fn apply_filter(&mut self) {
		if !self.filtered_nodes.is_empty() {
			self.last_selected_id = self
				.filtered_nodes
				.get(self.selected_index)
				.map(|node| entry_id(&node.node.entry))
				.or_else(|| self.last_selected_id.clone());
		}
		let search_tokens: Vec<String> = self
			.search_query
			.to_lowercase()
			.split_whitespace()
			.filter(|token| !token.is_empty())
			.map(str::to_string)
			.collect();
		let current_leaf = self.current_leaf_id.clone();
		let filter_mode = self.filter_mode;
		let mut filtered: Vec<FlatNode> = self
			.flat_nodes
			.iter()
			.filter(|flat_node| {
				let entry = &flat_node.node.entry;
				let kind = entry_type(entry);
				if kind == "usage" {
					return false;
				}
				let is_current_leaf = current_leaf.as_deref() == entry.get("id").and_then(Value::as_str);
				if kind == "message"
					&& !is_current_leaf
					&& let Some(message) = entry.get("message").and_then(Value::as_object)
					&& message.get("role").and_then(Value::as_str) == Some("assistant")
				{
					let has_text = has_text_content(message.get("content"));
					let stop_reason = message.get("stopReason").and_then(Value::as_str);
					let is_error_or_aborted = stop_reason.is_some_and(|reason| reason != "stop" && reason != "toolUse");
					if !has_text && !is_error_or_aborted {
						return false;
					}
				}
				let is_settings_entry = matches!(
					kind,
					"label" | "context_edit" | "custom" | "model_change" | "thinking_level_change" | "session_info"
				);
				let passes_filter = match filter_mode {
					FilterMode::UserOnly => {
						kind == "message"
							&& entry
								.get("message")
								.and_then(Value::as_object)
								.and_then(|message| message.get("role"))
								.and_then(Value::as_str) == Some("user")
					}
					FilterMode::NoTools => {
						!is_settings_entry
							&& !(kind == "message"
								&& entry
									.get("message")
									.and_then(Value::as_object)
									.and_then(|message| message.get("role"))
									.and_then(Value::as_str) == Some("toolResult"))
					}
					FilterMode::LabeledOnly => flat_node.node.label.is_some(),
					FilterMode::All => true,
					FilterMode::Default => !is_settings_entry,
				};
				if !passes_filter {
					return false;
				}
				if !search_tokens.is_empty() {
					let node_text = self.get_searchable_text(&flat_node.node).to_lowercase();
					return search_tokens.iter().all(|token| node_text.contains(token));
				}
				true
			})
			.cloned()
			.collect();
		if !self.folded_nodes.is_empty() {
			let mut skip_set: HashSet<String> = HashSet::new();
			for flat_node in &self.flat_nodes {
				let id = entry_id(&flat_node.node.entry);
				if let Some(parent_id) = entry_parent_id(&flat_node.node.entry)
					&& (self.folded_nodes.contains(&parent_id) || skip_set.contains(&parent_id))
				{
					skip_set.insert(id);
				}
			}
			filtered.retain(|flat_node| !skip_set.contains(&entry_id(&flat_node.node.entry)));
		}
		self.filtered_nodes = filtered;
		self.recalculate_visual_structure();
		if let Some(last_id) = self.last_selected_id.clone() {
			self.selected_index = self.find_nearest_visible_index(Some(&last_id));
		} else if self.selected_index >= self.filtered_nodes.len() {
			self.selected_index = self.filtered_nodes.len().saturating_sub(1);
		}
		if !self.filtered_nodes.is_empty() {
			self.last_selected_id = self
				.filtered_nodes
				.get(self.selected_index)
				.map(|node| entry_id(&node.node.entry))
				.or_else(|| self.last_selected_id.clone());
		}
	}

	fn recalculate_visual_structure(&mut self) {
		if self.filtered_nodes.is_empty() {
			return;
		}
		let visible_ids: HashSet<String> = self
			.filtered_nodes
			.iter()
			.map(|node| entry_id(&node.node.entry))
			.collect();
		let entry_map: HashMap<String, usize> = self
			.flat_nodes
			.iter()
			.enumerate()
			.map(|(index, node)| (entry_id(&node.node.entry), index))
			.collect();
		let find_visible_ancestor = |node_id: &str| -> Option<String> {
			let mut current_id = entry_map
				.get(node_id)
				.and_then(|index| entry_parent_id(&self.flat_nodes[*index].node.entry));
			while let Some(id) = current_id.clone() {
				if visible_ids.contains(&id) {
					return Some(id);
				}
				current_id = entry_map
					.get(&id)
					.and_then(|index| entry_parent_id(&self.flat_nodes[*index].node.entry));
			}
			None
		};
		let mut visible_parent: HashMap<String, Option<String>> = HashMap::new();
		let mut visible_children: HashMap<Option<String>, Vec<String>> = HashMap::new();
		visible_children.insert(None, Vec::new());
		for flat_node in &self.filtered_nodes {
			let node_id = entry_id(&flat_node.node.entry);
			let ancestor_id = find_visible_ancestor(&node_id);
			visible_parent.insert(node_id.clone(), ancestor_id.clone());
			visible_children.entry(ancestor_id).or_default().push(node_id);
		}
		let visible_root_ids = visible_children.get(&None).cloned().unwrap_or_default();
		self.multiple_roots = visible_root_ids.len() > 1;
		let filtered_map: HashMap<String, usize> = self
			.filtered_nodes
			.iter()
			.enumerate()
			.map(|(index, node)| (entry_id(&node.node.entry), index))
			.collect();
		enum StackItem {
			Enter {
				node_id: String,
				indent: usize,
				just_branched: bool,
				show_connector: bool,
				is_last: bool,
				gutters: Vec<GutterInfo>,
				is_virtual_root_child: bool,
			},
		}
		let mut stack: Vec<StackItem> = Vec::new();
		for (i, root_id) in visible_root_ids.iter().enumerate().rev() {
			let is_last = i == visible_root_ids.len() - 1;
			stack.push(StackItem::Enter {
				node_id: root_id.clone(),
				indent: if self.multiple_roots { 1 } else { 0 },
				just_branched: self.multiple_roots,
				show_connector: self.multiple_roots,
				is_last,
				gutters: Vec::new(),
				is_virtual_root_child: self.multiple_roots,
			});
		}
		while let Some(StackItem::Enter {
			node_id,
			indent,
			just_branched,
			show_connector,
			is_last,
			gutters,
			is_virtual_root_child,
		}) = stack.pop()
		{
			let Some(index) = filtered_map.get(&node_id).copied() else {
				continue;
			};
			{
				let flat_node = &mut self.filtered_nodes[index];
				flat_node.indent = indent;
				flat_node.show_connector = show_connector;
				flat_node.is_last = is_last;
				flat_node.gutters = gutters.clone();
				flat_node.is_virtual_root_child = is_virtual_root_child;
			}
			let children = visible_children.get(&Some(node_id)).cloned().unwrap_or_default();
			let multiple_children = children.len() > 1;
			let child_indent = if multiple_children || (just_branched && indent > 0) {
				indent + 1
			} else {
				indent
			};
			let connector_displayed = show_connector && !is_virtual_root_child;
			let current_display_indent = if self.multiple_roots {
				indent.saturating_sub(1)
			} else {
				indent
			};
			let connector_position = current_display_indent.saturating_sub(1);
			let child_gutters = if connector_displayed {
				let mut gutters = gutters.clone();
				gutters.push(GutterInfo {
					position: connector_position,
					show: !is_last,
				});
				gutters
			} else {
				gutters
			};
			for (i, child_id) in children.iter().enumerate().rev() {
				let child_is_last = i == children.len() - 1;
				stack.push(StackItem::Enter {
					node_id: child_id.clone(),
					indent: child_indent,
					just_branched: multiple_children,
					show_connector: multiple_children,
					is_last: child_is_last,
					gutters: child_gutters.clone(),
					is_virtual_root_child: false,
				});
			}
		}
		self.visible_parent_map = visible_parent;
		self.visible_children_map = visible_children;
	}

	fn get_searchable_text(&self, node: &SessionTreeNode) -> String {
		let entry = &node.entry;
		let mut parts: Vec<String> = Vec::new();
		if let Some(label) = &node.label {
			parts.push(label.clone());
		}
		let kind = entry_type(entry);
		match kind {
			"message" => {
				if let Some(message) = entry.get("message").and_then(Value::as_object) {
					let role = message.get("role").and_then(Value::as_str).unwrap_or("");
					parts.push(role.to_string());
					if let Some(content) = message.get("content") {
						parts.push(take_chars(&extract_full_content(Some(content)), 200));
					}
					if role == "bashExecution"
						&& let Some(command) = message.get("command").and_then(Value::as_str)
					{
						parts.push(command.to_string());
					}
				}
			}
			"custom_message" => {
				parts.push(entry_str(entry, "customType").to_string());
				match entry.get("content") {
					Some(Value::String(text)) => parts.push(text.clone()),
					Some(other) => parts.push(take_chars(&extract_full_content(Some(other)), 200)),
					None => {}
				}
			}
			"compaction" => parts.push("compaction".to_string()),
			"branch_summary" => {
				parts.push("branch summary".to_string());
				parts.push(entry_str(entry, "summary").to_string());
			}
			"session_info" => {
				parts.push("title".to_string());
				if let Some(name) = entry.get("name").and_then(Value::as_str) {
					parts.push(name.to_string());
				}
			}
			"model_change" => {
				parts.push("model".to_string());
				parts.push(entry_str(entry, "modelId").to_string());
			}
			"thinking_level_change" => {
				parts.push("thinking".to_string());
				parts.push(entry_str(entry, "thinkingLevel").to_string());
			}
			"custom" => {
				parts.push("custom".to_string());
				parts.push(entry_str(entry, "customType").to_string());
			}
			"context_edit" => {
				parts.push("context edit".to_string());
				parts.push(
					if entry.get("replacement").is_some_and(Value::is_null) {
						"omit"
					} else {
						"replace"
					}
					.to_string(),
				);
				parts.push(entry_str(entry, "targetId").to_string());
			}
			"label" => {
				parts.push("label".to_string());
				parts.push(entry.get("label").and_then(Value::as_str).unwrap_or("").to_string());
			}
			_ => {}
		}
		parts.join(" ")
	}

	pub fn get_search_query(&self) -> &str {
		&self.search_query
	}

	pub fn get_selected_node(&self) -> Option<&SessionTreeNode> {
		self.filtered_nodes.get(self.selected_index).map(|node| &node.node)
	}

	pub fn copy_selected(&mut self) {
		let text = self.get_selected_node().and_then(|node| self.get_entry_copy_text(node));
		self.pending_copy = Some(text);
	}

	fn take_copy(&mut self) -> Option<Option<String>> {
		self.pending_copy.take()
	}

	fn take_select(&mut self) -> Option<String> {
		self.pending_select.take()
	}

	fn take_cancel(&mut self) -> bool {
		std::mem::take(&mut self.pending_cancel)
	}

	fn take_label_edit(&mut self) -> Option<(String, Option<String>)> {
		self.pending_label_edit.take()
	}

	pub fn update_node_label(&mut self, entry_id: &str, label: Option<String>, label_timestamp: Option<String>) {
		for flat_node in &mut self.flat_nodes {
			if entry_id_fn(&flat_node.node.entry) == entry_id {
				flat_node.node.label = label.clone();
				flat_node.node.label_timestamp = label.map(|_| label_timestamp.unwrap_or_else(now_iso));
				break;
			}
		}
	}

	fn status_labels(&self) -> String {
		let mut labels = self.filter_mode.status_label().to_string();
		if self.show_label_timestamps {
			labels.push_str(" [+label time]");
		}
		labels
	}

	fn get_entry_display_text(&self, node: &SessionTreeNode, is_selected: bool) -> String {
		let entry = &node.entry;
		let th = theme();
		let result = match entry_type(entry) {
			"message" => {
				let Some(message) = entry.get("message").and_then(Value::as_object) else {
					return String::new();
				};
				let role = message.get("role").and_then(Value::as_str).unwrap_or("");
				match role {
					"user" => {
						let content =
							normalize_single_line(&take_chars(&extract_full_content(message.get("content")), 200));
						format!("{}{}", th.fg("accent", "user: "), content)
					}
					"assistant" => {
						let text_content =
							normalize_single_line(&take_chars(&extract_full_content(message.get("content")), 200));
						if !text_content.is_empty() {
							format!("{}{}", th.fg("success", "assistant: "), text_content)
						} else if message.get("stopReason").and_then(Value::as_str) == Some("aborted") {
							format!("{}{}", th.fg("success", "assistant: "), th.fg("muted", "(aborted)"))
						} else if let Some(error_message) = message.get("errorMessage").and_then(Value::as_str) {
							let err_msg = take_chars(&normalize_single_line(error_message), 80);
							format!("{}{}", th.fg("success", "assistant: "), th.fg("error", &err_msg))
						} else {
							format!("{}{}", th.fg("success", "assistant: "), th.fg("muted", "(no content)"))
						}
					}
					"toolResult" => {
						let tool_call = message
							.get("toolCallId")
							.and_then(Value::as_str)
							.and_then(|id| self.tool_call_map.get(id));
						if let Some(tool_call) = tool_call {
							th.fg("muted", &self.format_tool_call(&tool_call.name, &tool_call.arguments))
						} else {
							let tool_name = message.get("toolName").and_then(Value::as_str).unwrap_or("tool");
							th.fg("muted", &format!("[{tool_name}]"))
						}
					}
					"bashExecution" => {
						let command = message.get("command").and_then(Value::as_str).unwrap_or("");
						th.fg("dim", &format!("[bash]: {}", normalize_single_line(command)))
					}
					other => th.fg("dim", &format!("[{other}]")),
				}
			}
			"custom_message" => {
				let content = match entry.get("content") {
					Some(Value::String(text)) => text.clone(),
					Some(_) => {
						let blocks = entry
							.get("content")
							.and_then(Value::as_array)
							.cloned()
							.unwrap_or_default();
						blocks
							.iter()
							.filter_map(|block| {
								block
									.as_object()
									.filter(|object| object.get("type").and_then(Value::as_str) == Some("text"))
									.and_then(|object| object.get("text").and_then(Value::as_str))
									.map(str::to_string)
							})
							.collect::<Vec<_>>()
							.join("")
					}
					None => String::new(),
				};
				format!(
					"{}{}",
					th.fg("customMessageLabel", &format!("[{}]: ", entry_str(entry, "customType"))),
					normalize_single_line(&content)
				)
			}
			"compaction" => {
				let tokens_before = entry.get("tokensBefore").and_then(Value::as_f64).unwrap_or(0.0);
				let tokens = (tokens_before / 1000.0).round() as i64;
				th.fg("borderAccent", &format!("[compaction: {tokens}k tokens]"))
			}
			"branch_summary" => format!(
				"{}{}",
				th.fg("warning", "[branch summary]: "),
				normalize_single_line(entry_str(entry, "summary"))
			),
			"model_change" => th.fg("dim", &format!("[model: {}]", entry_str(entry, "modelId"))),
			"thinking_level_change" => th.fg("dim", &format!("[thinking: {}]", entry_str(entry, "thinkingLevel"))),
			"custom" => th.fg("dim", &format!("[custom: {}]", entry_str(entry, "customType"))),
			"context_edit" => {
				let action = if entry.get("replacement").is_some_and(Value::is_null) {
					"omit"
				} else {
					"replace"
				};
				th.fg("dim", &format!("[context {action}: {}]", entry_str(entry, "targetId")))
			}
			"label" => {
				let label = entry.get("label").and_then(Value::as_str).unwrap_or("(cleared)");
				th.fg("dim", &format!("[label: {label}]"))
			}
			"session_info" => match entry.get("name").and_then(Value::as_str) {
				Some(name) => format!(
					"{}{}{}",
					th.fg("dim", "[title: "),
					th.fg("dim", name),
					th.fg("dim", "]")
				),
				None => format!(
					"{}{}{}",
					th.fg("dim", "[title: "),
					th.italic(&th.fg("dim", "empty")),
					th.fg("dim", "]")
				),
			},
			_ => String::new(),
		};
		if is_selected { th.bold(&result) } else { result }
	}

	fn get_entry_copy_text(&self, node: &SessionTreeNode) -> Option<String> {
		let entry = &node.entry;
		let text: Option<String> = match entry_type(entry) {
			"message" => entry.get("message").and_then(Value::as_object).and_then(|message| {
				let role = message.get("role").and_then(Value::as_str).unwrap_or("");
				if role == "bashExecution" {
					message.get("command").and_then(Value::as_str).map(str::to_string)
				} else if let Some(content) = message.get("content") {
					let extracted = extract_full_content(Some(content));
					if extracted.is_empty() && role == "assistant" {
						message.get("errorMessage").and_then(Value::as_str).map(str::to_string)
					} else {
						Some(extracted)
					}
				} else {
					None
				}
			}),
			"custom_message" => Some(extract_full_content(entry.get("content"))),
			"compaction" | "branch_summary" => entry.get("summary").and_then(Value::as_str).map(str::to_string),
			_ => None,
		};
		text.filter(|text| !text.trim().is_empty())
	}

	fn format_tool_call(&self, name: &str, args: &serde_json::Map<String, Value>) -> String {
		let shorten = |path: &str| shorten_home_path(path, None);
		match name {
			"read" => {
				let path = shorten(&value_or(args, &["path", "file_path"]));
				format!(
					"[read: {}{}]",
					path,
					format_read_line_range(args.get("offset"), args.get("limit"))
				)
			}
			"write" => format!("[write: {}]", shorten(&value_or(args, &["path", "file_path"]))),
			"edit" => format!("[edit: {}]", shorten(&value_or(args, &["path", "file_path"]))),
			"bash" => {
				let raw_cmd = args.get("command").and_then(Value::as_str).unwrap_or("").to_string();
				let normalized = normalize_single_line(&raw_cmd);
				let cmd = take_chars(&normalized, 50);
				format!("[bash: {cmd}{}]", if raw_cmd.chars().count() > 50 { "..." } else { "" })
			}
			"grep" => {
				let pattern = args.get("pattern").and_then(Value::as_str).unwrap_or("");
				let path = shorten(&default_path(args));
				format!("[grep: /{pattern}/ in {path}]")
			}
			"find" => {
				let pattern = args.get("pattern").and_then(Value::as_str).unwrap_or("");
				let path = shorten(&default_path(args));
				format!("[find: {pattern} in {path}]")
			}
			"ls" => format!("[ls: {}]", shorten(&default_path(args))),
			_ => {
				let value = Value::Object(args.clone());
				let args_str = serde_json::to_string(&value).unwrap_or_default();
				let truncated = take_chars(&args_str, 40);
				format!(
					"[{name}: {truncated}{}]",
					if args_str.chars().count() > 40 { "..." } else { "" }
				)
			}
		}
	}

	fn is_foldable(&self, entry_id: &str) -> bool {
		let children = self.visible_children_map.get(&Some(entry_id.to_string()));
		if children.is_none_or(Vec::is_empty) {
			return false;
		}
		let parent_id = self.visible_parent_map.get(entry_id);
		match parent_id {
			None | Some(None) => true,
			Some(Some(parent)) => self
				.visible_children_map
				.get(&Some(parent.clone()))
				.is_some_and(|siblings| siblings.len() > 1),
		}
	}

	fn find_branch_segment_start(&self, direction_up: bool) -> usize {
		let Some(selected_id) = self
			.filtered_nodes
			.get(self.selected_index)
			.map(|node| entry_id(&node.node.entry))
		else {
			return self.selected_index;
		};
		let index_by_id: HashMap<String, usize> = self
			.filtered_nodes
			.iter()
			.enumerate()
			.map(|(index, node)| (entry_id(&node.node.entry), index))
			.collect();
		let mut current_id = selected_id;
		if !direction_up {
			loop {
				let children = self
					.visible_children_map
					.get(&Some(current_id.clone()))
					.cloned()
					.unwrap_or_default();
				if children.is_empty() {
					return index_by_id.get(&current_id).copied().unwrap_or(self.selected_index);
				}
				if children.len() > 1 {
					return index_by_id.get(&children[0]).copied().unwrap_or(self.selected_index);
				}
				current_id = children[0].clone();
			}
		}
		loop {
			let parent_id = self.visible_parent_map.get(&current_id).cloned().flatten();
			let Some(parent_id) = parent_id else {
				return index_by_id.get(&current_id).copied().unwrap_or(self.selected_index);
			};
			let children = self
				.visible_children_map
				.get(&Some(parent_id.clone()))
				.cloned()
				.unwrap_or_default();
			if children.len() > 1 {
				let segment_start = index_by_id.get(&current_id).copied().unwrap_or(self.selected_index);
				if segment_start < self.selected_index {
					return segment_start;
				}
			}
			current_id = parent_id;
		}
	}

	fn handle_input_impl(&mut self, key_data: &str) {
		let kb = get_keybindings();
		if kb.matches(key_data, "tui.select.up") {
			if !self.filtered_nodes.is_empty() {
				self.selected_index = if self.selected_index == 0 {
					self.filtered_nodes.len() - 1
				} else {
					self.selected_index - 1
				};
			}
		} else if kb.matches(key_data, "tui.select.down") {
			if !self.filtered_nodes.is_empty() {
				self.selected_index = if self.selected_index == self.filtered_nodes.len() - 1 {
					0
				} else {
					self.selected_index + 1
				};
			}
		} else if kb.matches(key_data, "app.tree.foldOrUp") {
			let current_id = self
				.filtered_nodes
				.get(self.selected_index)
				.map(|node| entry_id(&node.node.entry));
			if let Some(id) = current_id
				&& self.is_foldable(&id)
				&& !self.folded_nodes.contains(&id)
			{
				self.folded_nodes.insert(id);
				self.apply_filter();
			} else {
				self.selected_index = self.find_branch_segment_start(true);
			}
		} else if kb.matches(key_data, "app.tree.unfoldOrDown") {
			let current_id = self
				.filtered_nodes
				.get(self.selected_index)
				.map(|node| entry_id(&node.node.entry));
			if let Some(id) = current_id
				&& self.folded_nodes.contains(&id)
			{
				self.folded_nodes.remove(&id);
				self.apply_filter();
			} else {
				self.selected_index = self.find_branch_segment_start(false);
			}
		} else if kb.matches(key_data, "tui.editor.cursorLeft") || kb.matches(key_data, "tui.select.pageUp") {
			self.selected_index = self.selected_index.saturating_sub(self.max_visible_lines);
		} else if kb.matches(key_data, "tui.editor.cursorRight") || kb.matches(key_data, "tui.select.pageDown") {
			self.selected_index =
				(self.selected_index + self.max_visible_lines).min(self.filtered_nodes.len().saturating_sub(1));
		} else if kb.matches(key_data, "tui.select.confirm") {
			if let Some(selected) = self.filtered_nodes.get(self.selected_index) {
				self.pending_select = Some(entry_id(&selected.node.entry));
			}
		} else if kb.matches(key_data, "app.message.copy") {
			self.copy_selected();
		} else if kb.matches(key_data, "tui.select.cancel") {
			if !self.search_query.is_empty() {
				self.search_query.clear();
				self.folded_nodes.clear();
				self.apply_filter();
			} else {
				self.pending_cancel = true;
			}
		} else if kb.matches(key_data, "app.tree.filter.default") {
			self.filter_mode = FilterMode::Default;
			self.folded_nodes.clear();
			self.apply_filter();
		} else if kb.matches(key_data, "app.tree.filter.noTools") {
			self.filter_mode = if self.filter_mode == FilterMode::NoTools {
				FilterMode::Default
			} else {
				FilterMode::NoTools
			};
			self.folded_nodes.clear();
			self.apply_filter();
		} else if kb.matches(key_data, "app.tree.filter.userOnly") {
			self.filter_mode = if self.filter_mode == FilterMode::UserOnly {
				FilterMode::Default
			} else {
				FilterMode::UserOnly
			};
			self.folded_nodes.clear();
			self.apply_filter();
		} else if kb.matches(key_data, "app.tree.filter.labeledOnly") {
			self.filter_mode = if self.filter_mode == FilterMode::LabeledOnly {
				FilterMode::Default
			} else {
				FilterMode::LabeledOnly
			};
			self.folded_nodes.clear();
			self.apply_filter();
		} else if kb.matches(key_data, "app.tree.filter.all") {
			self.filter_mode = if self.filter_mode == FilterMode::All {
				FilterMode::Default
			} else {
				FilterMode::All
			};
			self.folded_nodes.clear();
			self.apply_filter();
		} else if kb.matches(key_data, "app.tree.filter.cycleBackward") {
			self.filter_mode = self.filter_mode.previous();
			self.folded_nodes.clear();
			self.apply_filter();
		} else if kb.matches(key_data, "app.tree.filter.cycleForward") {
			self.filter_mode = self.filter_mode.next();
			self.folded_nodes.clear();
			self.apply_filter();
		} else if kb.matches(key_data, "tui.editor.deleteCharBackward") {
			if !self.search_query.is_empty() {
				let mut chars: Vec<char> = self.search_query.chars().collect();
				chars.pop();
				self.search_query = chars.into_iter().collect();
				self.folded_nodes.clear();
				self.apply_filter();
			}
		} else if kb.matches(key_data, "app.tree.editLabel") {
			if let Some(selected) = self.filtered_nodes.get(self.selected_index) {
				self.pending_label_edit = Some((entry_id(&selected.node.entry), selected.node.label.clone()));
			}
		} else if kb.matches(key_data, "app.tree.toggleLabelTimestamp") {
			self.show_label_timestamps = !self.show_label_timestamps;
		} else if let Some(printable) = decode_printable_key(key_data) {
			self.search_query.push_str(&printable);
			self.folded_nodes.clear();
			self.apply_filter();
		} else {
			let has_control = key_data
				.chars()
				.any(|ch| (ch as u32) < 32 || (ch as u32) == 0x7f || ((ch as u32) >= 0x80 && (ch as u32) <= 0x9f));
			if !has_control && !key_data.is_empty() {
				self.search_query.push_str(key_data);
				self.folded_nodes.clear();
				self.apply_filter();
			}
		}
	}

	pub fn handle_input(&mut self, key_data: &str) {
		self.handle_input_impl(key_data);
	}
}

fn entry_id_fn(entry: &serde_json::Map<String, Value>) -> String {
	entry_str(entry, "id").to_string()
}

fn value_or(args: &serde_json::Map<String, Value>, keys: &[&str]) -> String {
	for key in keys {
		if let Some(value) = args.get(*key)
			&& !matches!(value, Value::Null)
		{
			let text = value_text(Some(value));
			if !text.is_empty() {
				return text;
			}
		}
	}
	String::new()
}

fn default_path(args: &serde_json::Map<String, Value>) -> String {
	let value = value_or(args, &["path"]);
	if value.is_empty() { ".".to_string() } else { value }
}

impl Component for TreeList {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = Vec::new();
		if self.filtered_nodes.is_empty() {
			lines.push(truncate_to_width(
				&theme().fg("muted", "  No entries found"),
				width,
				"",
				false,
			));
			lines.push(truncate_to_width(
				&theme().fg("muted", &format!("  (0/0){}", self.status_labels())),
				width,
				"",
				false,
			));
			return lines;
		}
		let start_index = self
			.selected_index
			.saturating_sub(self.max_visible_lines / 2)
			.min(self.filtered_nodes.len().saturating_sub(self.max_visible_lines));
		let end_index = (start_index + self.max_visible_lines).min(self.filtered_nodes.len());
		let mut rendered_rows = Vec::new();
		for i in start_index..end_index {
			let flat_node = self.filtered_nodes[i].clone();
			let entry = &flat_node.node.entry;
			let is_selected = i == self.selected_index;
			let th = theme();
			let cursor = if is_selected {
				th.fg("accent", "› ")
			} else {
				"  ".to_string()
			};
			let display_indent = if self.multiple_roots {
				flat_node.indent.saturating_sub(1)
			} else {
				flat_node.indent
			};
			let connector = if flat_node.show_connector && !flat_node.is_virtual_root_child {
				if flat_node.is_last { "└─ " } else { "├─ " }
			} else {
				""
			};
			let connector_position = if connector.is_empty() {
				None
			} else {
				Some(display_indent.saturating_sub(1) as isize)
			};
			let total_chars = display_indent * 3;
			let is_folded = self.folded_nodes.contains(&entry_id(entry));
			let mut prefix_chars: Vec<String> = Vec::new();
			for i in 0..total_chars {
				let level = i / 3;
				let pos_in_level = i % 3;
				if let Some(gutter) = flat_node.gutters.iter().find(|gutter| gutter.position == level) {
					if pos_in_level == 0 {
						prefix_chars.push(if gutter.show { "│" } else { " " }.to_string());
					} else {
						prefix_chars.push(" ".to_string());
					}
				} else if connector_position == Some(level as isize) {
					if pos_in_level == 0 {
						prefix_chars.push(if flat_node.is_last { "└" } else { "├" }.to_string());
					} else if pos_in_level == 1 {
						let foldable = self.is_foldable(&entry_id(entry));
						prefix_chars.push(
							if is_folded {
								"⊞"
							} else if foldable {
								"⊟"
							} else {
								"─"
							}
							.to_string(),
						);
					} else {
						prefix_chars.push(" ".to_string());
					}
				} else {
					prefix_chars.push(" ".to_string());
				}
			}
			let prefix = prefix_chars.join("");
			let shows_fold_in_connector = flat_node.show_connector && !flat_node.is_virtual_root_child;
			let fold_marker = if is_folded && !shows_fold_in_connector {
				th.fg("accent", "⊞ ")
			} else {
				String::new()
			};
			let path_marker = if self.active_path_ids.contains(&entry_id(entry)) {
				th.fg("accent", "• ")
			} else {
				String::new()
			};
			let label = flat_node
				.node
				.label
				.as_ref()
				.map(|label| th.fg("warning", &format!("[{label}] ")))
				.unwrap_or_default();
			let label_timestamp = if self.show_label_timestamps
				&& flat_node.node.label.is_some()
				&& let Some(timestamp) = &flat_node.node.label_timestamp
			{
				th.fg("muted", &format!("{} ", format_label_timestamp(timestamp)))
			} else {
				String::new()
			};
			let content = self.get_entry_display_text(&flat_node.node, is_selected);
			let prefix_part = format!("{}{}{}", th.fg("dim", &prefix), fold_marker, path_marker);
			let anchor_col = visible_width(&prefix_part);
			let body = format!("{prefix_part}{label}{label_timestamp}{content}");
			let body_width = visible_width(&body);
			let (gutter, body) = if is_selected {
				(th.bg("selectedBg", &cursor), th.bg("selectedBg", &body))
			} else {
				(cursor, body)
			};
			rendered_rows.push(HorizontalViewportRow {
				gutter,
				body,
				anchor_col,
				body_width,
				is_selected,
			});
		}
		lines.extend(render_horizontal_viewport(&rendered_rows, width));
		lines.push(truncate_to_width(
			&theme().fg(
				"muted",
				&format!(
					"  ({}/{}){}",
					self.selected_index + 1,
					self.filtered_nodes.len(),
					self.status_labels()
				),
			),
			width,
			"",
			false,
		));
		lines
	}

	fn invalidate(&mut self) {}

	fn handle_input(&mut self, data: &str) {
		self.handle_input_impl(data);
	}

	fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		None
	}
}

fn render_tree_help(width: usize) -> Vec<String> {
	const ITEMS: &[(&[&str], &str, bool)] = &[
		(&["tui.select.up", "tui.select.down"], "move", false),
		(&["tui.editor.cursorLeft", "tui.editor.cursorRight"], "page", false),
		(&["app.tree.foldOrUp", "app.tree.unfoldOrDown"], "branch", false),
		(&["app.message.copy"], "copy", false),
		(&["app.tree.editLabel"], "label", false),
		(&["app.tree.toggleLabelTimestamp"], "label time", false),
		(
			&[
				"app.tree.filter.default",
				"app.tree.filter.noTools",
				"app.tree.filter.userOnly",
				"app.tree.filter.labeledOnly",
				"app.tree.filter.all",
			],
			"filters",
			true,
		),
		(
			&["app.tree.filter.cycleForward", "app.tree.filter.cycleBackward"],
			"cycle",
			true,
		),
	];
	let items: Vec<String> = ITEMS
		.iter()
		.map(|(keys, label, label_first)| {
			let text = format_help_keys(keys);
			if text.is_empty() {
				(*label).to_string()
			} else if *label_first {
				format!("{label} {text}")
			} else {
				format!("{text} {label}")
			}
		})
		.collect();
	let available_width = width.max(1);
	let indent = "  ";
	let separator = " · ";
	let mut lines: Vec<String> = Vec::new();
	let mut current_line = String::new();
	for item in items {
		let with_indent = format!("{indent}{item}");
		let candidate = if current_line.is_empty() {
			if visible_width(&with_indent) <= available_width {
				with_indent.clone()
			} else {
				item.clone()
			}
		} else {
			format!("{current_line}{separator}{item}")
		};
		if current_line.is_empty() || visible_width(&candidate) <= available_width {
			current_line = candidate;
			continue;
		}
		lines.extend(wrap_text_with_ansi(current_line.trim_end(), available_width));
		current_line = if visible_width(&with_indent) <= available_width {
			with_indent
		} else {
			item
		};
	}
	if !current_line.is_empty() {
		lines.extend(wrap_text_with_ansi(current_line.trim_end(), available_width));
	}
	let th = theme();
	lines.into_iter().map(|line| th.fg("muted", &line)).collect()
}

fn format_help_keys(keybindings: &[&str]) -> String {
	let kb = get_keybindings();
	let mut keys = Vec::new();
	for keybinding in keybindings {
		if let Some(key) = kb.get_keys(keybinding).first() {
			keys.push(key.clone());
		}
	}
	if keys.is_empty() {
		return String::new();
	}
	let formatted = format_key_text(&compact_raw_keys(&keys), KeyTextFormatOptions::default());
	formatted
		.replace("pageUp", "pgup")
		.replace("pageDown", "pgdn")
		.replace("up", "↑")
		.replace("down", "↓")
		.replace("left", "←")
		.replace("right", "→")
}

fn compact_raw_keys(keys: &[String]) -> String {
	if keys.len() == 1 {
		return keys[0].clone();
	}
	let parts: Vec<(&str, &str)> = keys
		.iter()
		.map(|key| match key.rfind('+') {
			Some(index) => (&key[..=index], &key[index + 1..]),
			None => ("", key.as_str()),
		})
		.collect();
	let prefix = parts[0].0;
	if !prefix.is_empty() && parts.iter().all(|(part_prefix, _)| *part_prefix == prefix) {
		format!(
			"{}{}",
			prefix,
			parts.iter().map(|(_, suffix)| *suffix).collect::<Vec<_>>().join("/")
		)
	} else {
		keys.join("/")
	}
}

fn render_search_line(search_query: &str, focused: bool, width: usize) -> Vec<String> {
	if width == 0 {
		return vec![String::new()];
	}
	let th = theme();
	let line = if !search_query.is_empty() {
		format!(
			"  {} {}",
			th.fg("muted", "Type to search:"),
			th.fg("accent", search_query)
		)
	} else {
		format!("  {} ", th.fg("muted", "Type to search:"))
	};
	if !focused {
		return vec![truncate_to_width(&line, width, "", false)];
	}
	let content = truncate_to_width(&line, width.saturating_sub(1), "", false);
	vec![format!("{content}{CURSOR_MARKER}\x1b[7m \x1b[27m")]
}

/// Label input component shown when editing a label.
pub struct LabelInput {
	entry_id: String,
	input: Input,
}

impl LabelInput {
	fn new(entry_id: &str, current_label: Option<&str>) -> Self {
		let mut input = Input::default();
		if let Some(label) = current_label
			&& !label.is_empty()
		{
			input.set_value(label);
		}
		Self {
			entry_id: entry_id.to_string(),
			input,
		}
	}

	fn set_focused(&mut self, value: bool) {
		self.input.focused = value;
	}
}

impl Component for LabelInput {
	fn render(&mut self, width: usize) -> Vec<String> {
		let th = theme();
		let indent = "  ";
		let available_width = width.saturating_sub(indent.len());
		let mut lines = Vec::new();
		lines.push(truncate_to_width(
			&format!("{indent}{}", th.fg("muted", "Label (empty to remove):")),
			width,
			"",
			false,
		));
		for line in self.input.render(available_width) {
			lines.push(truncate_to_width(&format!("{indent}{line}"), width, "", false));
		}
		lines.push(truncate_to_width(
			&format!(
				"{indent}{}  {}",
				key_hint("tui.select.confirm", "save"),
				key_hint("tui.select.cancel", "cancel")
			),
			width,
			"",
			false,
		));
		lines
	}

	fn invalidate(&mut self) {}

	fn handle_input(&mut self, key_data: &str) {
		self.input.handle_input(key_data);
	}
}

type LabelChangeCallback = Box<dyn FnMut(String, Option<String>)>;

/// Component that renders a session tree selector for navigation.
pub struct TreeSelectorComponent {
	tree_list: TreeList,
	on_select: Box<dyn FnMut(String)>,
	on_cancel: Box<dyn FnMut()>,
	on_label_change: Option<LabelChangeCallback>,
	pub on_copy: Option<Box<dyn FnMut(Option<String>)>>,
	label_input: Option<LabelInput>,
	focused: bool,
}

impl TreeSelectorComponent {
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		tree: Vec<SessionTreeNode>,
		current_leaf_id: Option<&str>,
		terminal_height: usize,
		on_select: Box<dyn FnMut(String)>,
		mut on_cancel: Box<dyn FnMut()>,
		on_label_change: Option<LabelChangeCallback>,
		initial_selected_id: Option<&str>,
		initial_filter_mode: Option<FilterMode>,
	) -> Self {
		let is_empty = tree.is_empty();
		let max_visible_lines = (terminal_height / 2).max(5);
		let tree_list = TreeList::new(
			tree,
			current_leaf_id,
			max_visible_lines,
			initial_selected_id,
			initial_filter_mode,
		);
		if is_empty {
			// Reference schedules this with setTimeout(100); no host timer seam is available yet.
			(on_cancel)();
		}
		Self {
			tree_list,
			on_select,
			on_cancel,
			on_label_change,
			on_copy: None,
			label_input: None,
			focused: false,
		}
	}

	pub fn focused(&self) -> bool {
		self.focused
	}

	pub fn set_focused(&mut self, value: bool) {
		self.focused = value;
		if let Some(label_input) = &mut self.label_input {
			label_input.set_focused(value);
		}
	}

	fn show_label_input(&mut self, entry_id: &str, current_label: Option<String>) {
		let mut label_input = LabelInput::new(entry_id, current_label.as_deref());
		label_input.set_focused(self.focused);
		self.label_input = Some(label_input);
	}

	fn hide_label_input(&mut self) {
		self.label_input = None;
	}

	pub fn captures_viewport_input(&self) -> bool {
		self.label_input.is_none()
	}

	pub fn get_tree_list(&self) -> &TreeList {
		&self.tree_list
	}

	pub fn get_tree_list_mut(&mut self) -> &mut TreeList {
		&mut self.tree_list
	}
}

impl Component for TreeSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines: Vec<String> = Vec::new();
		lines.push(String::new());
		lines.extend(DynamicBorder::default().render(width));
		lines.extend(Text::with_padding(theme().bold("  Session Tree"), 1, 0).render(width));
		lines.extend(render_tree_help(width));
		let search_query = self.tree_list.get_search_query().to_owned();
		lines.extend(render_search_line(
			&search_query,
			self.focused && self.label_input.is_none(),
			width,
		));
		lines.extend(DynamicBorder::default().render(width));
		lines.push(String::new());
		if self.label_input.is_none() {
			lines.extend(self.tree_list.render(width));
		} else if let Some(label_input) = &mut self.label_input {
			lines.extend(label_input.render(width));
		}
		lines.push(String::new());
		lines.extend(DynamicBorder::default().render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.tree_list.invalidate();
		if let Some(label_input) = &mut self.label_input {
			label_input.invalidate();
		}
	}

	fn handle_input(&mut self, key_data: &str) {
		let kb = get_keybindings();
		if self.label_input.is_some() {
			if kb.matches(key_data, "tui.select.confirm") {
				let Some(label_input) = self.label_input.take() else {
					return;
				};
				let value = label_input.input.get_value().trim().to_string();
				let label = if value.is_empty() { None } else { Some(value) };
				let id = label_input.entry_id.clone();
				self.tree_list.update_node_label(&id, label.clone(), None);
				if let Some(callback) = &mut self.on_label_change {
					(callback)(id, label);
				}
				self.hide_label_input();
			} else if kb.matches(key_data, "tui.select.cancel") {
				self.hide_label_input();
			} else if let Some(label_input) = &mut self.label_input {
				label_input.handle_input(key_data);
			}
			return;
		}
		self.tree_list.handle_input_impl(key_data);
		if let Some(copy) = self.tree_list.take_copy()
			&& let Some(callback) = &mut self.on_copy
		{
			(callback)(copy);
		}
		if let Some((entry_id, current_label)) = self.tree_list.take_label_edit() {
			self.show_label_input(&entry_id, current_label);
		}
		if let Some(selected_id) = self.tree_list.take_select() {
			(self.on_select)(selected_id);
		}
		if self.tree_list.take_cancel() {
			(self.on_cancel)();
		}
	}

	fn is_focusable(&self) -> bool {
		true
	}

	fn set_focused(&mut self, focused: bool) {
		TreeSelectorComponent::set_focused(self, focused);
	}

	fn focused(&self) -> bool {
		self.focused
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::modes::interactive::theme::theme::init_theme;
	use crate::utils::ansi::strip_ansi;
	use serde_json::{Map, Value, json};

	fn entry(value: Value) -> Map<String, Value> {
		value.as_object().cloned().unwrap_or_default()
	}

	fn node(value: Value, children: Vec<SessionTreeNode>) -> SessionTreeNode {
		SessionTreeNode {
			entry: entry(value),
			children,
			label: None,
			label_timestamp: None,
		}
	}

	fn user_node(id: &str, parent: Option<&str>, text: &str) -> SessionTreeNode {
		node(
			json!({
				"type": "message",
				"id": id,
				"parentId": parent,
				"message": { "role": "user", "content": text }
			}),
			Vec::new(),
		)
	}

	fn assistant_node(id: &str, parent: Option<&str>, text: &str) -> SessionTreeNode {
		node(
			json!({
				"type": "message",
				"id": id,
				"parentId": parent,
				"message": {
					"role": "assistant",
					"content": [{ "type": "text", "text": text }],
					"stopReason": "stop"
				}
			}),
			Vec::new(),
		)
	}

	#[test]
	fn selects_leaf_copies_and_renders_help() {
		init_theme(Some("dark"), false);
		let mut root = user_node("user-1", None, "hello");
		root.children.push(assistant_node("asst-1", Some("user-1"), "hi there"));
		let mut selector = TreeSelectorComponent::new(
			vec![root],
			Some("asst-1"),
			24,
			Box::new(|_| {}),
			Box::new(|| {}),
			None,
			None,
			None,
		);
		assert_eq!(
			selector
				.get_tree_list()
				.get_selected_node()
				.map(|node| entry_id(&node.entry))
				.as_deref(),
			Some("asst-1")
		);
		let rendered = selector
			.render(100)
			.into_iter()
			.map(|line| strip_ansi(&line))
			.collect::<Vec<_>>()
			.join("\n");
		assert!(rendered.contains("assistant: hi there"));
		let copied = std::rc::Rc::new(std::cell::RefCell::new(None));
		let copied_cb = std::rc::Rc::clone(&copied);
		selector.on_copy = Some(Box::new(move |text| *copied_cb.borrow_mut() = Some(text)));
		selector.handle_input("\x18");
		assert_eq!(*copied.borrow(), Some(Some("hi there".to_string())));
		let help = selector
			.render(30)
			.into_iter()
			.map(|line| strip_ansi(&line))
			.collect::<Vec<_>>()
			.join("\n");
		assert!(help.contains("branch"));
		assert!(help.contains("label time"));
	}

	#[test]
	fn cursor_only_when_focused_and_label_input_restores_focus() {
		init_theme(Some("dark"), false);
		let mut selector = TreeSelectorComponent::new(
			vec![user_node("user-1", None, "hello")],
			Some("user-1"),
			24,
			Box::new(|_| {}),
			Box::new(|| {}),
			None,
			None,
			None,
		);
		assert!(!selector.render(80).iter().any(|line| line.contains(CURSOR_MARKER)));
		selector.set_focused(true);
		assert_eq!(
			selector
				.render(80)
				.iter()
				.filter(|line| line.contains(CURSOR_MARKER))
				.count(),
			1
		);
		selector.handle_input("L");
		assert!(!selector.captures_viewport_input());
		let rendered = selector.render(80);
		let cursor_line = rendered.iter().position(|line| line.contains(CURSOR_MARKER)).unwrap();
		assert!(strip_ansi(&rendered[cursor_line - 1]).contains("Label (empty to remove):"));
		selector.handle_input("\x1b");
		assert!(selector.captures_viewport_input());
		let rendered = selector.render(80);
		let cursor_line = rendered.iter().position(|line| line.contains(CURSOR_MARKER)).unwrap();
		assert!(strip_ansi(&rendered[cursor_line]).contains("Type to search:"));
	}
}
