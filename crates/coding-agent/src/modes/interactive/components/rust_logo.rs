//! Rusty's two-line, four-cell startup logo for the header and first-run screen.
use rusty_tui::colors::{foreground_ansi, parse_color};
use rusty_tui::terminal::is_apple_terminal_session;

use crate::modes::interactive::theme::theme::theme;

pub const LOGO_WIDTH: usize = 4;
pub const LOGO_HEIGHT: usize = 2;
const RESET: &str = "\x1b[0m";

const RUST: &str = "#ef702e";
const OXIDE: &str = "#44c6af";

fn color(hex: &str) -> String {
	foreground_ansi(parse_color(hex).expect("logo color"), theme().get_color_mode())
}

/// Two half-block rows spelling Rusty's four-cell mark.
pub fn rust_logo_lines() -> [String; LOGO_HEIGHT] {
	let rust = color(RUST);
	let copper = color("#ff9a47");
	let shadow = color("#c34a20");
	let oxide = color(OXIDE);
	[
		format!("{rust}▟{copper}██{oxide}▙{RESET}"),
		format!("{shadow}▙{rust}▄{copper}▄{oxide}▟{RESET}"),
	]
}

pub fn supports_rust_logo() -> bool {
	!is_apple_terminal_session()
}

pub fn rust_wordmark() -> String {
	let rust = color(RUST);
	let oxide = color(OXIDE);
	format!("{rust}Rust{oxide}y{RESET}")
}

#[test]
fn rust_logo_matches_click_area() {
	crate::modes::interactive::theme::theme::init_theme(Some("dark"), false);
	for line in rust_logo_lines() {
		assert_eq!(rusty_tui::utils::visible_width(&line), LOGO_WIDTH);
		assert!(line.ends_with(RESET));
	}
}
