//! gitignore/.ignore/.fdignore stack shared by skill and resource directory discovery.

use std::path::Path;

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

#[derive(Default, Clone)]
pub struct ResourceIgnoreStack {
	matchers: Vec<Gitignore>,
}

impl ResourceIgnoreStack {
	pub fn for_dir(&self, dir: &Path) -> Self {
		let mut matchers = self.matchers.clone();
		if let Some(matcher) = build_dir_ignores(dir) {
			matchers.push(matcher);
		}
		Self { matchers }
	}

	pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
		let mut ignored = false;
		for matcher in &self.matchers {
			match matcher.matched(path, is_dir) {
				Match::Ignore(_) => ignored = true,
				Match::Whitelist(_) => ignored = false,
				Match::None => {}
			}
		}
		ignored
	}
}

fn build_dir_ignores(dir: &Path) -> Option<Gitignore> {
	let mut builder = GitignoreBuilder::new(dir);
	let mut added = false;
	for filename in [".gitignore", ".ignore", ".fdignore"] {
		let ignore_path = dir.join(filename);
		let Ok(content) = std::fs::read_to_string(&ignore_path) else {
			continue;
		};
		for line in content.lines() {
			if builder.add_line(Some(ignore_path.clone()), line).is_ok() {
				added = true;
			}
		}
	}
	if !added {
		return None;
	}
	builder.build().ok()
}
