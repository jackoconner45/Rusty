//! Port of `packages/codemode/src/discovery.ts`: what the model is told up front, and the answers of the discovery
//! globals (`api()`, `searchTools()`, `describeTool()`, `describeNamespace()`).
//!
//! `api()` answers in compact TypeScript. pi's answer declares nested titled object schemas once as `type X = ...`
//! through a `TypeWriter`; this port renders each schema in place (`schema_to_type`), which produces the same types
//! without the shared declarations (documented gap).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value as JsonValue;

use crate::declarations::{
	CodemodeToolSpec, describe_tool_output, render_tool_sample, resolve_schema_ref, schema_to_type,
};
use crate::names::to_codemode_identifier;
use crate::ranking::{SearchDocument, rank_documents, tool_search_text};

/// A tool in a [`DiscoveryCatalog`]: its declaration and the name of its namespace.
#[derive(Clone, Debug, Default)]
pub struct DiscoveryTool {
	pub name: String,
	pub description: Option<String>,
	pub input_schema: Option<JsonValue>,
	pub output_schema: Option<JsonValue>,
	pub namespace: Option<String>,
}

impl DiscoveryTool {
	fn spec(&self) -> CodemodeToolSpec {
		CodemodeToolSpec {
			name: self.name.clone(),
			description: self.description.clone(),
			input_schema: self.input_schema.clone(),
			output_schema: self.output_schema.clone(),
			signature: None,
		}
	}
}

/// A namespace in a [`DiscoveryCatalog`].
#[derive(Clone, Debug, Default)]
pub struct DiscoveryNamespace {
	pub name: String,
	pub description: Option<String>,
	pub instructions: Option<String>,
	pub aliases: Vec<String>,
	pub pending: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DiscoveryCatalog {
	pub tools: Vec<DiscoveryTool>,
	pub namespaces: Vec<DiscoveryNamespace>,
}

pub const DISCOVERY_GLOBALS: &[&str] = &["api", "searchTools", "describeTool", "describeNamespace"];

pub const CODEMODE_DESCRIPTION: &str = "Run JavaScript in a sandbox: the input is the raw body of an async function (not JSON, no code fence). Tools are `await tools.<name>(args)`: the tools you are offered, and the tools and namespaces in the `codemode` section. Calls resolve to JSON values, or text for tools without an output type, and reject on failure, unless a tool with an output type resolves with a value reporting it (check its fields). Only what you `return` or `text()` comes back, so filter, join and count inside the script. The sandbox is plain JavaScript without Node or browser APIs (no `process`, `require`, `fs`, `fetch` or timers): reach files, commands and the network through tools.
Before first use, `return await api(...)` shows APIs: a namespace (signatures, or its tool names when it is large), tools by name (with their whole documentation), or `{ query: \"what you want to do\", namespace? }` to search. Ask for everything you need in one call; \"…\" marks text cut short.
Also: `console.log()`, `image(dataUrlOrImageBlock)`, `exit()`, `store(key, value)`/`load(key)` across calls, an optional first line `// @options: {\"max_output_tokens\": 10000, \"timeout_ms\": 60000}`.";

const PENDING_NOTE: &str = "connecting: its tools are not listed yet; a call to one by name waits for it";
const DEFAULT_SEARCH_LIMIT: usize = 8;
const API_SEARCH_LIMIT: usize = 6;
const FULL_SEARCH_HITS: usize = 2;
const NAMESPACE_BUDGET: usize = 6000;
const INSTRUCTIONS_CHARS: usize = 400;
const CHARS_PER_TOKEN: usize = 4;
const NAMESPACE_LINES_CHARS: usize = 4096;
const HIT_DESCRIPTION_CHARS: usize = 600;
const MAX_NAME_MATCHES: usize = 5;

fn is_object(value: &JsonValue) -> Option<&serde_json::Map<String, JsonValue>> {
	value.as_object()
}

fn loose_name(name: &str) -> String {
	let replaced = name.trim().replace(['.', '/'], "__");
	let identifier = to_codemode_identifier(&replaced).to_lowercase();
	identifier.strip_prefix("mcp__").unwrap_or(&identifier).to_owned()
}

fn find_namespaces<'a>(catalog: &'a DiscoveryCatalog, name: &str) -> Vec<&'a DiscoveryNamespace> {
	let wanted = loose_name(name);
	catalog
		.namespaces
		.iter()
		.filter(|namespace| {
			std::iter::once(&namespace.name)
				.chain(namespace.aliases.iter())
				.any(|alias| loose_name(alias) == wanted)
		})
		.collect()
}

