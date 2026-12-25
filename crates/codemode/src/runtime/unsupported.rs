//! Transports this port does not embed: the worker-thread sandbox, remote isolates, and the wasm loader.
//!
//! The reference runs the same VM behind Node/Bun worker threads (`CodemodeSandbox`), over RPC
//! (`RemoteCodemodeSandbox`) and in Cloudflare Workers. Rust embeds the VM directly (`InlineCodemodeSandbox`), so
//! these constructors fail loudly instead of pretending to work.

use crate::runtime::execution::CodemodeError;

/// Compiled `quickjs-wasi` module; unused by the embedded VM.
#[derive(Clone, Debug)]
pub struct CodemodeWasmModule {
	pub bytes: Vec<u8>,
}

/// The reference's wasm loader; the embedded engine ships its own QuickJS.
pub fn load_quickjs_wasm() -> Result<CodemodeWasmModule, String> {
	Err("loadQuickJSWasm() is not ported: rusty-codemode embeds QuickJS through rquickjs".into())
}

/// Worker-thread sandbox: not ported.
pub struct CodemodeSandbox;

impl CodemodeSandbox {
	pub fn new() -> Result<Self, CodemodeError> {
		Err(CodemodeError::sandbox(
			"CodemodeSandbox (worker-thread VM) is not ported; use InlineCodemodeSandbox",
		))
	}
}

/// Remote sandbox: not ported.
pub struct RemoteCodemodeSandbox;

impl RemoteCodemodeSandbox {
	pub fn new() -> Result<Self, CodemodeError> {
		Err(CodemodeError::sandbox(
			"RemoteCodemodeSandbox is not ported; use InlineCodemodeSandbox",
		))
	}
}
