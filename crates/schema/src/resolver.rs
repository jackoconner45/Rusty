//! Reference resolution of one compile: schema resources, anchors and JSON Pointers over the root schema and the
//! registered documents. A `Resolver` lives only while a schema compiles (or while its errors are explained).
//!
//! pi indexes lazily, on the first reference or `$id` a walker meets. The index here is built once in the
//! constructor, which is observably the same: every registered document is walked before any reference resolves.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use percent_encoding::percent_decode_str;
use serde_json::Value as JsonValue;
use url::Url;

use crate::types::{CompileOptions, Draft, JsonSchema, SchemaError};

/// A schema and the base URI its references resolve against.
pub struct Resolved<'a> {
	pub node: &'a JsonValue,
	pub base: String,
}

/// The base URI of a root schema without `$id`; relative references resolve against it.
pub const DEFAULT_BASE: &str = "https://json-schema.invalid/root.json";

/// Where a schema lives: its document and the key path from that document's root.
#[derive(Clone, Debug)]
struct Target {
	doc: String,
	path: Vec<String>,
}

pub struct Resolver {
	pub draft: Draft,
	pub root_base: String,
	/// URI (with a `#name` fragment) of every `$dynamicAnchor`, to its schema.
	dynamic_anchors: HashMap<String, Target>,
	docs: HashMap<String, Box<JsonValue>>,
	index: Index,
	reject_unresolved: bool,
	/// The references that named nothing and resolved to `false` (with `unresolvedRefs: "reject"`).
	unresolved: Mutex<HashSet<String>>,
}

#[derive(Default)]
struct Index {
	/// Schema object pointer to the base URI it was indexed under.
	base_uri_of: HashMap<usize, String>,
	/// The canonical `(document, path)` key of every indexed node.
	key_of: HashMap<usize, String>,
	resources: HashMap<String, Target>,
	anchors: HashMap<String, Target>,
}

pub fn pointer_of(node: &JsonValue) -> usize {
	node as *const JsonValue as usize
}

impl Resolver {
	pub fn new(root: &JsonSchema, options: &CompileOptions) -> Self {
		let mut docs: HashMap<String, Box<JsonValue>> = HashMap::new();
		for (uri, schema) in &options.schemas {
			let doc = document_of(&resolve_uri(uri, DEFAULT_BASE)).to_owned();
			docs.insert(doc, Box::new(schema.clone()));
		}
		docs.insert(DEFAULT_BASE.to_owned(), Box::new(root.clone()));
		let mut index = Index::default();
		index.resources.insert(
			DEFAULT_BASE.to_owned(),
			Target {
				doc: DEFAULT_BASE.to_owned(),
				path: Vec::new(),
			},
		);
		let mut dynamic_anchors = HashMap::new();
		for (doc, value) in &docs {
			let mut path = Vec::new();
			index_value(
				&mut index,
				&mut dynamic_anchors,
				options.draft,
				value,
				doc,
				doc,
				&mut path,
			);
		}
		Resolver {
			draft: options.draft,
			root_base: DEFAULT_BASE.to_owned(),
			dynamic_anchors,
			docs,
			index,
			reject_unresolved: options.unresolved_refs == crate::types::UnresolvedRefs::Reject,
			unresolved: Mutex::new(HashSet::new()),
		}
	}

	/// The root schema.
	pub fn root_schema(&self) -> &JsonValue {
		&self.docs[DEFAULT_BASE]
	}

	/// The base URI of `node`, whose parent has `base`: its `$id` changes it, unless draft 7 makes the `$id` inert.
	pub fn base_for(&self, node: &JsonValue, base: &str) -> String {
		if let Some(indexed) = self.index.base_uri_of.get(&pointer_of(node)) {
			return indexed.clone();
		}
		let Some(id) = node.get("$id").and_then(JsonValue::as_str) else {
			return base.to_owned();
		};
		if self.draft == Draft::Draft7 && (node.get("$ref").is_some_and(JsonValue::is_string) || id.starts_with('#')) {
			return base.to_owned();
		}
		document_of(&resolve_uri(id, base)).to_owned()
	}

	/// The canonical key of `node` within the indexed documents; `None` for a node that was built during compile.
	pub fn key_of(&self, node: &JsonValue) -> Option<&str> {
		self.index.key_of.get(&pointer_of(node)).map(String::as_str)
	}

