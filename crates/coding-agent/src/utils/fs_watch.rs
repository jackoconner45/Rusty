//! Port of `packages/coding-agent/src/utils/fs-watch.ts`.
//!
//! Node's `fs.watch` has no std equivalent; this polling watcher keeps the same lifecycle:
//! the initial watch can fail and call `on_error`, change callbacks receive
//! `("change" | "rename", filename?)`, and `close_watcher` stops the watcher.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

pub const FS_WATCH_RETRY_DELAY_MS: u64 = 5000;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, PartialEq, Eq)]
struct EntrySignature {
	modified: Option<SystemTime>,
	len: u64,
}

#[derive(Clone, PartialEq, Eq)]
enum Snapshot {
	File(EntrySignature),
	Dir(Vec<(String, EntrySignature)>),
}

pub struct FsWatcher {
	stop: Arc<AtomicBool>,
	handle: Option<JoinHandle<()>>,
}

impl FsWatcher {
	pub fn close(&mut self) {
		self.stop.store(true, Ordering::SeqCst);
		if let Some(handle) = self.handle.take() {
			let _ = handle.join();
		}
	}
}

impl Drop for FsWatcher {
	fn drop(&mut self) {
		self.close();
	}
}

/// Close a watcher if present, ignoring close errors (matching the reference helper).
pub fn close_watcher(watcher: &mut Option<FsWatcher>) {
	if let Some(mut watcher) = watcher.take() {
		watcher.close();
	}
}

/// Start watching a file or directory; if the watch cannot start, call `on_error` and return
/// `None`.
pub fn watch_with_error_handler<L, E>(path: &str, listener: L, on_error: E) -> Option<FsWatcher>
where
	L: Fn(&str, Option<&str>) + Send + 'static,
	E: Fn() + Send + 'static,
{
	let path_buf = PathBuf::from(path);
	let initial = match snapshot(&path_buf) {
		Ok(snapshot) => snapshot,
		Err(_) => {
			on_error();
			return None;
		}
	};
	let stop = Arc::new(AtomicBool::new(false));
	let stop_thread = Arc::clone(&stop);
	let handle = thread::spawn(move || {
		let mut previous = initial;
		while !stop_thread.load(Ordering::SeqCst) {
			thread::sleep(POLL_INTERVAL);
			if stop_thread.load(Ordering::SeqCst) {
				return;
			}
			let current = match snapshot(&path_buf) {
				Ok(snapshot) => snapshot,
				Err(_) => {
					on_error();
					return;
				}
			};
			if current == previous {
				continue;
			}
			let (event, filename) = classify_change(&previous, &current);
			previous = current;
			listener(event, filename.as_deref());
		}
	});
	Some(FsWatcher {
		stop,
		handle: Some(handle),
	})
}

fn snapshot(path: &Path) -> Result<Snapshot, std::io::Error> {
	let metadata = fs::metadata(path)?;
	if metadata.is_dir() {
		let mut entries = Vec::new();
		for entry in fs::read_dir(path)? {
			let entry = entry?;
			let file_type = entry.file_type()?;
			let child_metadata = entry.metadata()?;
			let modified = child_metadata.modified().ok();
			entries.push((
				format!(
					"{}{}",
					entry.file_name().to_string_lossy(),
					if file_type.is_dir() { "/" } else { "" }
				),
				EntrySignature {
					modified,
					len: child_metadata.len(),
				},
			));
		}
		entries.sort_by(|a, b| a.0.cmp(&b.0));
		Ok(Snapshot::Dir(entries))
	} else {
		Ok(Snapshot::File(EntrySignature {
			modified: metadata.modified().ok(),
			len: metadata.len(),
		}))
	}
}

fn classify_change(previous: &Snapshot, current: &Snapshot) -> (&'static str, Option<String>) {
	match (previous, current) {
		(Snapshot::Dir(previous_entries), Snapshot::Dir(current_entries)) => {
			let same_names = previous_entries.len() == current_entries.len()
				&& previous_entries
					.iter()
					.all(|(name, _)| current_entries.iter().any(|(current_name, _)| current_name == name));
			let changed = current_entries
				.iter()
				.find(|entry| !previous_entries.iter().any(|old| old.0 == entry.0 && old.1 == entry.1))
				.or_else(|| {
					previous_entries
						.iter()
						.find(|old| !current_entries.iter().any(|entry| entry.0 == old.0))
				});
			let filename = changed.map(|(name, _)| name.trim_end_matches('/').to_string());
			(if same_names { "change" } else { "rename" }, filename)
		}
		(Snapshot::File(_), Snapshot::File(_)) => ("change", None),
		(Snapshot::File(_), Snapshot::Dir(_)) | (Snapshot::Dir(_), Snapshot::File(_)) => ("rename", None),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::mpsc;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-fs-watch-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[test]
	fn watching_missing_path_returns_none_and_calls_error_handler() {
		let dir = temp_dir("missing");
		let path = dir.join("nope");
		let (tx, rx) = mpsc::channel();
		let watcher = watch_with_error_handler(
			&path.to_string_lossy(),
			|_, _| {},
			move || {
				let _ = tx.send(());
			},
		);
		assert!(watcher.is_none());
		assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn watching_file_reports_modification_and_close_stops_polling() {
		let dir = temp_dir("file");
		let path = dir.join("theme.json");
		fs::write(&path, "one").unwrap();
		let (tx, rx) = mpsc::channel();
		let mut watcher = watch_with_error_handler(
			&path.to_string_lossy(),
			move |event, filename| {
				let _ = tx.send((event.to_string(), filename.map(str::to_string)));
			},
			|| {},
		)
		.expect("watcher");
		thread::sleep(Duration::from_millis(150));
		fs::write(&path, "two!").unwrap();
		let (event, filename) = rx.recv_timeout(Duration::from_secs(2)).expect("change event");
		assert_eq!(event, "change");
		assert_eq!(filename, None);
		watcher.close();
		fs::write(&path, "three").unwrap();
		assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
		let _ = fs::remove_dir_all(&dir);
	}
}
