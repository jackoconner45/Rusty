//! Port of `packages/coding-agent/src/core/compaction/index.ts`.

pub mod agent_message;
pub mod branch_summarization;
#[allow(clippy::module_inception)]
pub mod compaction;
pub mod utils;

pub use agent_message::{
	AgentMessage, BashExecutionMessage, BranchSummaryMessage, CompactionSummaryMessage, CustomMessage, convert_to_llm,
};
pub use branch_summarization::*;
pub use compaction::*;
pub use utils::{
	FileOperations, SUMMARIZATION_SYSTEM_PROMPT, compute_file_lists, create_file_ops, extract_file_ops_from_message,
	format_file_operations, serialize_conversation,
};
