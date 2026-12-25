//! Port of `packages/coding-agent/src/utils/output-files.ts`.
//!
//! Output files go to the OS temp directory and are created with mode `0600`.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

/// Where streamed output ended up: a complete file, or why it could not be saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputFileResult {
	Saved { path: String },
	Failed { error: String },
}

impl OutputFileResult {
	pub fn path(&self) -> Option<&str> {
		match self {
			OutputFileResult::Saved { path } => Some(path),
			OutputFileResult::Failed { .. } => None,
		}
	}
}

fn random_hex() -> String {
	format!("{:016x}", rand::random::<u64>())
}

/// A new, unused path: `<dir>/<prefix>-<random hex><extension>`.
pub fn create_output_file_path(prefix: &str, extension: &str) -> PathBuf {
	std::env::temp_dir().join(format!("{prefix}-{}{extension}", random_hex()))
}

fn open_new(path: &PathBuf) -> std::io::Result<File> {
	let mut options = OpenOptions::new();
	options.write(true).create_new(true);
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		options.mode(0o600);
	}
	options.open(path)
}

/// Write `data` to a new output file and return its path.
pub async fn write_output_file(prefix: &str, extension: &str, data: &[u8]) -> std::io::Result<String> {
	let path = create_output_file_path(prefix, extension);
	let mut file = open_new(&path)?;
	file.write_all(data)?;
	Ok(path.to_string_lossy().into_owned())
}

/// An output file written while output streams in. Write failures are recorded
/// rather than thrown; `close` reports the outcome.
pub struct OutputFileStream {
	path: PathBuf,
	file: Option<File>,
	result: OutputFileResult,
	removed: bool,
}

impl OutputFileStream {
	pub fn create(prefix: &str, extension: &str) -> Self {
		let path = create_output_file_path(prefix, extension);
		match open_new(&path) {
			Ok(file) => Self {
				path: path.clone(),
				file: Some(file),
				result: OutputFileResult::Saved {
					path: path.to_string_lossy().into_owned(),
				},
				removed: false,
			},
			Err(error) => Self {
				path,
				file: None,
				result: OutputFileResult::Failed {
					error: error.to_string(),
				},
				removed: true,
			},
		}
	}

	pub fn result(&self) -> &OutputFileResult {
		&self.result
	}

	pub fn write(&mut self, data: &[u8]) {
		if !matches!(self.result, OutputFileResult::Saved { .. }) {
			return;
		}
		if let Some(file) = self.file.as_mut()
			&& let Err(error) = file.write_all(data)
		{
			self.result = OutputFileResult::Failed {
				error: error.to_string(),
			};
			self.file = None;
			if !self.removed {
				let _ = std::fs::remove_file(&self.path);
				self.removed = true;
			}
		}
	}

	/// Flush and close the file. Never fails; the outcome is in the result.
	pub fn close(&mut self) -> OutputFileResult {
		if let Some(mut file) = self.file.take() {
			if let Err(error) = file.flush() {
				self.result = OutputFileResult::Failed {
					error: error.to_string(),
				};
			}
			if matches!(self.result, OutputFileResult::Failed { .. }) && !self.removed {
				let _ = std::fs::remove_file(&self.path);
				self.removed = true;
			}
		}
		self.result.clone()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn writes_a_file() {
		let runtime = tokio::runtime::Runtime::new().unwrap();
		let path = runtime
			.block_on(write_output_file("rusty-test", ".log", b"hello"))
			.unwrap();
		assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
		let _ = std::fs::remove_file(&path);
	}

	#[test]
	fn stream_reports_saved() {
		let mut stream = OutputFileStream::create("rusty-stream", ".log");
		stream.write(b"abc");
		let result = stream.close();
		let OutputFileResult::Saved { path } = result else {
			panic!("expected saved");
		};
		assert_eq!(std::fs::read_to_string(&path).unwrap(), "abc");
		let _ = std::fs::remove_file(&path);
	}
}
