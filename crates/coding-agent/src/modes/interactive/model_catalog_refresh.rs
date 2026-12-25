//! Port of `packages/coding-agent/src/modes/interactive/model-catalog-refresh.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use rusty_ai::models::{ModelsRefreshOptions, ModelsRefreshResult};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::core::model_runtime::ModelRuntime;
use crate::utils::abort::{AbortError, race_with_abort_signal};

struct ActiveRefresh {
	controller: CancellationToken,
	receiver: watch::Receiver<Option<ModelsRefreshResult>>,
	waiters: usize,
	id: u64,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static ACTIVE: LazyLock<Mutex<HashMap<usize, ActiveRefresh>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Share concurrent interactive catalog refreshes while keeping each caller's cancellation independent.
pub async fn refresh_model_catalogs(
	model_runtime: Arc<ModelRuntime>,
	signal: Option<CancellationToken>,
) -> Result<ModelsRefreshResult, AbortError> {
	let key = Arc::as_ptr(&model_runtime) as usize;
	let (rx, id, is_new) = {
		let mut map = ACTIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some(active) = map.get_mut(&key) {
			active.waiters += 1;
			(active.receiver.clone(), active.id, false)
		} else {
			let controller = CancellationToken::new();
			let (sender, receiver) = watch::channel(None);
			let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
			map.insert(
				key,
				ActiveRefresh {
					controller: controller.clone(),
					receiver,
					waiters: 1,
					id,
				},
			);
			let runtime = Arc::clone(&model_runtime);
			let task_controller = controller.clone();
			tokio::spawn(async move {
				let result = runtime
					.refresh(ModelsRefreshOptions {
						cancel: Some(task_controller),
						..Default::default()
					})
					.await;
				let _ = sender.send(Some(result));
			});
			(map.get(&key).unwrap().receiver.clone(), id, true)
		}
	};
	let _ = is_new;
	let wait_for_result = async {
		let mut receiver = rx;
		loop {
			if let Some(result) = receiver.borrow().clone() {
				break result;
			}
			if receiver.changed().await.is_err() {
				break ModelsRefreshResult::default();
			}
		}
	};
	let result = race_with_abort_signal(wait_for_result, signal.as_ref()).await;
	{
		let mut map = ACTIVE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some(active) = map.get_mut(&key)
			&& active.id == id
		{
			active.waiters = active.waiters.saturating_sub(1);
			if active.waiters == 0 {
				active.controller.cancel();
				map.remove(&key);
			}
		}
	}
	result
}