fn tools_of<'a>(catalog: &'a DiscoveryCatalog, namespace: &DiscoveryNamespace) -> Vec<&'a DiscoveryTool> {
	catalog
		.tools
		.iter()
		.filter(|tool| tool.namespace.as_deref() == Some(namespace.name.as_str()))
		.collect()
}

fn is_connecting(namespace: &DiscoveryNamespace, tools_len: usize) -> bool {
	namespace.pending && tools_len == 0
}

fn find_tools<'a>(catalog: &'a DiscoveryCatalog, name: &str) -> Vec<&'a DiscoveryTool> {
	let wanted = loose_name(name);
	let named: Vec<&DiscoveryTool> = catalog
		.tools
		.iter()
		.filter(|tool| loose_name(&tool.name) == wanted)
		.collect();
	if !named.is_empty() {
		return named;
	}
	let prefixed: Vec<&DiscoveryTool> = catalog
		.tools
		.iter()
		.filter(|tool| {
			tool.namespace
				.as_deref()
				.is_some_and(|namespace| wanted == format!("{}__{}", loose_name(namespace), loose_name(&tool.name)))
		})
		.collect();
	if !prefixed.is_empty() {
		return prefixed;
	}
	catalog
		.tools
		.iter()
		.filter(|tool| loose_name(&tool.name).ends_with(&format!("__{wanted}")))
		.take(MAX_NAME_MATCHES)
		.collect()
}

/// Answer a call of discovery global `global` with the script's arguments `args`.
pub fn discover(catalog: &DiscoveryCatalog, global: &str, args: &[JsonValue]) -> Result<JsonValue, String> {
	match global {
		"api" => Ok(JsonValue::String(answer_api(catalog, args))),
		"searchTools" => search_tools(catalog, args),
		"describeTool" => describe_tool(catalog, args.first()),
		"describeNamespace" => describe_namespace(catalog, args.first()),
		_ => Err(format!("unknown discovery global {global}")),
	}
}

/// `searchTools(query, { limit?, namespace? })`: the best matches, each with its declaration.
pub fn search_tools(catalog: &DiscoveryCatalog, args: &[JsonValue]) -> Result<JsonValue, String> {
	let query = args
		.first()
		.and_then(JsonValue::as_str)
		.ok_or_else(|| "searchTools() expects a query string".to_owned())?;
	let options = args.get(1).and_then(JsonValue::as_object);
	let limit = match options.and_then(|options| options.get("limit")) {
		None | Some(JsonValue::Null) => DEFAULT_SEARCH_LIMIT,
		Some(value) => match value.as_u64() {
			Some(limit) if limit > 0 => limit as usize,
			_ => return Err("searchTools() limit must be a positive integer".into()),
		},
	};
	let namespace = match options.and_then(|options| options.get("namespace")) {
		None | Some(JsonValue::Null) => None,
		Some(JsonValue::String(name)) => Some(name.clone()),
		Some(_) => return Err("searchTools() namespace must be a string".into()),
	};
	let within = namespace.as_deref().map(|name| find_namespaces(catalog, name));
	let results = search_catalog(catalog, query, limit, within.as_deref());
	Ok(JsonValue::Array(
		results
			.into_iter()
			.map(|tool| {
				let mut object = serde_json::Map::new();
				object.insert("name".into(), JsonValue::String(to_codemode_identifier(&tool.name)));
				object.insert(
					"description".into(),
					JsonValue::String(render_tool_sample(&tool.spec(), None)),
				);
				JsonValue::Object(object)
			})
			.collect(),
	))
}

