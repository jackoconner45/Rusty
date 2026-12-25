//! Port of `packages/coding-agent/src/cli/list-models.ts`.

use std::cmp::Ordering;

use rusty_ai::auth::types::AuthOperationOptions;
use rusty_ai::model_schema::ModelInputModality;
use rusty_ai::types::Model;
use rusty_tui::fuzzy::fuzzy_filter;
use tokio_util::sync::CancellationToken;

use crate::core::auth_guidance::format_no_models_available_message;
use crate::core::model_runtime::ModelRuntime;

fn format_token_count(count: f64) -> String {
	if count >= 1_000_000.0 {
		let millions = count / 1_000_000.0;
		return if millions.fract() == 0.0 {
			format!("{millions:.0}M")
		} else {
			format!("{millions:.1}M")
		};
	}
	if count >= 1_000.0 {
		let thousands = count / 1_000.0;
		return if thousands.fract() == 0.0 {
			format!("{thousands:.0}K")
		} else {
			format!("{thousands:.1}K")
		};
	}
	count.to_string()
}

fn locale_compare(left: &str, right: &str) -> Ordering {
	left.to_lowercase()
		.cmp(&right.to_lowercase())
		.then_with(|| left.cmp(right))
}

fn format_models_table(filtered_models: &mut [Model]) -> String {
	filtered_models.sort_by(|a, b| {
		locale_compare(&a.provider, &b.provider)
			.then_with(|| {
				(a.rank.unwrap_or(0.0) - b.rank.unwrap_or(0.0))
					.partial_cmp(&0.0)
					.unwrap_or(Ordering::Equal)
			})
			.then_with(|| locale_compare(&a.id, &b.id))
	});
	let rows: Vec<[String; 6]> = filtered_models
		.iter()
		.map(|model| {
			[
				model.provider.clone(),
				model.id.clone(),
				format_token_count(model.context_window),
				format_token_count(model.max_tokens),
				if model.reasoning { "yes" } else { "no" }.to_string(),
				if model.input.contains(&ModelInputModality::Image) {
					"yes"
				} else {
					"no"
				}
				.to_string(),
			]
		})
		.collect();
	let headers = ["provider", "model", "context", "max-out", "thinking", "images"];
	let widths: Vec<usize> = (0..6)
		.map(|index| {
			rows.iter()
				.map(|row| row[index].chars().count())
				.chain(std::iter::once(headers[index].chars().count()))
				.max()
				.unwrap_or(0)
		})
		.collect();
	let format_row = |cells: &[&str]| {
		cells
			.iter()
			.enumerate()
			.map(|(index, cell)| {
				let width = widths[index];
				let padding = width.saturating_sub(cell.chars().count());
				format!("{cell}{}", " ".repeat(padding))
			})
			.collect::<Vec<_>>()
			.join("  ")
	};
	let mut lines = vec![format_row(&headers)];
	for row in &rows {
		let cells: Vec<&str> = row.iter().map(String::as_str).collect();
		lines.push(format_row(&cells));
	}
	lines.join("\n")
}

/// List available models, optionally filtered by a fuzzy search pattern.
pub async fn list_models(
	model_runtime: &ModelRuntime,
	search_pattern: Option<&str>,
	signal: Option<CancellationToken>,
) -> Result<(), String> {
	let mut models = model_runtime
		.get_available(None, Some(AuthOperationOptions { cancel: signal }))
		.await?;
	if models.is_empty() {
		println!("{}", format_no_models_available_message());
		return Ok(());
	}
	let search_pattern = search_pattern.filter(|pattern| !pattern.is_empty());
	if let Some(pattern) = search_pattern {
		models = fuzzy_filter(
			&models,
			pattern,
			|model| {
				let mut text = format!("{} {}", model.provider, model.id);
				if let Some(label) = &model.label {
					text.push(' ');
					text.push_str(label);
				}
				text
			},
			None::<fn(&Model) -> f64>,
		);
		if models.is_empty() {
			println!("No models matching \"{pattern}\"");
			return Ok(());
		}
	}
	println!("{}", format_models_table(&mut models));
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn formats_token_counts_with_k_and_m_suffixes() {
		assert_eq!(format_token_count(950.0), "950");
		assert_eq!(format_token_count(200_000.0), "200K");
		assert_eq!(format_token_count(1_500.0), "1.5K");
		assert_eq!(format_token_count(1_000_000.0), "1M");
		assert_eq!(format_token_count(1_250_000.0), "1.2M");
	}

	#[test]
	fn table_sorts_and_pads_columns() {
		let mut models = vec![
			Model {
				id: "z-model".into(),
				provider: "provider-b".into(),
				context_window: 1_000_000.0,
				max_tokens: 64_000.0,
				reasoning: true,
				input: vec![ModelInputModality::Text, ModelInputModality::Image],
				..Default::default()
			},
			Model {
				id: "a-model".into(),
				provider: "provider-a".into(),
				context_window: 128_000.0,
				max_tokens: 16_000.0,
				..Default::default()
			},
		];
		let table = format_models_table(&mut models);
		let lines: Vec<&str> = table.lines().collect();
		assert_eq!(lines.len(), 3);
		let row_b: Vec<&str> = lines[2].split_whitespace().collect();
		assert_eq!(row_b, vec!["provider-b", "z-model", "1M", "64K", "yes", "yes"]);
		let row_a: Vec<&str> = lines[1].split_whitespace().collect();
		assert_eq!(row_a, vec!["provider-a", "a-model", "128K", "16K", "no", "no"]);
	}
}