	/// The schema a reference names, with the base URI it compiles under. With `unresolvedRefs: "reject"`, a
	/// reference that names nothing resolves to `false`, the schema no value passes.
	pub fn resolve(&self, reference: &str, base: &str) -> Result<Resolved<'_>, SchemaError> {
		match self.find(reference, base) {
			Ok(resolved) => Ok(resolved),
			Err(error) => {
				if !self.reject_unresolved {
					return Err(error);
				}
				self.unresolved
					.lock()
					.expect("unresolved set")
					.insert(resolve_uri(reference, base));
				let node = self.false_node();
				Ok(Resolved {
					node,
					base: base.to_owned(),
				})
			}
		}
	}

	/// The shared `false` schema a rejected reference resolves to.
	fn false_node(&self) -> &JsonValue {
		static FALSE: std::sync::OnceLock<JsonValue> = std::sync::OnceLock::new();
		FALSE.get_or_init(|| JsonValue::Bool(false))
	}

	/// Whether `reference`, from `base`, named nothing and resolved to `false`.
	pub fn is_unresolved(&self, reference: &str, base: &str) -> bool {
		self.unresolved
			.lock()
			.expect("unresolved set")
			.contains(&resolve_uri(reference, base))
	}

	fn find(&self, reference: &str, base: &str) -> Result<Resolved<'_>, SchemaError> {
		let uri = resolve_uri(reference, base);
		let doc = document_of(&uri);
		let fragment = if uri.len() > doc.len() {
			percent_decode_str(&uri[doc.len() + 1..])
				.decode_utf8_lossy()
				.into_owned()
		} else {
			String::new()
		};
		let root = match self.index.resources.get(doc) {
			Some(target) => self.walk(target)?,
			None => self.docs.get(doc).map(|boxed| &**boxed).ok_or_else(|| {
				SchemaError::UnresolvedRef(format!("Unresolved $ref {reference} (no schema registered for {doc})"))
			})?,
		};
		if fragment.is_empty() {
			return Ok(Resolved {
				node: root,
				base: doc.to_owned(),
			});
		}
		if fragment.starts_with('/') {
			return self.pointer(root, doc, &fragment);
		}
		let key = format!("{doc}#{fragment}");
		let Some(target) = self.index.anchors.get(&key) else {
			return Err(SchemaError::UnresolvedRef(format!(
				"Unresolved $ref {reference} (no anchor {fragment} in {doc})"
			)));
		};
		let node = self.walk(target)?;
		let base = self
			.index
			.base_uri_of
			.get(&pointer_of(node))
			.cloned()
			.unwrap_or_else(|| doc.to_owned());
		Ok(Resolved { node, base })
	}

	/// Whether `node` is the root of the schema resource at `base`.
	pub fn is_resource(&self, node: &JsonValue, base: &str) -> bool {
		match self.index.resources.get(base) {
			Some(target) => self.walk(target).is_ok_and(|root| std::ptr::eq(root, node)),
			None => false,
		}
	}

	fn walk(&self, target: &Target) -> Result<&JsonValue, SchemaError> {
		let mut node = self
			.docs
			.get(&target.doc)
			.map(|boxed| &**boxed)
			.ok_or_else(|| SchemaError::UnresolvedRef(format!("Unresolved $ref in {}", target.doc)))?;
		for segment in &target.path {
			node = self.step(node, segment, &target.doc)?;
		}
		Ok(node)
	}

	fn step<'a>(&self, node: &'a JsonValue, segment: &str, doc: &str) -> Result<&'a JsonValue, SchemaError> {
		match node {
			JsonValue::Object(object) => object
				.get(segment)
				.ok_or_else(|| SchemaError::UnresolvedRef(format!("Unresolved $ref {segment} in {doc}"))),
			JsonValue::Array(items) => {
				let index: usize = segment
					.parse()
					.map_err(|_| SchemaError::UnresolvedRef(format!("Unresolved $ref {segment} in {doc}")))?;
				items
					.get(index)
					.ok_or_else(|| SchemaError::UnresolvedRef(format!("Unresolved $ref {segment} in {doc}")))
			}
			_ => Err(SchemaError::UnresolvedRef(format!(
				"Unresolved $ref {segment} in {doc}"
			))),
		}
	}

	fn pointer<'a>(&self, root: &'a JsonValue, base: &str, fragment: &str) -> Result<Resolved<'a>, SchemaError> {
		let mut node = root;
		let mut node_base = base.to_owned();
		for raw in fragment.split('/').skip(1) {
			let key = raw.replace("~1", "/").replace("~0", "~");
			node = self
				.step(node, &key, base)
				.map_err(|_| SchemaError::UnresolvedRef(format!("Unresolved $ref #{fragment} in {base}")))?;
			if let Some(indexed) = self.index.base_uri_of.get(&pointer_of(node)) {
				node_base = indexed.clone();
			}
		}
		Ok(Resolved { node, base: node_base })
	}

	/// The target at a dynamic anchor key, with its node and base.
	pub fn dynamic_target(&self, key: &str) -> Option<(&JsonValue, String)> {
		let target = self.dynamic_anchors.get(key)?;
		let node = self.walk(target).ok()?;
		let base = self
			.index
			.base_uri_of
			.get(&pointer_of(node))
			.cloned()
			.unwrap_or_else(|| target.doc.clone());
		Some((node, base))
	}
}

