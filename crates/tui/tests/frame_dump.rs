//! Golden-frame regression tests: each `parity/fixtures/tui-*` scenario must render byte-for-byte
//! like the TypeScript reference (captured in `expected.ansi`).

use std::path::PathBuf;
use std::process::Command;

fn fixtures_dir() -> PathBuf {
	PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures")
}

#[test]
fn golden_frames_match_reference() {
	let dir = fixtures_dir();
	let mut checked = 0;
	let mut entries: Vec<_> = std::fs::read_dir(&dir)
		.expect("fixtures dir")
		.filter_map(|entry| entry.ok())
		.filter(|entry| {
			let name = entry.file_name().to_string_lossy().to_string();
			name.starts_with("tui-") || name.starts_with("term-")
		})
		.collect();
	entries.sort_by_key(|entry| entry.file_name());

	for entry in entries {
		let fixture = entry.path();
		let scenario = fixture.join("scenario.json");
		let expected_path = fixture.join("expected.ansi");
		if !scenario.exists() || !expected_path.exists() {
			continue;
		}
		let output = Command::new(env!("CARGO_BIN_EXE_frame-dump"))
			.arg(&scenario)
			.output()
			.expect("run frame-dump");
		assert!(
			output.status.success(),
			"frame-dump failed for {:?}: {:?}",
			scenario,
			output
		);
		let expected = std::fs::read(&expected_path).expect("read expected");
		assert_eq!(
			output.stdout,
			expected,
			"golden mismatch for {:?}\n--- actual ---\n{}\n--- expected ---\n{}",
			scenario,
			String::from_utf8_lossy(&output.stdout),
			String::from_utf8_lossy(&expected)
		);
		checked += 1;
	}
	assert!(checked >= 4, "expected several golden fixtures, checked {}", checked);
}
