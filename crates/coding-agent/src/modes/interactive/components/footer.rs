//! Port of `packages/coding-agent/src/modes/interactive/components/footer.ts`.

use std::path::Path;
use std::sync::Arc;

use rusty_tui::tui::Component;
use rusty_tui::utils::{truncate_to_width, visible_width};

use crate::core::agent_session::{AgentSession, SessionMessage};
use crate::core::billing::get_billing_label;
use crate::core::experimental::are_experimental_features_enabled;
use crate::core::footer_data_provider::ReadonlyFooterDataProvider;
use crate::core::usage_totals::{UsageTotals, add_usage_to_totals, create_usage_totals};
use crate::modes::interactive::theme::theme::theme;
use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::types::Usage;

pub fn sanitize_status_text(text: &str) -> String {
	let normalized: String = text
		.chars()
		.map(|ch| if matches!(ch, '\r' | '\n' | '\t') { ' ' } else { ch })
		.collect();
	let mut result = String::new();
	let mut previous_space = false;
	for ch in normalized.chars() {
		if ch == ' ' {
			if !previous_space {
				result.push(' ');
			}
			previous_space = true;
		} else {
			result.push(ch);
			previous_space = false;
		}
	}
	result.trim().to_string()
}

pub fn format_tokens(count: f64) -> String {
	if count < 1000.0 {
		format!("{}", count.round() as i64)
	} else if count < 10_000.0 {
		format!("{:.1}k", count / 1000.0)
	} else if count < 1_000_000.0 {
		format!("{}k", (count / 1000.0).round() as i64)
	} else if count < 10_000_000.0 {
		format!("{:.1}M", count / 1_000_000.0)
	} else {
		format!("{}M", (count / 1_000_000.0).round() as i64)
	}
}

pub fn format_cwd_for_footer(cwd: &str, home: Option<&str>) -> String {
	let Some(home) = home.filter(|home| !home.is_empty()) else {
		return cwd.to_string();
	};
	let Ok(cwd_path) = std::fs::canonicalize(cwd) else {
		return cwd.to_string();
	};
	let home_path = std::fs::canonicalize(home).unwrap_or_else(|_| Path::new(home).to_path_buf());
	let Ok(relative) = cwd_path.strip_prefix(&home_path) else {
		return cwd.to_string();
	};
	if relative.as_os_str().is_empty() {
		"~".to_string()
	} else {
		format!("~{}{}", std::path::MAIN_SEPARATOR, relative.to_string_lossy())
	}
}

fn thinking_level_name(level: ModelThinkingLevel) -> &'static str {
	match level {
		ModelThinkingLevel::Off => "off",
		ModelThinkingLevel::Minimal => "minimal",
		ModelThinkingLevel::Low => "low",
		ModelThinkingLevel::Medium => "medium",
		ModelThinkingLevel::High => "high",
		ModelThinkingLevel::Xhigh => "xhigh",
		ModelThinkingLevel::Max => "max",
	}
}

pub struct FooterComponent {
	auto_compact_enabled: bool,
	session: AgentSession,
	footer_data: Arc<dyn ReadonlyFooterDataProvider>,
}

struct FooterSessionStats {
	usage_totals: UsageTotals,
	latest_cache_hit_rate: Option<f64>,
	context_usage: Option<crate::core::agent_session::ContextUsage>,
}

impl FooterComponent {
	pub fn new(session: AgentSession, footer_data: Arc<dyn ReadonlyFooterDataProvider>) -> Self {
		Self {
			auto_compact_enabled: true,
			session,
			footer_data,
		}
	}

	pub fn set_session(&mut self, session: AgentSession) {
		self.session = session;
	}

	pub fn set_auto_compact_enabled(&mut self, enabled: bool) {
		self.auto_compact_enabled = enabled;
	}

	pub fn dispose(&mut self) {}

	fn get_session_stats(&self) -> FooterSessionStats {
		let entries = self
			.session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entries();
		let mut usage_totals = create_usage_totals();
		let mut latest_cache_hit_rate = None;
		for entry in entries {
			let entry_type = entry.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
			if entry_type == "usage" {
				if let Some(usage) = entry
					.get("usage")
					.cloned()
					.and_then(|value| serde_json::from_value::<Usage>(value).ok())
				{
					add_usage_to_totals(&mut usage_totals, &usage);
				}
			} else if entry_type == "message" {
				let Some(message) = entry.get("message").and_then(SessionMessage::from_json) else {
					continue;
				};
				match message {
					SessionMessage::Assistant(assistant) => {
						add_usage_to_totals(&mut usage_totals, &assistant.usage);
						let prompt_tokens =
							assistant.usage.input + assistant.usage.cache_read + assistant.usage.cache_write;
						latest_cache_hit_rate = if prompt_tokens > 0.0 {
							Some((assistant.usage.cache_read / prompt_tokens) * 100.0)
						} else {
							None
						};
					}
					SessionMessage::ToolResult(result) => {
						if let Some(usage) = &result.usage {
							add_usage_to_totals(&mut usage_totals, usage);
						}
					}
					_ => {}
				}
			} else if (entry_type == "branch_summary" || entry_type == "compaction")
				&& let Some(usage) = entry
					.get("usage")
					.cloned()
					.and_then(|value| serde_json::from_value::<Usage>(value).ok())
			{
				add_usage_to_totals(&mut usage_totals, &usage);
			}
		}
		FooterSessionStats {
			usage_totals,
			latest_cache_hit_rate,
			context_usage: self.session.get_context_usage(),
		}
	}
}