#[allow(clippy::too_many_arguments)]
fn index_value(
	index: &mut Index,
	dynamic_anchors: &mut HashMap<String, Target>,
	draft: Draft,
	node: &JsonValue,
	base: &str,
	doc_key: &str,
	path: &mut Vec<String>,
) {
	if !is_schema_object(node) || index.base_uri_of.contains_key(&pointer_of(node)) {
		return;
	}
	let mut node_base = base.to_owned();
	// In draft 7 a `$ref` makes every sibling keyword, `$id` included, inert.
	let ref_only = draft == Draft::Draft7 && node.get("$ref").is_some_and(JsonValue::is_string);
	if !ref_only && let Some(id) = node.get("$id").and_then(JsonValue::as_str) {
		if draft == Draft::Draft7 && id.starts_with('#') {
			let key = format!("{}{}", document_of(base), id);
			index.anchors.insert(
				key,
				Target {
					doc: doc_key.to_owned(),
					path: path.clone(),
				},
			);
		} else {
			let uri = resolve_uri(id, base);
			let document = document_of(&uri).to_owned();
			node_base = document.clone();
			index.resources.insert(
				document.clone(),
				Target {
					doc: doc_key.to_owned(),
					path: path.clone(),
				},
			);
			if uri.len() > document.len() + 1 {
				index.anchors.insert(
					uri,
					Target {
						doc: doc_key.to_owned(),
						path: path.clone(),
					},
				);
			}
		}
	}
	index.base_uri_of.insert(pointer_of(node), node_base.clone());
	index.key_of.insert(
		pointer_of(node),
		format!("{}#{}", document_of(base), path.join("\u{1f}")),
	);
	if ref_only {
		return;
	}
	if draft != Draft::Draft7 {
		if let Some(anchor) = node.get("$anchor").and_then(JsonValue::as_str) {
			let key = format!("{node_base}#{anchor}");
			index.anchors.insert(
				key,
				Target {
					doc: doc_key.to_owned(),
					path: path.clone(),
				},
			);
		}
		if let Some(anchor) = node.get("$dynamicAnchor").and_then(JsonValue::as_str) {
			let key = format!("{node_base}#{anchor}");
			let target = Target {
				doc: doc_key.to_owned(),
				path: path.clone(),
			};
			index.anchors.insert(key.clone(), target.clone());
			dynamic_anchors.insert(key, target);
		}
	}
	for key in SCHEMA_KEYWORDS {
		if let Some(child) = node.get(*key)
			&& is_schema_object(child)
		{
			path.push((*key).to_owned());
			index_value(index, dynamic_anchors, draft, child, &node_base, doc_key, path);
			path.pop();
		}
	}
	for key in MAP_KEYWORDS {
		if let Some(JsonValue::Object(map)) = node.get(*key) {
			for (name, child) in map {
				if is_schema_object(child) {
					path.push((*key).to_owned());
					path.push(name.clone());
					index_value(index, dynamic_anchors, draft, child, &node_base, doc_key, path);
					path.pop();
					path.pop();
				}
			}
		}
	}
	for key in ARRAY_KEYWORDS {
		if let Some(JsonValue::Array(list)) = node.get(*key) {
			for (i, child) in list.iter().enumerate() {
				if is_schema_object(child) {
					path.push((*key).to_owned());
					path.push(i.to_string());
					index_value(index, dynamic_anchors, draft, child, &node_base, doc_key, path);
					path.pop();
					path.pop();
				}
			}
		}
	}
}

const SCHEMA_KEYWORDS: &[&str] = &[
	"additionalProperties",
	"propertyNames",
	"contains",
	"not",
	"if",
	"then",
	"else",
	"unevaluatedProperties",
	"unevaluatedItems",
	"additionalItems",
	"contentSchema",
	"items",
];

const MAP_KEYWORDS: &[&str] = &[
	"properties",
	"patternProperties",
	"$defs",
	"definitions",
	"dependentSchemas",
	"dependencies",
];

const ARRAY_KEYWORDS: &[&str] = &["allOf", "anyOf", "oneOf", "prefixItems", "items"];

/// Whether `value` is a schema object (not `true`/`false`, an array or a primitive).
pub fn is_schema_object(value: &JsonValue) -> bool {
	value.is_object()
}

/// `reference` resolved against `base`. URNs and other bases a URL parser rejects take fragment-only references.
pub fn resolve_uri(reference: &str, base: &str) -> String {
	match Url::parse(base).and_then(|base| base.join(reference)) {
		Ok(uri) => uri.as_str().to_owned(),
		Err(_) => {
			if reference.starts_with('#') {
				format!("{}{}", document_of(base), reference)
			} else {
				reference.to_owned()
			}
		}
	}
}

/// `uri` without its fragment.
pub fn document_of(uri: &str) -> &str {
	match uri.find('#') {
		Some(hash) => &uri[..hash],
		None => uri,
	}
}