/// `describeTool(name)`: the tool's declaration, or `undefined`.
pub fn describe_tool(catalog: &DiscoveryCatalog, name: Option<&JsonValue>) -> Result<JsonValue, String> {
	let name = name
		.and_then(JsonValue::as_str)
		.ok_or_else(|| "describeTool() expects a tool name".to_owned())?;
	let tool = catalog
		.tools
		.iter()
		.find(|candidate| candidate.name == name || to_codemode_identifier(&candidate.name) == name);
	Ok(tool
		.map(|tool| JsonValue::String(render_tool_sample(&tool.spec(), None)))
		.unwrap_or(JsonValue::Null))
}

/// `describeNamespace(name)`: the namespace with its instructions and the identifiers of its tools.
pub fn describe_namespace(catalog: &DiscoveryCatalog, name: Option<&JsonValue>) -> Result<JsonValue, String> {
	let name = name
		.and_then(JsonValue::as_str)
		.ok_or_else(|| "describeNamespace() expects a namespace name".to_owned())?;
	let id = to_codemode_identifier(name);
	let namespace = catalog.namespaces.iter().find(|candidate| {
		std::iter::once(&candidate.name)
			.chain(candidate.aliases.iter())
			.any(|alias| alias == name || to_codemode_identifier(alias) == id)
	});
	let Some(namespace) = namespace else {
		return Ok(JsonValue::Null);
	};
	let mut object = serde_json::Map::new();
	object.insert("name".into(), JsonValue::String(namespace.name.clone()));
	if let Some(description) = &namespace.description {
		object.insert("description".into(), JsonValue::String(description.clone()));
	}
	if let Some(instructions) = &namespace.instructions {
		object.insert("instructions".into(), JsonValue::String(instructions.clone()));
	}
	object.insert(
		"tools".into(),
		JsonValue::Array(
			tools_of(catalog, namespace)
				.iter()
				.map(|tool| JsonValue::String(to_codemode_identifier(&tool.name)))
				.collect(),
		),
	);
	Ok(JsonValue::Object(object))
}

/// The `limit` best matches for `query` among the catalog's tools, best first.
pub fn search_catalog(
	catalog: &DiscoveryCatalog,
	query: &str,
	limit: usize,
	within: Option<&[&DiscoveryNamespace]>,
) -> Vec<DiscoveryTool> {
	let namespaces: HashMap<&str, &DiscoveryNamespace> = catalog
		.namespaces
		.iter()
		.map(|namespace| (namespace.name.as_str(), namespace))
		.collect();
	let pool: Vec<&DiscoveryTool> = match within {
		None => catalog.tools.iter().collect(),
		Some(within) => catalog
			.tools
			.iter()
			.filter(|tool| {
				within
					.iter()
					.any(|namespace| Some(namespace.name.as_str()) == tool.namespace.as_deref())
			})
			.collect(),
	};
	let documents: Vec<SearchDocument> = pool
		.iter()
		.map(|tool| {
			let namespace = match (within, tool.namespace.as_deref()) {
				(None, Some(name)) => namespaces.get(name).copied(),
				_ => None,
			};
			SearchDocument {
				name: tool.name.clone(),
				text: tool_search_text(tool.description.as_deref(), tool.input_schema.as_ref()),
				namespace_text: namespace.map(|namespace| {
					format!(
						"{} {} {}",
						namespace.name,
						namespace.description.as_deref().unwrap_or(""),
						namespace.instructions.as_deref().unwrap_or("")
					)
				}),
			}
		})
		.collect();
	rank_documents(query, &documents, limit)
		.into_iter()
		.filter_map(|name| pool.iter().find(|tool| tool.name == name).map(|tool| (*tool).clone()))
		.collect()
}