impl Component for FooterComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let state = self.session.state();
		let stats = self.get_session_stats();
		let usage = &stats.usage_totals;
		let context_usage = &stats.context_usage;
		let context_window = context_usage
			.as_ref()
			.map(|usage| usage.context_window)
			.unwrap_or(state.model.context_window);
		let context_percent_value = context_usage.as_ref().and_then(|usage| usage.percent).unwrap_or(0.0);
		let context_percent = match context_usage.as_ref().and_then(|usage| usage.percent) {
			Some(percent) => format!("{percent:.1}"),
			None => "?".to_string(),
		};

		let (cwd, session_name) = {
			let manager = self
				.session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(manager.get_cwd().to_string(), manager.get_session_name())
		};
		let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok();
		let mut pwd = format_cwd_for_footer(&cwd, home.as_deref());
		if let Some(branch) = self.footer_data.get_git_branch_value() {
			pwd = format!("{pwd} ({branch})");
		}
		if let Some(session_name) = session_name {
			pwd = format!("{pwd} • {session_name}");
		}

		let mut stats_parts = Vec::new();
		if usage.input != 0.0 {
			stats_parts.push(format!("↑{}", format_tokens(usage.input)));
		}
		if usage.output != 0.0 {
			stats_parts.push(format!("↓{}", format_tokens(usage.output)));
		}
		if usage.cache_read != 0.0 {
			stats_parts.push(format!("R{}", format_tokens(usage.cache_read)));
		}
		if usage.cache_write != 0.0 {
			stats_parts.push(format!("W{}", format_tokens(usage.cache_write)));
		}
		if (usage.cache_read > 0.0 || usage.cache_write > 0.0)
			&& let Some(rate) = stats.latest_cache_hit_rate
		{
			stats_parts.push(format!("CH{rate:.1}%"));
		}
		let billing_label = get_billing_label(
			&self
				.session
				.billing_state
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner()),
			Some(&state.model),
			&|provider| self.session.model_runtime.is_using_subscription(provider),
		);
		if usage.cost != 0.0 || billing_label.is_some() {
			stats_parts.push(format!("${:.3}", usage.cost));
		}
		if let Some(label) = billing_label {
			stats_parts.push(label.to_string());
		}
		let auto_indicator = if self.auto_compact_enabled { " (auto)" } else { "" };
		let context_percent_display = if context_percent == "?" {
			format!("?/{}{}", format_tokens(context_window), auto_indicator)
		} else {
			format!(
				"{}%/{}{}",
				context_percent,
				format_tokens(context_window),
				auto_indicator
			)
		};
		let th = theme();
		let context_percent_str = if context_percent_value > 90.0 {
			th.fg("error", &context_percent_display)
		} else if context_percent_value > 70.0 {
			th.fg("warning", &context_percent_display)
		} else {
			context_percent_display
		};
		stats_parts.push(context_percent_str);
		if are_experimental_features_enabled() {
			stats_parts.push(format!("{} {}", th.fg("dim", "•"), th.bold(&th.fg("warning", "xp"))));
		}
		let mut stats_left = stats_parts.join(" ");
		let mut stats_left_width = visible_width(&stats_left);
		if stats_left_width > width {
			stats_left = truncate_to_width(&stats_left, width, "...", false);
			stats_left_width = visible_width(&stats_left);
		}

		let model_name = state.model.id.clone();
		let mut right_side_without_provider = model_name;
		if state.model.reasoning {
			let thinking_level = state.thinking_level;
			let level = thinking_level_name(thinking_level);
			right_side_without_provider = if thinking_level == ModelThinkingLevel::Off {
				format!("{right_side_without_provider} • thinking off")
			} else {
				format!("{right_side_without_provider} • {level}")
			};
		}
		if let Some(routed) = self.session.routed_model() {
			let level = routed
				.thinking_level
				.map(|level| format!(" • {}", thinking_level_name(level)))
				.unwrap_or_default();
			right_side_without_provider = format!("{right_side_without_provider} → {}{level}", routed.model.id);
		}
		let mut right_side = right_side_without_provider.clone();
		if self.footer_data.get_available_provider_count_value() > 1 {
			right_side = format!("({}) {right_side_without_provider}", state.model.provider);
			if stats_left_width + 2 + visible_width(&right_side) > width {
				right_side = right_side_without_provider;
			}
		}
		let right_side_width = visible_width(&right_side);
		let min_padding = 2usize;
		let total_needed = stats_left_width + min_padding + right_side_width;
		let remainder = if total_needed <= width {
			let padding = " ".repeat(width.saturating_sub(stats_left_width + right_side_width));
			format!("{padding}{right_side}")
		} else if width as isize - stats_left_width as isize - min_padding as isize > 0 {
			let available_for_right = width - stats_left_width - min_padding;
			let truncated_right = truncate_to_width(&right_side, available_for_right, "", false);
			let truncated_right_width = visible_width(&truncated_right);
			let padding = " ".repeat(width.saturating_sub(stats_left_width + truncated_right_width));
			format!("{padding}{truncated_right}")
		} else {
			String::new()
		};
		let th = theme();
		let dim_stats_left = th.fg("dim", &stats_left);
		let dim_remainder = th.fg("dim", &remainder);
		let pwd_line = truncate_to_width(&th.fg("dim", &pwd), width, &th.fg("dim", "..."), false);
		let mut lines = vec![pwd_line, format!("{dim_stats_left}{dim_remainder}")];

		let mut statuses: Vec<(String, String)> = self.footer_data.get_extension_statuses_map().into_iter().collect();
		statuses.sort_by(|a, b| a.0.cmp(&b.0));
		if !statuses.is_empty() {
			let status_line = statuses
				.into_iter()
				.map(|(_, text)| sanitize_status_text(&text))
				.collect::<Vec<_>>()
				.join(" ");
			lines.push(truncate_to_width(&status_line, width, &theme().fg("dim", "..."), false));
		}
		lines
	}

	fn invalidate(&mut self) {}
}
