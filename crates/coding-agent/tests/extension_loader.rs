use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_coding_agent::core::extensions::loader::{ExtensionLoadOptions, load_extensions};

fn temp_root(label: &str) -> PathBuf {
	let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let dir = std::env::temp_dir().join(format!("rusty-loader-{label}-{nanos}"));
	fs::create_dir_all(&dir).unwrap();
	dir
}

const FLAG_EXT: &str = r#"
export default function(pi) {
  pi.registerFlag("flag-a", { type: "string", default: "a" });
}
"#;

#[test]
fn discovers_global_project_explicit_and_directory_extensions() {
	let root = temp_root("discovery");
	let agent_dir = root.join("agent");
	let cwd = root.join("project");
	let global_dir = agent_dir.join("extensions");
	let global_ext = global_dir.join("global.js");
	let dir_ext = global_dir.join("dir_ext").join("index.js");
	let project_dir = cwd.join(".rusty").join("extensions");
	let project_ext = project_dir.join("project.js");
	let explicit = root.join("explicit.js");
	fs::create_dir_all(&global_dir).unwrap();
	fs::create_dir_all(dir_ext.parent().unwrap()).unwrap();
	fs::create_dir_all(&project_dir).unwrap();
	fs::write(&global_ext, FLAG_EXT).unwrap();
	fs::write(
		&dir_ext,
		"export default function(pi) { pi.registerFlag('flag-dir', { type: 'boolean', default: true }); }",
	)
	.unwrap();
	fs::write(
		&project_ext,
		"export default function(pi) { pi.registerFlag('flag-project', { type: 'boolean', default: false }); }",
	)
	.unwrap();
	fs::write(
		&explicit,
		"export default function(pi) { pi.registerFlag('flag-explicit', { type: 'boolean', default: true }); }",
	)
	.unwrap();

	let result = load_extensions(ExtensionLoadOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		extension_paths: vec![explicit.to_string_lossy().into_owned()],
		no_extensions: false,
		project_trusted: true,
		global_extension_entries: Vec::new(),
		project_extension_entries: Vec::new(),
	});
	assert!(result.errors.is_empty(), "errors: {:#?}", result.errors);
	let runner = result.runner().expect("runner");
	let mut flags = runner.flags().into_iter().map(|flag| flag.name).collect::<Vec<_>>();
	flags.sort();
	assert_eq!(flags, vec!["flag-a", "flag-dir", "flag-explicit", "flag-project"]);
	let paths = runner.extension_paths();
	assert_eq!(paths.len(), 4);
	assert!(paths.iter().any(|path| path.ends_with("global.js")));
	assert!(paths.iter().any(|path| path.ends_with("dir_ext/index.js")));
	assert!(paths.iter().any(|path| path.ends_with("project.js")));
	assert!(paths.iter().any(|path| path.ends_with("explicit.js")));
	drop(runner);
	drop(result);
	fs::remove_dir_all(&root).unwrap();
}

#[test]
fn project_extensions_require_trust_and_no_extensions_keeps_explicit_paths() {
	let root = temp_root("trust");
	let agent_dir = root.join("agent");
	let cwd = root.join("project");
	let project_dir = cwd.join(".rusty").join("extensions");
	let project_ext = project_dir.join("project.js");
	let explicit = root.join("explicit.js");
	fs::create_dir_all(&project_dir).unwrap();
	fs::write(&project_ext, FLAG_EXT).unwrap();
	fs::write(
		&explicit,
		"export default function(pi) { pi.registerFlag('flag-explicit', { type: 'boolean', default: true }); }",
	)
	.unwrap();

	let untrusted = load_extensions(ExtensionLoadOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		extension_paths: vec![explicit.to_string_lossy().into_owned()],
		no_extensions: false,
		project_trusted: false,
		global_extension_entries: Vec::new(),
		project_extension_entries: Vec::new(),
	});
	let runner = untrusted.runner().expect("explicit path still loads");
	assert_eq!(
		runner.flags().into_iter().map(|flag| flag.name).collect::<Vec<_>>(),
		vec!["flag-explicit"]
	);
	drop(runner);
	drop(untrusted);

	let trusted = load_extensions(ExtensionLoadOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		extension_paths: Vec::new(),
		no_extensions: false,
		project_trusted: true,
		global_extension_entries: Vec::new(),
		project_extension_entries: Vec::new(),
	});
	let runner = trusted.runner().expect("runner");
	assert!(runner.flags().iter().any(|flag| flag.name == "flag-a"));
	drop(runner);
	drop(trusted);

	let no_discovery = load_extensions(ExtensionLoadOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		extension_paths: vec![explicit.to_string_lossy().into_owned()],
		no_extensions: true,
		project_trusted: true,
		global_extension_entries: Vec::new(),
		project_extension_entries: Vec::new(),
	});
	let runner = no_discovery.runner().expect("runner");
	let flags = runner.flags().into_iter().map(|flag| flag.name).collect::<Vec<_>>();
	assert_eq!(flags, vec!["flag-explicit"]);
	drop(runner);
	drop(no_discovery);
	fs::remove_dir_all(&root).unwrap();
}

