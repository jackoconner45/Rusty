//! Port of `packages/coding-agent/src/core/footer-data-provider.ts`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::utils::paths::{PathInputOptions, resolve_path};

pub const WATCH_DEBOUNCE_MS: u64 = 500;
pub const POLL_INTERVAL_MS: u64 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitPaths {
	pub repo_dir: String,
	pub common_git_dir: String,
	pub head_path: String,
}

/// Find git metadata paths by walking up from `cwd`, handling worktrees and regular repos.
pub fn find_git_paths(cwd: &str) -> Option<GitPaths> {
	let mut dir = PathBuf::from(cwd);
	loop {
		let git_path = dir.join(".git");
		if git_path.exists() {
			let metadata = fs::metadata(&git_path).ok()?;
			if metadata.is_file() {
				let content = fs::read_to_string(&git_path).ok()?;
				let content = content.trim();
				if let Some(relative) = content.strip_prefix("gitdir: ") {
					let git_dir = resolve_path(relative.trim(), &dir.to_string_lossy(), &PathInputOptions::default());
					let head_path = Path::new(&git_dir).join("HEAD");
					if !head_path.exists() {
						return None;
					}
					let common_dir_path = Path::new(&git_dir).join("commondir");
					let common_git_dir = if common_dir_path.exists() {
						let relative = fs::read_to_string(&common_dir_path).ok()?;
						resolve_path(relative.trim(), &git_dir, &PathInputOptions::default())
					} else {
						git_dir.clone()
					};
					return Some(GitPaths {
						repo_dir: dir.to_string_lossy().into_owned(),
						common_git_dir,
						head_path: head_path.to_string_lossy().into_owned(),
					});
				}
			} else if metadata.is_dir() {
				let head_path = git_path.join("HEAD");
				if !head_path.exists() {
					return None;
				}
				return Some(GitPaths {
					repo_dir: dir.to_string_lossy().into_owned(),
					common_git_dir: git_path.to_string_lossy().into_owned(),
					head_path: head_path.to_string_lossy().into_owned(),
				});
			}
		}
		let parent = dir.parent()?;
		if parent == dir {
			return None;
		}
		dir = parent.to_path_buf();
	}
}

fn resolve_branch_with_git_sync(repo_dir: &str) -> Option<String> {
	let output = Command::new("git")
		.args(["--no-optional-locks", "symbolic-ref", "--quiet", "--short", "HEAD"])
		.current_dir(repo_dir)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	if !output.status.success() {
		return None;
	}
	let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
	if branch.is_empty() { None } else { Some(branch) }
}

#[cfg(test)]
fn is_windows_mounted_repo_path(repo_dir: &str) -> bool {
	let lower = repo_dir.to_ascii_lowercase();
	let Some(rest) = lower.strip_prefix("/mnt/") else {
		return false;
	};
	let mut chars = rest.chars();
	match chars.next() {
		Some(letter) if letter.is_ascii_alphabetic() => matches!(chars.next(), None | Some('/')),
		_ => false,
	}
}

