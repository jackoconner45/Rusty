//! Extension discovery and loading.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::CONFIG_DIR_NAME;
use crate::core::source_info::{
	SourceInfo, SourceOrigin, SourceScope, create_synthetic_source_info, get_resource_path_key,
};
use crate::utils::paths::{PathInputOptions, resolve_path};

use super::runner::ExtensionRunner;
use super::runtime::spawn_loaded_runtime;
use super::types::{ExtensionDiagnostic, ExtensionLoadSpec, ExtensionSnapshot, LoadedExtension};

#[derive(Debug, Clone, Default)]
pub struct ExtensionLoadOptions {
	pub cwd: String,
	pub agent_dir: String,
	pub extension_paths: Vec<String>,
	pub no_extensions: bool,
	pub project_trusted: bool,
	pub global_extension_entries: Vec<String>,
	pub project_extension_entries: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LoadExtensionsResult {
	pub extensions: Vec<LoadedExtension>,
	pub errors: Vec<ExtensionDiagnostic>,
	pub warnings: Vec<ExtensionDiagnostic>,
	pub runtime: Option<Arc<ExtensionRunner>>,
}

impl LoadExtensionsResult {
	pub fn runner(&self) -> Option<Arc<ExtensionRunner>> {
		self.runtime.clone()
	}

