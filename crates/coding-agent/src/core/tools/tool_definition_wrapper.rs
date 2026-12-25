//! Port of `packages/coding-agent/src/core/tools/tool-definition-wrapper.ts`.
//!
//! The reference wraps extension `ToolDefinition`s into `AgentTool`s for the core runtime. Rusty
//! wraps built-in and extension-registered tool definitions; the type surface carries the common fields
//! and renderers the core needs.

use std::sync::Arc;

use rusty_ai::types::ConstrainedSamplingConfig;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::core::tools::default_constrained_sampling;
use crate::core::tools::renderers::types::{RenderCallFn, RenderResultFn, RenderShell};
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};

pub type ExtensionToolContext = ToolContext;
pub type ToolContextFactory = Arc<dyn Fn(&str, Option<CancellationToken>) -> ExtensionToolContext + Send + Sync>;

pub type ToolExecuteFn = Arc<
	dyn Fn(
			&str,
			Value,
			ToolContext,
			Option<ToolUpdateCallback>,
			Option<ExtensionToolContext>,
		) -> ToolFuture<'static, Result<ToolResult, ToolError>>
		+ Send
		+ Sync,
>;

#[derive(Clone)]
pub struct ToolDefinition {
	pub name: String,
	pub label: String,
	pub description: String,
	pub prompt_snippet: Option<String>,
	pub prompt_guidelines: Vec<String>,
	pub parameters: Value,
	pub constrained_sampling: Option<ConstrainedSamplingConfig>,
	pub output_schema: Option<Value>,
	pub prepare_arguments: Option<Arc<dyn Fn(Value) -> Value + Send + Sync>>,
	pub execute: ToolExecuteFn,
	pub render_shell: Option<RenderShell>,
	pub render_call: Option<RenderCallFn>,
	pub render_result: Option<RenderResultFn>,
}

impl ToolDefinition {
	/// The inert renderer subset of this definition, for `ToolExecutionComponent`.
	pub fn renderers(&self) -> crate::core::tools::renderers::types::ToolRenderers {
		crate::core::tools::renderers::types::ToolRenderers {
			render_shell: self.render_shell,
			render_call: self.render_call.clone(),
			render_result: self.render_result.clone(),
		}
	}
}

pub struct WrappedToolDefinition {
	definition: ToolDefinition,
	ctx_factory: Option<ToolContextFactory>,
}

impl AgentTool for WrappedToolDefinition {
	fn name(&self) -> &str {
		&self.definition.name
	}

	fn label(&self) -> &str {
		&self.definition.label
	}

	fn description(&self) -> &str {
		&self.definition.description
	}

	fn parameters(&self) -> Value {
		self.definition.parameters.clone()
	}

	fn constrained_sampling(&self) -> Option<ConstrainedSamplingConfig> {
		self.definition.constrained_sampling.clone()
	}

	fn output_schema(&self) -> Option<Value> {
		self.definition.output_schema.clone()
	}

	fn prepare_arguments(&self, args: Value) -> Value {
		match &self.definition.prepare_arguments {
			Some(prepare) => prepare(args.clone()),
			None => args,
		}
	}

	fn execute(
		&self,
		tool_call_id: &str,
		params: Value,
		ctx: ToolContext,
		on_update: Option<ToolUpdateCallback>,
	) -> ToolFuture<'_, Result<ToolResult, ToolError>> {
		let ext_ctx = self
			.ctx_factory
			.as_ref()
			.map(|factory| factory(tool_call_id, ctx.signal.clone()));
		let execute = self.definition.execute.clone();
		execute(tool_call_id, params, ctx, on_update, ext_ctx)
	}
}

/// Wrap a `ToolDefinition` into an `AgentTool` for the core runtime.
pub fn wrap_tool_definition(definition: ToolDefinition, ctx_factory: Option<ToolContextFactory>) -> Arc<dyn AgentTool> {
	Arc::new(WrappedToolDefinition {
		definition,
		ctx_factory,
	})
}

/// Wrap multiple `ToolDefinition`s into `AgentTool`s for the core runtime.
pub fn wrap_tool_definitions(
	definitions: Vec<ToolDefinition>,
	ctx_factory: Option<ToolContextFactory>,
) -> Vec<Arc<dyn AgentTool>> {
	definitions
		.into_iter()
		.map(|definition| wrap_tool_definition(definition, ctx_factory.clone()))
		.collect()
}

/// Synthesize a minimal `ToolDefinition` from an `AgentTool`.
pub fn create_tool_definition_from_agent_tool(tool: Arc<dyn AgentTool>) -> ToolDefinition {
	let prepare_tool = tool.clone();
	let execute_tool = tool.clone();
	ToolDefinition {
		name: tool.name().to_owned(),
		label: tool.label().to_owned(),
		description: tool.description().to_owned(),
		prompt_snippet: None,
		prompt_guidelines: Vec::new(),
		parameters: tool.parameters(),
		constrained_sampling: tool
			.constrained_sampling()
			.or_else(|| default_constrained_sampling(tool.name())),
		output_schema: tool.output_schema(),
		prepare_arguments: Some(Arc::new(move |args| prepare_tool.prepare_arguments(args))),
		execute: Arc::new(move |tool_call_id, params, ctx, on_update, _ctx_override| {
			let tool = execute_tool.clone();
			let tool_call_id = tool_call_id.to_owned();
			Box::pin(async move { tool.execute(&tool_call_id, params, ctx, on_update).await })
		}),
		render_shell: None,
		render_call: None,
		render_result: None,
	}
}