fn resolve_git_branch_sync(git_paths: Option<&GitPaths>) -> Option<String> {
	let paths = git_paths?;
	let content = fs::read_to_string(&paths.head_path).ok()?;
	let content = content.trim();
	if let Some(branch) = content.strip_prefix("ref: refs/heads/") {
		if branch == ".invalid" {
			return Some(resolve_branch_with_git_sync(&paths.repo_dir).unwrap_or_else(|| "detached".to_string()));
		}
		return Some(branch.to_string());
	}
	Some("detached".to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CachedBranch {
	Unset,
	Value(Option<String>),
}

type BranchCallback = Arc<dyn Fn() + Send + Sync>;

struct Inner {
	cwd: String,
	git_paths: Option<GitPaths>,
	cached_branch: CachedBranch,
	extension_statuses: IndexMap<String, String>,
	available_provider_count: usize,
	branch_change_callbacks: HashMap<usize, BranchCallback>,
	next_callback_id: usize,
	pending_change_since: Option<Instant>,
	disposed: bool,
}

/// Unsubscribe handle for [`FooterDataProvider::on_branch_change`].
pub struct BranchChangeSubscription {
	inner: Weak<Mutex<Inner>>,
	id: usize,
}

impl Drop for BranchChangeSubscription {
	fn drop(&mut self) {
		if let Some(inner) = self.inner.upgrade() {
			let mut inner = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.branch_change_callbacks.remove(&self.id);
		}
	}
}

pub struct FooterDataProvider {
	inner: Arc<Mutex<Inner>>,
	_poll_for_head: bool,
	_poll_interval: Duration,
}

impl FooterDataProvider {
	pub fn new(cwd: &str) -> Self {
		let inner = Arc::new(Mutex::new(Inner {
			cwd: cwd.to_string(),
			git_paths: find_git_paths(cwd),
			cached_branch: CachedBranch::Unset,
			extension_statuses: IndexMap::new(),
			available_provider_count: 0,
			branch_change_callbacks: HashMap::new(),
			next_callback_id: 1,
			pending_change_since: None,
			disposed: false,
		}));
		let weak = Arc::downgrade(&inner);
		std::thread::spawn(move || poll_branch_updates(weak));
		Self {
			inner,
			_poll_for_head: cwd.is_empty(),
			_poll_interval: Duration::from_millis(POLL_INTERVAL_MS),
		}
	}

	/// Current git branch, `None` outside a repo, or `Some("detached")`.
	pub fn get_git_branch(&self) -> Option<String> {
		let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if matches!(inner.cached_branch, CachedBranch::Unset) {
			let branch = resolve_git_branch_sync(inner.git_paths.as_ref());
			inner.cached_branch = CachedBranch::Value(branch.clone());
			branch
		} else {
			match &inner.cached_branch {
				CachedBranch::Value(branch) => branch.clone(),
				CachedBranch::Unset => None,
			}
		}
	}

	pub fn get_extension_statuses(&self) -> IndexMap<String, String> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.extension_statuses
			.clone()
	}

	/// Subscribe to git branch changes; the returned handle unsubscribes on drop.
	pub fn on_branch_change(&self, callback: impl Fn() + Send + Sync + 'static) -> BranchChangeSubscription {
		let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let id = inner.next_callback_id;
		inner.next_callback_id += 1;
		inner.branch_change_callbacks.insert(id, Arc::new(callback));
		BranchChangeSubscription {
			inner: Arc::downgrade(&self.inner),
			id,
		}
	}

	pub fn set_extension_status(&self, key: &str, text: Option<&str>) {
		let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		match text {
			Some(text) => {
				inner.extension_statuses.insert(key.to_string(), text.to_string());
			}
			None => {
				inner.extension_statuses.shift_remove(key);
			}
		}
	}

	pub fn clear_extension_statuses(&self) {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.extension_statuses
			.clear();
	}

	pub fn get_available_provider_count(&self) -> usize {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.available_provider_count
	}

	pub fn set_available_provider_count(&self, count: usize) {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.available_provider_count = count;
	}

	pub fn set_cwd(&self, cwd: &str) {
		let callbacks = {
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if inner.cwd == cwd {
				return;
			}
			inner.cwd = cwd.to_string();
			inner.pending_change_since = None;
			inner.cached_branch = CachedBranch::Unset;
			inner.git_paths = find_git_paths(cwd);
			inner.branch_change_callbacks.values().cloned().collect::<Vec<_>>()
		};
		for callback in callbacks {
			callback();
		}
	}

	pub fn dispose(&self) {
		let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		inner.disposed = true;
		inner.branch_change_callbacks.clear();
	}
}

impl Drop for FooterDataProvider {
	fn drop(&mut self) {
		self.dispose();
	}
}

fn poll_branch_updates(inner: Weak<Mutex<Inner>>) {
	loop {
		std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
		let Some(inner_arc) = inner.upgrade() else {
			return;
		};
		let mut inner = inner_arc.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if inner.disposed {
			return;
		}
		let current = resolve_git_branch_sync(inner.git_paths.as_ref());
		let cached = match &inner.cached_branch {
			CachedBranch::Value(cached) => cached.clone(),
			CachedBranch::Unset => continue,
		};
		if cached != current {
			let due = *inner
				.pending_change_since
				.get_or_insert_with(|| Instant::now() + Duration::from_millis(WATCH_DEBOUNCE_MS));
			if Instant::now() >= due {
				let changed = cached != current;
				inner.cached_branch = CachedBranch::Value(current);
				inner.pending_change_since = None;
				let callbacks: Vec<BranchCallback> = inner.branch_change_callbacks.values().cloned().collect();
				drop(inner);
				if changed {
					for callback in callbacks {
						callback();
					}
				}
			}
		} else {
			inner.pending_change_since = None;
		}
	}
}

/// Read-only view matching the reference's `ReadonlyFooterDataProvider` shape.
pub trait ReadonlyFooterDataProvider {
	fn get_git_branch_value(&self) -> Option<String>;
	fn get_extension_statuses_map(&self) -> IndexMap<String, String>;
	fn get_available_provider_count_value(&self) -> usize;
}

impl ReadonlyFooterDataProvider for FooterDataProvider {
	fn get_git_branch_value(&self) -> Option<String> {
		self.get_git_branch()
	}
	fn get_extension_statuses_map(&self) -> IndexMap<String, String> {
		self.get_extension_statuses()
	}
	fn get_available_provider_count_value(&self) -> usize {
		self.get_available_provider_count()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::atomic::{AtomicUsize, Ordering};
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-footer-data-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[test]
	fn finds_regular_worktree_and_nested_git_paths() {
		let dir = temp_dir("paths");
		let repo = dir.join("repo");
		fs::create_dir_all(repo.join(".git")).unwrap();
		fs::write(repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
		let nested = repo.join("src").join("nested");
		fs::create_dir_all(&nested).unwrap();
		let paths = find_git_paths(&nested.to_string_lossy()).unwrap();
		assert_eq!(paths.repo_dir, repo.to_string_lossy());
		assert_eq!(paths.common_git_dir, repo.join(".git").to_string_lossy());
		assert_eq!(paths.head_path, repo.join(".git").join("HEAD").to_string_lossy());

		let worktree = dir.join("worktree");
		let git_dir = repo.join(".git").join("worktrees").join("src");
		fs::create_dir_all(&git_dir).unwrap();
		fs::create_dir_all(&worktree).unwrap();
		fs::write(
			worktree.join(".git"),
			format!("gitdir: {}\n", git_dir.to_string_lossy()),
		)
		.unwrap();
		fs::write(git_dir.join("HEAD"), "ref: refs/heads/.invalid\n").unwrap();
		fs::write(git_dir.join("commondir"), "../..\n").unwrap();
		let paths = find_git_paths(&worktree.to_string_lossy()).unwrap();
		assert_eq!(paths.repo_dir, worktree.to_string_lossy());
		assert_eq!(paths.common_git_dir, repo.join(".git").to_string_lossy());
		assert_eq!(paths.head_path, git_dir.join("HEAD").to_string_lossy());
		assert!(find_git_paths(&dir.to_string_lossy()).is_none());
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn reads_branch_status_and_manages_extension_statuses() {
		let dir = temp_dir("status");
		let repo = dir.join("repo");
		fs::create_dir_all(repo.join(".git")).unwrap();
		fs::write(repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
		let provider = FooterDataProvider::new(&repo.to_string_lossy());
		assert_eq!(provider.get_git_branch().as_deref(), Some("main"));
		provider.set_extension_status("alpha", Some("working"));
		provider.set_extension_status("beta", Some("idle"));
		assert_eq!(
			provider.get_extension_statuses().get("alpha").map(String::as_str),
			Some("working")
		);
		provider.set_extension_status("alpha", None);
		assert_eq!(provider.get_extension_statuses().len(), 1);
		provider.clear_extension_statuses();
		assert!(provider.get_extension_statuses().is_empty());
		provider.set_available_provider_count(3);
		assert_eq!(provider.get_available_provider_count(), 3);
		fs::write(
			repo.join(".git").join("HEAD"),
			"0123456789012345678901234567890123456789\n",
		)
		.unwrap();
		provider.dispose();
		let provider = FooterDataProvider::new(&repo.to_string_lossy());
		assert_eq!(provider.get_git_branch().as_deref(), Some("detached"));
		provider.dispose();
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn notifies_on_set_cwd_and_unsubscribes() {
		let dir = temp_dir("callbacks");
		let repo_a = dir.join("a");
		let repo_b = dir.join("b");
		fs::create_dir_all(repo_a.join(".git")).unwrap();
		fs::create_dir_all(repo_b.join(".git")).unwrap();
		fs::write(repo_a.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
		fs::write(repo_b.join(".git").join("HEAD"), "ref: refs/heads/dev\n").unwrap();
		let provider = FooterDataProvider::new(&repo_a.to_string_lossy());
		let count = Arc::new(AtomicUsize::new(0));
		let count_for_callback = count.clone();
		let subscription = provider.on_branch_change(move || {
			count_for_callback.fetch_add(1, Ordering::Relaxed);
		});
		provider.set_cwd(&repo_a.to_string_lossy());
		assert_eq!(count.load(Ordering::Relaxed), 0);
		provider.set_cwd(&repo_b.to_string_lossy());
		assert_eq!(count.load(Ordering::Relaxed), 1);
		assert_eq!(provider.get_git_branch().as_deref(), Some("dev"));
		drop(subscription);
		provider.set_cwd(&repo_a.to_string_lossy());
		assert_eq!(count.load(Ordering::Relaxed), 1);
		provider.dispose();
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn detects_windows_mounted_repo_paths() {
		assert!(is_windows_mounted_repo_path("/mnt/c/project"));
		assert!(is_windows_mounted_repo_path("/mnt/d"));
		assert!(!is_windows_mounted_repo_path("/mnt/cc/project"));
		assert!(!is_windows_mounted_repo_path("/home/user/project"));
	}
}
