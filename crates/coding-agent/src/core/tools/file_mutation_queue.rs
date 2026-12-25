//! Port of `packages/coding-agent/src/core/tools/file-mutation-queue.ts`.
//!
//! Serializes mutations of the same file while letting different files run in
//! parallel. The reference chains JS promises in request order; the port uses one
//! async mutex per resolved path (acquired in sorted order for multi-path calls to
//! avoid deadlock). Observable behavior — no two writes to one file interleave —
//! matches.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Mutex as AsyncMutex;

use crate::utils::paths::{PathInputOptions, get_path_comparison_key, resolve_path};

fn queues() -> &'static Mutex<HashMap<String, Arc<AsyncMutex<()>>>> {
	static QUEUES: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
	QUEUES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn queue_key(file_path: &str) -> String {
	let resolved = resolve_path(file_path, file_path, &PathInputOptions::default());
	let canonical = std::fs::canonicalize(&resolved)
		.map(|path| path.to_string_lossy().into_owned())
		.unwrap_or(resolved);
	get_path_comparison_key(&canonical)
}

fn lock_for(key: &str) -> Arc<AsyncMutex<()>> {
	let mut map = queues().lock().expect("mutation queue lock poisoned");
	map.entry(key.to_string())
		.or_insert_with(|| Arc::new(AsyncMutex::new(())))
		.clone()
}

/// Serialize a mutation with every mutation of the same file.
pub async fn with_file_mutation_queue<F, T>(file_path: &str, f: F) -> T
where
	F: Future<Output = T>,
{
	with_file_mutation_queues(&[file_path.to_string()], f).await
}

/// Serialize a mutation with mutations of any of `file_paths`.
pub async fn with_file_mutation_queues<F, T, I>(file_paths: I, f: F) -> T
where
	F: Future<Output = T>,
	I: IntoIterator,
	I::Item: AsRef<str>,
{
	let mut keys: BTreeSet<String> = BTreeSet::new();
	for file_path in file_paths {
		keys.insert(queue_key(file_path.as_ref()));
	}
	let locks: Vec<Arc<AsyncMutex<()>>> = keys.iter().map(|key| lock_for(key)).collect();
	let mut guards = Vec::with_capacity(locks.len());
	for lock in &locks {
		guards.push(lock.clone().lock_owned().await);
	}
	f.await
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::time::Duration;

	#[tokio::test]
	async fn same_file_mutations_do_not_interleave() {
		let dir = std::env::temp_dir().join(format!("rusty-mutq-{}", std::process::id()));
		let _ = std::fs::create_dir_all(&dir);
		let path = dir.join("file.txt").to_string_lossy().into_owned();
		let counter = Arc::new(AtomicUsize::new(0));
		let max_seen = Arc::new(AtomicUsize::new(0));

		let mut handles = Vec::new();
		for _ in 0..4 {
			let path = path.clone();
			let counter = counter.clone();
			let max_seen = max_seen.clone();
			handles.push(tokio::spawn(async move {
				with_file_mutation_queue(&path, async {
					let value = counter.fetch_add(1, Ordering::SeqCst) + 1;
					max_seen.fetch_max(value, Ordering::SeqCst);
					tokio::time::sleep(Duration::from_millis(5)).await;
					counter.fetch_sub(1, Ordering::SeqCst);
				})
				.await;
			}));
		}
		for handle in handles {
			handle.await.unwrap();
		}
		assert_eq!(max_seen.load(Ordering::SeqCst), 1);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