#[test]
fn reports_load_errors_and_keeps_valid_siblings() {
	let root = temp_root("errors");
	let agent_dir = root.join("agent");
	let cwd = root.join("project");
	let global_dir = agent_dir.join("extensions");
	fs::create_dir_all(&global_dir).unwrap();
	fs::create_dir_all(&cwd).unwrap();
	fs::write(global_dir.join("a_bad_syntax.js"), "export default function( {").unwrap();
	fs::write(global_dir.join("b_bad_factory.js"), "export default 42;").unwrap();
	fs::write(global_dir.join("c_good.js"), FLAG_EXT).unwrap();
	fs::write(global_dir.join("d_ts_file.ts"), "export default function() {}").unwrap();

	let result = load_extensions(ExtensionLoadOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		extension_paths: Vec::new(),
		no_extensions: false,
		project_trusted: true,
		global_extension_entries: Vec::new(),
		project_extension_entries: Vec::new(),
	});
	assert!(result.errors.len() >= 2, "errors: {:#?}", result.errors);
	let runner = result.runner().expect("runner");
	assert!(runner.flags().iter().any(|flag| flag.name == "flag-a"));
	assert_eq!(runner.extensions().len(), 1);
	// `.ts` files are ignored during discovery, not loaded.
	assert!(
		!result
			.extensions
			.iter()
			.any(|extension| extension.path.ends_with(".ts"))
	);
	drop(runner);
	drop(result);
	fs::remove_dir_all(&root).unwrap();
}

#[test]
fn settings_entries_add_and_disable_extension_paths() {
	let root = temp_root("settings");
	let agent_dir = root.join("agent");
	let cwd = root.join("project");
	let global_dir = agent_dir.join("extensions");
	let extra_dir = root.join("extra");
	fs::create_dir_all(&global_dir).unwrap();
	fs::create_dir_all(&extra_dir).unwrap();
	fs::create_dir_all(&cwd).unwrap();
	let auto = global_dir.join("auto.js");
	let extra = extra_dir.join("extra.js");
	fs::write(&auto, FLAG_EXT).unwrap();
	fs::write(
		&extra,
		"export default function(pi) { pi.registerFlag('flag-extra', { type: 'boolean', default: true }); }",
	)
	.unwrap();

	let result = load_extensions(ExtensionLoadOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		extension_paths: Vec::new(),
		no_extensions: false,
		project_trusted: true,
		global_extension_entries: vec![
			format!("!{}", auto.to_string_lossy()),
			extra.to_string_lossy().into_owned(),
		],
		project_extension_entries: Vec::new(),
	});
	assert!(result.errors.is_empty(), "errors: {:#?}", result.errors);
	let runner = result.runner().expect("runner");
	let flags = runner.flags().into_iter().map(|flag| flag.name).collect::<Vec<_>>();
	assert_eq!(flags, vec!["flag-extra"]);
	drop(runner);
	drop(result);
	fs::remove_dir_all(&root).unwrap();
}