	pub fn all_diagnostics(&self) -> Vec<ExtensionDiagnostic> {
		let mut diagnostics = self.errors.clone();
		diagnostics.extend(self.warnings.clone());
		diagnostics
	}
}

fn resolve(path: &str, cwd: &str) -> String {
	let resolved = resolve_path(path, cwd, &PathInputOptions::default());
	PathBuf::from(resolved.clone())
		.canonicalize()
		.unwrap_or_else(|_| PathBuf::from(resolved))
		.to_string_lossy()
		.into_owned()
}

fn is_extension_file(name: &str) -> bool {
	name.ends_with(".js")
}

fn resolve_extension_entries(dir: &Path) -> Option<Vec<String>> {
	let package_json = dir.join("package.json");
	if package_json.is_file()
		&& let Ok(content) = fs::read_to_string(&package_json)
		&& let Ok(value) = serde_json::from_str::<serde_json::Value>(&content)
	{
		let manifest = value
			.get("rusty")
			.and_then(|value| value.get("extensions"))
			.or_else(|| value.get("pi").and_then(|value| value.get("extensions")))
			.and_then(serde_json::Value::as_array);
		if let Some(entries) = manifest {
			let mut result = Vec::new();
			for entry in entries.iter().filter_map(serde_json::Value::as_str) {
				let candidate = dir.join(entry);
				if candidate.is_file()
					&& candidate
						.file_name()
						.is_some_and(|name| name.to_string_lossy().ends_with(".js"))
				{
					result.push(candidate.to_string_lossy().into_owned());
				}
			}
			if !result.is_empty() {
				return Some(result);
			}
		}
	}
	let index = dir.join("index.js");
	if index.is_file() {
		return Some(vec![index.to_string_lossy().into_owned()]);
	}
	None
}

fn discover_extensions_in_dir(dir: &Path) -> Vec<String> {
	if !dir.is_dir() {
		return Vec::new();
	}
	let mut entries = match fs::read_dir(dir) {
		Ok(entries) => entries.flatten().collect::<Vec<_>>(),
		Err(_) => return Vec::new(),
	};
	entries.sort_by_key(|entry| entry.file_name());
	let mut discovered = Vec::new();
	for entry in entries {
		let name = entry.file_name();
		let name = name.to_string_lossy();
		let path = entry.path();
		if path.is_file() && is_extension_file(&name) {
			discovered.push(path.to_string_lossy().into_owned());
		} else if path.is_dir()
			&& let Some(entries) = resolve_extension_entries(&path)
		{
			discovered.extend(entries);
		}
	}
	discovered
}

fn expand_cli_path(path: &str, cwd: &str) -> Vec<String> {
	let resolved = resolve(path, cwd);
	let path = Path::new(&resolved);
	if path.is_file() {
		return vec![resolved];
	}
	if path.is_dir() {
		if let Some(entries) = resolve_extension_entries(path) {
			return entries;
		}
		return discover_extensions_in_dir(path);
	}
	Vec::new()
}

fn pattern_matches(pattern: &str, path: &str, base_dir: &str) -> bool {
	let normalized = pattern.trim_start_matches(['!', '-', '+']);
	let resolved = if Path::new(normalized).is_absolute() {
		normalized.to_string()
	} else {
		Path::new(base_dir).join(normalized).to_string_lossy().into_owned()
	};
	if path == resolved || path == normalized {
		return true;
	}
	globset::Glob::new(&resolved)
		.ok()
		.map(|glob| glob.compile_matcher().is_match(path))
		.unwrap_or(false)
}

struct Candidate {
	path: String,
	base_dir: String,
}

fn apply_settings_entries(
	base_dir: &str,
	entries: &[String],
	default_dir: &Path,
	auto_paths: Vec<String>,
	candidates: &mut Vec<Candidate>,
	disabled: &mut HashSet<String>,
) {
	for entry in auto_paths {
		let matches_disable = entries.iter().any(|pattern| {
			(pattern.starts_with('!') || pattern.starts_with('-')) && pattern_matches(pattern, &entry, base_dir)
		});
		let matches_plain = entries
			.iter()
			.any(|pattern| !pattern.starts_with(['!', '-', '+']) && pattern_matches(pattern, &entry, base_dir));
		if matches_disable && !matches_plain {
			disabled.insert(get_resource_path_key(&entry));
			continue;
		}
		candidates.push(Candidate {
			path: entry,
			base_dir: base_dir.to_string(),
		});
	}
	for entry in entries {
		if entry.starts_with('!') || entry.starts_with('-') {
			continue;
		}
		let raw = entry.trim_start_matches('+');
		let raw = if raw.is_empty() {
			continue;
		} else {
			raw
		};
		let resolved = resolve(raw, base_dir);
		let path = Path::new(&resolved);
		if path.is_file() {
			if path.extension().and_then(|ext| ext.to_str()) == Some("ts")
				|| path.extension().and_then(|ext| ext.to_str()) == Some("tsx")
			{
				continue;
			}
			candidates.push(Candidate {
				path: resolved,
				base_dir: base_dir.to_string(),
			});
		} else if path.is_dir() {
			let paths = resolve_extension_entries(path).unwrap_or_else(|| discover_extensions_in_dir(path));
			for path in paths {
				candidates.push(Candidate {
					path,
					base_dir: base_dir.to_string(),
				});
			}
		} else if entry.starts_with('+') || raw.contains('*') {
			let dir = default_dir.to_string_lossy().into_owned();
			for auto in discover_extensions_in_dir(default_dir) {
				if pattern_matches(entry, &auto, &dir) {
					candidates.push(Candidate {
						path: auto,
						base_dir: base_dir.to_string(),
					});
				}
			}
		} else if !raw.is_empty() {
			// Missing explicit settings paths are ignored like the reference resource resolver.
		}
	}
}

fn build_spec(
	path: String,
	base_dir: String,
	scope: SourceScope,
	diagnostics: &mut Vec<ExtensionDiagnostic>,
) -> Option<ExtensionLoadSpec> {
	let path = resolve(&path, &base_dir);
	let file_path = Path::new(&path);
	if !file_path.is_file() {
		diagnostics.push(ExtensionDiagnostic::error(
			path.clone(),
			format!("Extension path does not exist: {path}"),
		));
		return None;
	}
	if file_path.extension().and_then(|ext| ext.to_str()) != Some("js") {
		diagnostics.push(ExtensionDiagnostic::error(
			path.clone(),
			"Only .js extensions are supported (TypeScript extensions are not transpiled)".to_string(),
		));
		return None;
	}
	let source_info: SourceInfo = create_synthetic_source_info(
		&path,
		crate::core::source_info::SyntheticSourceInfoOptions {
			source: "local".to_string(),
			scope: Some(scope),
			origin: Some(SourceOrigin::TopLevel),
			base_dir: Some(
				file_path
					.parent()
					.map(|parent| parent.to_string_lossy().into_owned())
					.unwrap_or_else(|| base_dir.clone()),
			),
			changelog_path: None,
		},
	);
	Some(ExtensionLoadSpec {
		path: path.clone(),
		resolved_path: path,
		source_info,
	})
}

/// Discover extension paths from standard and configured locations.
pub fn discover_extension_specs(options: &ExtensionLoadOptions) -> (Vec<ExtensionLoadSpec>, Vec<ExtensionDiagnostic>) {
	let cwd = resolve(&options.cwd, &options.cwd);
	let agent_dir = resolve(&options.agent_dir, &options.agent_dir);
	let mut diagnostics = Vec::new();
	let mut candidates: Vec<Candidate> = Vec::new();
	let mut disabled: HashSet<String> = HashSet::new();

	if !options.no_extensions {
		let project_dir = Path::new(&cwd).join(CONFIG_DIR_NAME).join("extensions");
		let global_dir = Path::new(&agent_dir).join("extensions");
		if options.project_trusted {
			let auto = discover_extensions_in_dir(&project_dir);
			let base = Path::new(&cwd).join(CONFIG_DIR_NAME).to_string_lossy().into_owned();
			apply_settings_entries(
				&base,
				&options.project_extension_entries,
				&project_dir,
				auto,
				&mut candidates,
				&mut disabled,
			);
		} else if !options.project_extension_entries.is_empty() {
			diagnostics.push(ExtensionDiagnostic::warning(
				project_dir.to_string_lossy().into_owned(),
				"Project-local extensions were not loaded because the project is not trusted".to_string(),
			));
		}
		let auto = discover_extensions_in_dir(&global_dir);
		apply_settings_entries(
			&agent_dir,
			&options.global_extension_entries,
			&global_dir,
			auto,
			&mut candidates,
			&mut disabled,
		);
	}

	for explicit in &options.extension_paths {
		let paths = expand_cli_path(explicit, &cwd);
		if paths.is_empty() {
			diagnostics.push(ExtensionDiagnostic::error(
				explicit.clone(),
				format!("Extension path does not exist: {explicit}"),
			));
			continue;
		}
		for path in paths {
			candidates.push(Candidate {
				path,
				base_dir: cwd.clone(),
			});
		}
	}

	let mut seen = HashSet::new();
	let mut specs = Vec::new();
	for candidate in candidates {
		let path = resolve(&candidate.path, &candidate.base_dir);
		let key = get_resource_path_key(&path);
		if disabled.contains(&key) || !seen.insert(key) {
			continue;
		}
		let scope = if path.starts_with(&Path::new(&cwd).join(CONFIG_DIR_NAME).to_string_lossy().into_owned()) {
			SourceScope::Project
		} else if path.starts_with(&agent_dir) {
			SourceScope::User
		} else {
			SourceScope::Temporary
		};
		if let Some(spec) = build_spec(path, candidate.base_dir, scope, &mut diagnostics) {
			specs.push(spec);
		}
	}
	(specs, diagnostics)
}

/// Discover, load and instantiate all configured extensions.
pub fn load_extensions(options: ExtensionLoadOptions) -> LoadExtensionsResult {
	let (specs, mut discovery_diagnostics) = discover_extension_specs(&options);
	if specs.is_empty() {
		let mut errors = Vec::new();
		let mut warnings = Vec::new();
		for diagnostic in discovery_diagnostics {
			if diagnostic.warning {
				warnings.push(diagnostic);
			} else {
				errors.push(diagnostic);
			}
		}
		return LoadExtensionsResult {
			extensions: Vec::new(),
			errors,
			warnings,
			runtime: None,
		};
	}
	let initial_snapshot = ExtensionSnapshot::default();
	let (actor, runtime_diagnostics) = spawn_loaded_runtime(specs, initial_snapshot);
	discovery_diagnostics.extend(runtime_diagnostics);
	let runner = ExtensionRunner::from_actor(actor);
	let snapshot = runner.snapshot();
	let mut errors = snapshot.errors;
	let mut warnings = snapshot.warnings;
	for diagnostic in discovery_diagnostics {
		if diagnostic.warning {
			warnings.push(diagnostic);
		} else {
			errors.push(diagnostic);
		}
	}
	LoadExtensionsResult {
		extensions: snapshot
			.extensions
			.into_iter()
			.filter(|extension| extension.active)
			.collect(),
		errors,
		warnings,
		runtime: Some(Arc::new(runner)),
	}
}

/// Load a `LoadExtensionsResult` from a pre-existing runner (used by tests).
pub fn load_extensions_result_for_runner(runner: Arc<ExtensionRunner>) -> LoadExtensionsResult {
	let snapshot = runner.snapshot();
	LoadExtensionsResult {
		extensions: snapshot
			.extensions
			.into_iter()
			.filter(|extension| extension.active)
			.collect(),
		errors: snapshot.errors,
		warnings: snapshot.warnings,
		runtime: Some(runner),
	}
}