/// The namespaces a discovery call names, for a host to wait for those still pending before it answers.
pub fn named_namespaces(catalog: &DiscoveryCatalog, global: &str, args: &[JsonValue]) -> Vec<DiscoveryNamespace> {
	let mut named: BTreeMap<String, DiscoveryNamespace> = BTreeMap::new();
	let mut by_name = |name: Option<&JsonValue>| {
		let Some(name) = name.and_then(JsonValue::as_str) else {
			return;
		};
		let wanted = loose_name(name);
		for namespace in &catalog.namespaces {
			let aliases = std::iter::once(&namespace.name).chain(namespace.aliases.iter());
			if aliases.into_iter().any(|alias| {
				let alias = loose_name(alias);
				wanted == alias || wanted.starts_with(&format!("{alias}__"))
			}) {
				named.insert(namespace.name.clone(), namespace.clone());
			}
		}
	};
	match global {
		"api" => {
			for arg in args {
				if let Some(object) = is_object(arg) {
					by_name(object.get("namespace"));
				} else {
					by_name(Some(arg));
				}
			}
		}
		"searchTools" => {
			if let Some(object) = args.get(1).and_then(is_object) {
				by_name(object.get("namespace"));
			}
		}
		_ => by_name(args.first()),
	}
	named.into_values().collect()
}

#[derive(Clone)]
struct SectionEntry {
	name: String,
	text: String,
	cost: usize,
}

/// The `codemode` prompt section: names, namespace lines, and declarations within `budget` estimated tokens.
pub fn codemode_section(catalog: &DiscoveryCatalog, budget: usize, inline: &HashSet<String>) -> Option<String> {
	if catalog.tools.is_empty() && catalog.namespaces.is_empty() {
		return None;
	}
	let mut namespaces: Vec<&DiscoveryNamespace> = catalog.namespaces.iter().collect();
	namespaces.sort_by(|left, right| left.name.cmp(&right.name));
	let mut ungrouped: Vec<SectionEntry> = Vec::new();
	let mut groups: BTreeMap<String, Vec<SectionEntry>> = namespaces
		.iter()
		.map(|namespace| (namespace.name.clone(), Vec::new()))
		.collect();
	for tool in &catalog.tools {
		let id = to_codemode_identifier(&tool.name);
		let heading = if id == tool.name {
			format!("### `{id}`")
		} else {
			format!("### `{id}` (`{}`)", tool.name)
		};
		let text = format!("{heading}\n{}", render_tool_sample(&tool.spec(), None).trim());
		let entry = SectionEntry {
			name: tool.name.clone(),
			cost: text.chars().count().div_ceil(CHARS_PER_TOKEN),
			text,
		};
		match tool.namespace.as_ref().and_then(|namespace| groups.get_mut(namespace)) {
			Some(group) => group.push(entry),
			None => ungrouped.push(entry),
		}
	}
	let mut all_groups: Vec<Vec<SectionEntry>> = vec![ungrouped.clone()];
	all_groups.extend(groups.values().cloned());
	let filtered: Vec<Vec<SectionEntry>> = all_groups
		.iter()
		.map(|entries| {
			entries
				.iter()
				.filter(|entry| !inline.contains(&entry.name))
				.cloned()
				.collect()
		})
		.collect();
	let mut shown = select_declarations(&filtered, budget);
	for name in inline {
		shown.insert(name.clone());
	}

	let mut lines: Vec<String> = Vec::new();
	for entry in ungrouped.iter().filter(|entry| shown.contains(&entry.name)) {
		lines.push(format!("\n{}\n", entry.text));
	}
	let unlisted: Vec<String> = ungrouped
		.iter()
		.filter(|entry| !shown.contains(&entry.name))
		.map(|entry| to_codemode_identifier(&entry.name))
		.collect();
	if !unlisted.is_empty() {
		lines.push(format!("Tools scripts can call: {}", unlisted.join(", ")));
	}
	if !namespaces.is_empty() {
		lines.push(
			"Namespaces of tools scripts can call; a namespace is not a tool, api(\"<namespace>\") shows its tools:"
				.into(),
		);
	}
	let heads: Vec<String> = namespaces
		.iter()
		.map(|namespace| {
			let tools = groups.get(&namespace.name).map(Vec::len).unwrap_or(0);
			if is_connecting(namespace, tools) {
				format!("{} ({PENDING_NOTE})", namespace.name)
			} else {
				namespace.name.clone()
			}
		})
		.collect();
	let name_chars: usize = heads.iter().map(|head| head.chars().count() + 3).sum();
	let per_line = ((NAMESPACE_LINES_CHARS.saturating_sub(name_chars)) / namespaces.len().max(1)).saturating_sub(2);
	for (index, namespace) in namespaces.iter().enumerate() {
		let whole = namespace
			.description
			.as_deref()
			.map(|description| description.split_whitespace().collect::<Vec<_>>().join(" "))
			.unwrap_or_default();
		let summary = if whole.chars().count() <= per_line {
			whole
		} else if per_line > 1 {
			format!("{}…", whole.chars().take(per_line - 1).collect::<String>().trim_end())
		} else {
			String::new()
		};
		lines.push(format!(
			"- {}{}",
			heads[index],
			if summary.is_empty() {
				String::new()
			} else {
				format!(": {summary}")
			}
		));
		for entry in groups
			.get(&namespace.name)
			.into_iter()
			.flatten()
			.filter(|entry| shown.contains(&entry.name))
		{
			lines.push(format!("\n{}\n", entry.text));
		}
	}
	Some(lines.join("\n"))
}

