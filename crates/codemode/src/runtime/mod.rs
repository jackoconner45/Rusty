//! Port of `packages/codemode/src/runtime`: the host-side execution engine and the QuickJS VM.
//!
//! The reference ships several transports for the same VM (worker thread, calling thread, remote isolate). This port
//! runs the VM on the calling thread with `rquickjs` (`InlineCodemodeSandbox`); the worker, remote and Cloudflare
//! transports are not ported and their constructors fail loudly.

pub mod deterministic;
pub mod execution;
pub mod inline;
pub mod prelude_source;
pub mod protocol;
pub mod unsupported;

pub use deterministic::CodemodeRun;
pub use execution::CodemodeToolContext;
pub use inline::{DEFAULT_INTERRUPT_BUDGET, InlineCodemodeSandbox};
pub use protocol::{HostToWorkerMessage, VmStartData, WorkerToHostMessage};
pub use unsupported::{CodemodeSandbox, CodemodeWasmModule, RemoteCodemodeSandbox, load_quickjs_wasm};