#[test]
fn resource_loader_reload_replaces_extension_runtime() {
	use rusty_coding_agent::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
	use rusty_coding_agent::core::settings_manager::SettingsManager;
	use serde_json::json;
	use std::sync::{Arc, Mutex};

	let root = temp_root("reload");
	let agent_dir = root.join("agent");
	let cwd = root.join("project");
	let global_dir = agent_dir.join("extensions");
	fs::create_dir_all(&global_dir).unwrap();
	fs::create_dir_all(&cwd).unwrap();
	let extension = global_dir.join("hot.js");
	fs::write(
		&extension,
		"export default function(pi) { pi.registerFlag('hot', { type: 'string', default: 'one' }); }",
	)
	.unwrap();
	let settings = Arc::new(Mutex::new(SettingsManager::in_memory(serde_json::Map::new(), true)));
	let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		settings_manager: Some(Arc::clone(&settings)),
		no_skills: true,
		no_prompt_templates: true,
		no_themes: true,
		no_context_files: true,
		..Default::default()
	});
	loader.reload_sync();
	let first = loader.extension_runner().expect("first runner");
	assert_eq!(first.get_flag_value("hot"), Some(json!("one")));
	let stored = loader.get_extensions();
	assert_eq!(stored.extensions.len(), 1);
	drop(first);

	fs::write(
		&extension,
		"export default function(pi) { pi.registerFlag('hot', { type: 'string', default: 'two' }); }",
	)
	.unwrap();
	loader.reload_sync();
	let second = loader.extension_runner().expect("second runner");
	assert_eq!(second.get_flag_value("hot"), Some(json!("two")));
	drop(second);
	drop(loader);
	fs::remove_dir_all(&root).unwrap();
}

#[test]
fn bundled_examples_load_without_errors() {
	let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/extensions");
	let temp = temp_root("bundled-examples");
	let mut entries: Vec<PathBuf> = Vec::new();
	for entry in fs::read_dir(&root).unwrap() {
		let path = entry.unwrap().path();
		if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("js") {
			entries.push(path);
		} else if path.is_dir() && path.join("index.js").is_file() {
			entries.push(path.join("index.js"));
		}
	}
	entries.sort();
	assert!(entries.len() >= 70, "examples: {}", entries.len());
	let mut failures = Vec::new();
	for path in &entries {
		let result = load_extensions(ExtensionLoadOptions {
			cwd: root.to_string_lossy().into_owned(),
			agent_dir: temp.to_string_lossy().into_owned(),
			extension_paths: vec![path.to_string_lossy().into_owned()],
			no_extensions: true,
			project_trusted: false,
			..Default::default()
		});
		if !result.errors.is_empty() {
			failures.push(format!(
				"{}: {}",
				path.strip_prefix(&root).unwrap_or(path).display(),
				result
					.errors
					.iter()
					.map(|error| error.as_message())
					.collect::<Vec<_>>()
					.join("; ")
			));
		}
	}
	assert!(failures.is_empty(), "examples failed to load:\n{}", failures.join("\n"));
	fs::remove_dir_all(&temp).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn resources_discover_paths_are_applied_to_resource_loader() {
	use rusty_coding_agent::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
	use rusty_coding_agent::core::settings_manager::SettingsManager;
	use std::sync::{Arc, Mutex};

	let root = temp_root("resources-discover");
	let agent_dir = root.join("agent");
	let cwd = root.join("project");
	fs::create_dir_all(&agent_dir).unwrap();
	fs::create_dir_all(&cwd).unwrap();
	let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/extensions/dynamic-resources/index.js");
	let settings = Arc::new(Mutex::new(SettingsManager::in_memory(serde_json::Map::new(), true)));
	let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		settings_manager: Some(settings),
		extension_paths: vec![example.to_string_lossy().into_owned()],
		no_context_files: true,
		..Default::default()
	});
	loader.reload_sync();
	let runner = loader.extension_runner().expect("runner");
	assert!(runner.has_handlers("resources_discover"));
	let resources = runner.discover_resources(&cwd.to_string_lossy(), "startup").await;
	assert!(
		resources.skill_paths.iter().any(|path| path.ends_with("SKILL.md")),
		"skill paths: {:#?}",
		resources
	);
	assert!(
		resources.prompt_paths.iter().any(|path| path.ends_with("dynamic.md")),
		"prompt paths: {:#?}",
		resources
	);
	assert!(
		resources.theme_paths.iter().any(|path| path.ends_with("dynamic.json")),
		"theme paths: {:#?}",
		resources
	);
	loader.apply_discovered_resource_paths(&resources);
	assert!(
		loader
			.get_skills()
			.skills
			.iter()
			.any(|skill| skill.name == "dynamic-resources"),
		"skills: {:#?}",
		loader.get_skills()
	);
	assert!(
		loader
			.get_prompts()
			.prompts
			.iter()
			.any(|prompt| prompt.name == "dynamic"),
		"prompts: {:#?}",
		loader.get_prompts()
	);
	assert!(
		loader
			.get_themes()
			.themes
			.iter()
			.any(|theme| theme.name.as_deref() == Some("dynamic-resources")),
		"themes: {:#?}",
		loader.get_themes().diagnostics
	);
	drop(runner);
	drop(loader);
	fs::remove_dir_all(&root).unwrap();
}