fn select_declarations(groups: &[Vec<SectionEntry>], budget: usize) -> HashSet<String> {
	let mut queues: Vec<Vec<SectionEntry>> = groups
		.iter()
		.map(|entries| {
			let mut sorted = entries.clone();
			sorted.sort_by_key(|entry| entry.cost);
			sorted
		})
		.collect();
	let mut shown: HashSet<String> = HashSet::new();
	let mut remaining = budget;
	let mut active: Vec<usize> = (0..queues.len()).filter(|index| !queues[*index].is_empty()).collect();
	while !active.is_empty() {
		let mut next_active = Vec::new();
		for index in active {
			let Some(entry) = queues[index].first().cloned() else {
				continue;
			};
			if entry.cost > remaining {
				continue;
			}
			remaining -= entry.cost;
			shown.insert(entry.name);
			queues[index].remove(0);
			if !queues[index].is_empty() {
				next_active.push(index);
			}
		}
		active = next_active;
	}
	shown
}

/// What the tools the model is offered resolve to in scripts, in one line.
pub fn offered_tools_line(tools: &[(&str, Option<&JsonValue>)]) -> Option<String> {
	let mut by_shape: BTreeMap<String, Vec<String>> = BTreeMap::new();
	for (name, output_schema) in tools {
		let Some(shape) = describe_tool_output(name, *output_schema) else {
			continue;
		};
		by_shape
			.entry(shape)
			.or_default()
			.push(format!("`tools.{}()`", to_codemode_identifier(name)));
	}
	if by_shape.is_empty() {
		return None;
	}
	let entries: Vec<String> = by_shape
		.into_iter()
		.map(|(shape, calls)| format!("{} to {shape}", calls.join(", ")))
		.collect();
	Some(format!(
		"In scripts, the tools you are offered resolve to text, except: {}.",
		entries.join("; ")
	))
}

