// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
//! Port of `packages/codemode`: code-mode script parsing, tool declarations, discovery, and a QuickJS execution
//! sandbox (`rquickjs`).

#![deny(unsafe_code)]

pub mod declarations;
pub mod discovery;
pub mod names;
pub mod ranking;
pub mod runtime;
pub mod source;
pub mod types;

pub use declarations::{
	RenderDeclarationsOptions, describe_tool_output, render_declarations, render_tool_output_type, render_tool_sample,
	render_tool_signature, resolve_schema_ref, schema_to_type,
};
pub use discovery::{
	CODEMODE_DESCRIPTION, DISCOVERY_GLOBALS, DiscoveryCatalog, DiscoveryNamespace, DiscoveryTool, codemode_section,
	describe_namespace, describe_tool, discover, named_namespaces, offered_tools_line, search_catalog, search_tools,
};
pub use names::{comparable_name, find_tool_named, pending_namespace_of, to_codemode_identifier};
pub use ranking::{SearchDocument, rank_documents, tokenize, tool_search_text};
pub use runtime::execution::{
	CodemodeError, CodemodeExecuteOptions, CodemodeResult, CodemodeSandboxBaseOptions, CodemodeToolContext,
};
pub use runtime::inline::{DEFAULT_INTERRUPT_BUDGET, InlineCodemodeSandbox};
pub use runtime::protocol::{HostToWorkerMessage, VmStartData, WorkerToHostMessage};
pub use source::{
	CODEMODE_OPTIONS_PREFIX, CODEMODE_SOURCE_GRAMMAR, CodemodeSourceError, CodemodeSourceOptions, ParsedCodemodeSource,
	parse_codemode_source,
};
pub use types::*;