fn answer_api(catalog: &DiscoveryCatalog, args: &[JsonValue]) -> String {
	let mut answer = Answer::new(catalog);
	for arg in args {
		if let Some(object) = is_object(arg) {
			let query = object.get("query").and_then(JsonValue::as_str).unwrap_or("").trim();
			let namespace = object.get("namespace").and_then(JsonValue::as_str);
			let limit = object
				.get("limit")
				.and_then(JsonValue::as_f64)
				.filter(|limit| *limit > 0.0)
				.map(|limit| limit.ceil() as usize)
				.unwrap_or(API_SEARCH_LIMIT);
			if !query.is_empty() {
				answer.search(query, namespace, limit);
			} else if let Some(namespace) = namespace {
				answer.namespace(namespace);
			} else {
				answer.line("// api() takes tool and namespace names, { query, namespace?, limit? } and { namespace }");
			}
			continue;
		}
		let name = match arg {
			JsonValue::String(name) => name.clone(),
			other => other.to_string(),
		};
		let namespaces = find_namespaces(catalog, &name);
		if !namespaces.is_empty() {
			for namespace in namespaces {
				answer.namespace_view(namespace);
			}
			continue;
		}
		let tools = find_tools(catalog, &name);
		if !tools.is_empty() {
			answer.tools(&tools);
		} else {
			answer.line(format!("// no namespace or tool named \"{name}\"; searching instead"));
			answer.search(&name, None, API_SEARCH_LIMIT);
		}
	}
	answer.text()
}

struct Answer<'a> {
	catalog: &'a DiscoveryCatalog,
	blocks: Vec<String>,
	headers: HashSet<String>,
}

impl<'a> Answer<'a> {
	fn new(catalog: &'a DiscoveryCatalog) -> Self {
		Answer {
			catalog,
			blocks: Vec::new(),
			headers: HashSet::new(),
		}
	}

	fn line(&mut self, text: impl Into<String>) {
		self.blocks.push(text.into());
	}

	fn namespace(&mut self, name: &str) {
		let namespaces = find_namespaces(self.catalog, name);
		if namespaces.is_empty() {
			self.line(format!("// no namespace named \"{name}\""));
		}
		for namespace in namespaces {
			self.namespace_view(namespace);
		}
	}

	fn namespace_view(&mut self, namespace: &DiscoveryNamespace) {
		if self.fitting(namespace, "full") || self.fitting(namespace, "summary") {
			return;
		}
		let tools = tools_of(self.catalog, namespace);
		let header = self.header(Some(&namespace.name));
		let prefix = format!("{}__", namespace.name);
		let names: Vec<String> = tools
			.iter()
			.map(|tool| tool.name.strip_prefix(&prefix).unwrap_or(&tool.name).to_owned())
			.collect();
		let called = if tools.iter().all(|tool| tool.name.starts_with(&prefix)) {
			format!(", called as tools.{}<name>(args)", to_codemode_identifier(&prefix))
		} else {
			String::new()
		};
		let examples: Vec<String> = names
			.iter()
			.take(2)
			.map(|name| serde_json::to_string(name).unwrap_or_default())
			.collect();
		let block = vec![
			header,
			format!(
				"// {} tools{called}. Signatures, several names at once: api({}); search: api({{ query: \"what you want to do\", namespace: \"{}\" }}).",
				tools.len(),
				examples.join(", "),
				namespace.name
			),
			names.join(", "),
		]
		.into_iter()
		.filter(|part| !part.is_empty())
		.collect::<Vec<_>>()
		.join("\n");
		self.blocks.push(block);
	}

	fn fitting(&mut self, namespace: &DiscoveryNamespace, detail: &str) -> bool {
		let tools = tools_of(self.catalog, namespace);
		let mut rendered = vec![self.header(Some(&namespace.name))];
		rendered.extend(tools.iter().map(|tool| signature(tool, detail)));
		let text = rendered
			.into_iter()
			.filter(|part| !part.is_empty())
			.collect::<Vec<_>>()
			.join("\n");
		if text.chars().count() > NAMESPACE_BUDGET {
			return false;
		}
		self.blocks.push(text);
		true
	}

	fn tools(&mut self, tools: &[&DiscoveryTool]) {
		let rendered: Vec<String> = tools
			.iter()
			.map(|tool| {
				let header = self.header(tool.namespace.as_deref());
				let signature = signature(tool, "full");
				if header.is_empty() {
					signature
				} else {
					format!("{header}\n{signature}")
				}
			})
			.collect();
		self.blocks.push(rendered.join("\n"));
	}

	fn search(&mut self, query: &str, namespace: Option<&str>, limit: usize) {
		let within = namespace.map(|name| find_namespaces(self.catalog, name));
		if let Some(within) = &within
			&& !within.is_empty()
			&& within.iter().all(|candidate| self.fitting_ref(candidate, "full"))
		{
			for candidate in within {
				self.fitting(candidate, "full");
			}
			return;
		}
		let where_text = namespace.map(|name| format!(" in {name}")).unwrap_or_default();
		let found = match &within {
			Some(within) if within.is_empty() || query.is_empty() => Vec::new(),
			_ => search_catalog(self.catalog, query, limit, within.as_deref()),
		};
		if found.is_empty() {
			if within.as_ref().is_some_and(|values| values.is_empty()) {
				self.line(format!("// no namespace named \"{}\"", namespace.unwrap_or("")));
			} else {
				self.line(format!("// nothing matches \"{query}\"{where_text}"));
			}
			self.unsearched(within.as_deref());
			return;
		}
		let mut lines = vec![format!("// best matches for \"{query}\"{where_text}")];
		for (index, tool) in found.iter().enumerate() {
			if index < FULL_SEARCH_HITS {
				let header = self.header(tool.namespace.as_deref());
				if !header.is_empty() {
					lines.push(header);
				}
				lines.push(signature(tool, "hit"));
			} else {
				lines.push(brief(tool));
			}
		}
		if found.len() > FULL_SEARCH_HITS {
			lines.push("// full signatures: api(\"<name>\")".into());
		}
		self.blocks.push(lines.join("\n"));
		self.unsearched(within.as_deref());
	}

	fn fitting_ref(&self, namespace: &DiscoveryNamespace, detail: &str) -> bool {
		let tools = tools_of(self.catalog, namespace);
		let mut rendered = vec![self.header_ref(Some(&namespace.name))];
		rendered.extend(tools.iter().map(|tool| signature(tool, detail)));
		rendered
			.into_iter()
			.filter(|part| !part.is_empty())
			.collect::<Vec<_>>()
			.join("\n")
			.chars()
			.count() <= NAMESPACE_BUDGET
	}

	fn unsearched(&mut self, within: Option<&[&DiscoveryNamespace]>) {
		let connecting: Vec<&DiscoveryNamespace> = match within {
			Some(within) => within
				.iter()
				.copied()
				.filter(|namespace| is_connecting(namespace, tools_of(self.catalog, namespace).len()))
				.collect(),
			None => self
				.catalog
				.namespaces
				.iter()
				.filter(|namespace| is_connecting(namespace, tools_of(self.catalog, namespace).len()))
				.collect(),
		};
		if connecting.is_empty() {
			return;
		}
		let names = connecting
			.iter()
			.map(|namespace| namespace.name.clone())
			.collect::<Vec<_>>()
			.join(", ");
		self.line(format!(
			"// not searched, still connecting: {names}; look again in a later script, or call a tool by name"
		));
	}

	fn header(&mut self, name: Option<&str>) -> String {
		let Some(name) = name else {
			return String::new();
		};
		if self.headers.contains(name) {
			return String::new();
		}
		self.headers.insert(name.to_owned());
		self.header_text(name)
	}

	fn header_ref(&self, name: Option<&str>) -> String {
		match name {
			Some(name) if !self.headers.contains(name) => self.header_text(name),
			_ => String::new(),
		}
	}

	fn header_text(&self, name: &str) -> String {
		let namespace = self.catalog.namespaces.iter().find(|candidate| candidate.name == name);
		let connecting =
			namespace.is_some_and(|namespace| is_connecting(namespace, tools_of(self.catalog, namespace).len()));
		let title = if connecting {
			format!("// {name} ({PENDING_NOTE})")
		} else {
			format!("// {name}")
		};
		let text = namespace
			.and_then(|namespace| namespace.instructions.as_deref())
			.map(|instructions| instructions.split_whitespace().collect::<Vec<_>>().join(" "))
			.unwrap_or_default();
		if text.is_empty() {
			title
		} else if text.chars().count() > INSTRUCTIONS_CHARS {
			format!("{title} (instructions: describeNamespace(\"{name}\"))")
		} else {
			format!("{title}\n// {}", comment(&text))
		}
	}

	fn text(&self) -> String {
		self.blocks.join("\n\n")
	}
}

fn signature(tool: &DiscoveryTool, detail: &str) -> String {
	let description = tool.description.as_deref().map(str::trim).unwrap_or("");
	let first = first_sentence(description);
	let whole = detail == "full" || (detail == "hit" && description.chars().count() <= HIT_DESCRIPTION_CHARS);
	let lines: Vec<String> = if whole {
		description.split('\n').map(str::to_owned).collect()
	} else if first.chars().count() < description.chars().count() {
		vec![format!("{first} …")]
	} else {
		vec![first]
	};
	let input = match &tool.input_schema {
		Some(schema) => schema_to_type(schema, Some(16_000)),
		None => "unknown".into(),
	};
	let output = match &tool.output_schema {
		Some(schema) => schema_to_type(schema, Some(16_000)),
		None => "unknown".into(),
	};
	let mut rendered: Vec<String> = lines
		.iter()
		.filter(|line| !line.trim().is_empty())
		.map(|line| format!("// {}", comment(line)))
		.collect();
	rendered.push(format!(
		"tools.{}(args: {input}): Promise<{output}>;",
		to_codemode_identifier(&tool.name)
	));
	rendered.join("\n")
}

fn brief(tool: &DiscoveryTool) -> String {
	let schema = tool.input_schema.as_ref().and_then(is_object);
	let required: HashSet<&str> = schema
		.and_then(|schema| schema.get("required"))
		.and_then(JsonValue::as_array)
		.map(|list| list.iter().filter_map(JsonValue::as_str).collect())
		.unwrap_or_default();
	let params: Vec<String> = schema
		.and_then(|schema| schema.get("properties"))
		.and_then(JsonValue::as_object)
		.map(|properties| {
			properties
				.keys()
				.map(|name| {
					if required.contains(name.as_str()) {
						name.clone()
					} else {
						format!("{name}?")
					}
				})
				.collect()
		})
		.unwrap_or_default();
	format!(
		"{}({}) — {}",
		to_codemode_identifier(&tool.name),
		params.join(", "),
		first_sentence(tool.description.as_deref().map(str::trim).unwrap_or(""))
	)
}

/// The first sentence: up to the first period followed by whitespace, or the first line.
fn first_sentence(text: &str) -> String {
	let bytes = text.as_bytes();
	for (index, byte) in bytes.iter().enumerate() {
		if *byte == b'.' && (index + 1 == bytes.len() || bytes[index + 1].is_ascii_whitespace()) {
			return text[..=index].trim().to_owned();
		}
		if *byte == b'\n' {
			return text[..index].trim().to_owned();
		}
	}
	text.trim().to_owned()
}

fn comment(text: &str) -> String {
	text.replace("*/", "*\\/")
}

/// Re-exported for hosts that build catalogs from schemas.
pub fn tool_spec_from_schema(name: &str, schema: &JsonValue) -> Option<JsonValue> {
	resolve_schema_ref(name, schema).map(JsonValue::Object)
}
