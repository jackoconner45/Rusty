//! Ported reference cases from `packages/tui/test/terminal-image.test.ts`.

use std::sync::Mutex;

use rusty_tui::components::image::{Image, ImageOptions, ImageTheme, set_image_transcoder};
use rusty_tui::terminal_image::{
	CellDimensions, ImageDimensions, ImageProtocol, KittyImageMetadata, KittyOptions, TerminalCapabilities,
	allocate_image_id, crop_kitty_image_line, delete_all_kitty_images, delete_all_kitty_placements, delete_kitty_image,
	detect_capabilities, encode_iterm2, encode_kitty, get_capabilities, get_kitty_image_metadata,
	get_kitty_image_placement, get_kitty_image_placement_rows, hyperlink, image_fallback, is_image_line,
	register_kitty_image_metadata, render_image, reset_capabilities_cache, set_capabilities, set_capability_overrides,
	set_cell_dimensions,
};
use rusty_tui::tui::Component;
use rusty_tui::utils::visible_width;

static ENV_LOCK: Mutex<()> = Mutex::new(());

const ENV_KEYS: &[&str] = &[
	"TERM",
	"TERM_PROGRAM",
	"ORCA_IMAGE_PROTOCOL",
	"TERMINAL_EMULATOR",
	"COLORTERM",
	"TMUX",
	"KITTY_WINDOW_ID",
	"GHOSTTY_RESOURCES_DIR",
	"WEZTERM_PANE",
	"ITERM_SESSION_ID",
	"WT_SESSION",
	"ALACRITTY_WINDOW_ID",
	"CMUX_WORKSPACE_ID",
	"WARP_SESSION_ID",
	"WARP_TERMINAL_SESSION_UUID",
	"RUSTY_HYPERLINKS",
	"RUSTY_IMAGE_PROTOCOL",
	"RUSTY_TRUE_COLOR",
];

fn with_env<T>(overrides: &[(&str, Option<&str>)], run: impl FnOnce() -> T) -> T {
	let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
	let saved: Vec<(String, Option<String>)> = ENV_KEYS
		.iter()
		.map(|key| (key.to_string(), std::env::var(key).ok()))
		.collect();
	for key in ENV_KEYS {
		unsafe { std::env::remove_var(key) };
	}
	for (key, value) in overrides {
		if let Some(value) = value {
			unsafe { std::env::set_var(key, value) };
		}
	}
	let result = run();
	for (key, value) in saved {
		match value {
			Some(value) => unsafe { std::env::set_var(&key, value) },
			None => unsafe { std::env::remove_var(&key) },
		}
	}
	result
}

fn images_name(protocol: ImageProtocol) -> Option<&'static str> {
	match protocol {
		ImageProtocol::Kitty => Some("kitty"),
		ImageProtocol::Iterm2 => Some("iterm2"),
		ImageProtocol::None => None,
	}
}

#[test]
fn image_line_detection_cases() {
	let iterm = "\x1b]1337;File=inline=1:AAAA\x07";
	let kitty = "\x1b_Ga=T,f=100;AAAA\x1b\\";
	for line in [
		iterm.to_string(),
		format!("text {}", iterm),
		format!("prefix {} suffix", iterm),
		format!("prefix {}", iterm),
		"\x1b]1337;File=;".to_string(),
		kitty.to_string(),
		format!("text {}", kitty),
		format!("padding    {}", kitty),
		format!("{} {}", kitty, iterm),
		format!("\x1b[31m{}\x1b[0m", kitty),
		format!("{} \x1b[0m", kitty),
		format!("x{}y", "a".repeat(304_000)),
	] {
		let _ = is_image_line(&line);
	}
	assert!(is_image_line(iterm));
	assert!(is_image_line(&format!("text {}", iterm)));
	assert!(is_image_line(&format!("prefix {} suffix", iterm)));
	assert!(is_image_line(&format!("prefix {}", iterm)));
	assert!(is_image_line("\x1b]1337;File=;"));
	assert!(is_image_line(kitty));
	assert!(is_image_line(&format!("text {}", kitty)));
	assert!(is_image_line(&format!("padding    {}", kitty)));
	assert!(is_image_line(&format!("{} {}", kitty, iterm)));
	assert!(is_image_line(&format!("\x1b[31m{}\x1b[0m", kitty)));
	assert!(is_image_line(&format!("{} \x1b[0m", kitty)));
	assert!(is_image_line(&format!("{} {}", "a".repeat(304_000), kitty)));
	for line in [
		"plain text",
		"\x1b[31mstyled\x1b[0m",
		"\x1b[1A\x1b[2B",
		"Some text with ]1337;File but missing ESC at start",
		"Some text with _G but missing ESC at start",
		"",
		"\n\n",
		"/path/to/File=kitty/image.png",
	] {
		assert!(!is_image_line(line), "line={:?}", line);
	}
}

#[test]
fn capability_detection_defaults_and_env_overrides() {
	with_env(&[], || {
		let caps = detect_capabilities(|| false);
		assert!(!caps.hyperlinks);
		assert_eq!(caps.images, ImageProtocol::None);
	});
	with_env(
		&[
			("RUSTY_HYPERLINKS", Some("1")),
			("RUSTY_IMAGE_PROTOCOL", Some("kitty")),
			("RUSTY_TRUE_COLOR", Some("1")),
		],
		|| {
			let caps = detect_capabilities(|| false);
			assert_eq!(shell(caps), (Some("kitty"), true, true));
		},
	);
	with_env(
		&[
			("TERM_PROGRAM", Some("iterm.app")),
			("RUSTY_HYPERLINKS", Some("0")),
			("RUSTY_IMAGE_PROTOCOL", Some("none")),
			("RUSTY_TRUE_COLOR", Some("0")),
		],
		|| {
			let caps = detect_capabilities(|| false);
			assert_eq!(shell(caps), (None, false, false));
		},
	);
	with_env(
		&[
			("TERM_PROGRAM", Some("ghostty")),
			("RUSTY_HYPERLINKS", Some("auto")),
			("RUSTY_IMAGE_PROTOCOL", Some("auto")),
			("RUSTY_TRUE_COLOR", Some("auto")),
		],
		|| {
			let caps = detect_capabilities(|| false);
			assert_eq!(shell(caps), (Some("kitty"), true, true));
		},
	);
}

fn shell(caps: TerminalCapabilities) -> (Option<&'static str>, bool, bool) {
	(images_name(caps.images), caps.true_color, caps.hyperlinks)
}

#[test]
fn capability_detection_overrides_and_tmux_probe() {
	with_env(
		&[
			("RUSTY_HYPERLINKS", Some("1")),
			("RUSTY_IMAGE_PROTOCOL", Some("kitty")),
			("RUSTY_TRUE_COLOR", Some("1")),
		],
		|| {
			set_capability_overrides(Some(TerminalCapabilities {
				images: ImageProtocol::None,
				true_color: false,
				hyperlinks: false,
			}));
			assert_eq!(shell(get_capabilities()), (None, false, false));
			set_capability_overrides(None);
			assert_eq!(shell(get_capabilities()), (Some("kitty"), true, true));
			set_capability_overrides(None);
			reset_capabilities_cache();
		},
	);
	with_env(
		&[
			("TMUX", Some("/tmp/tmux-1000/default,1234,0")),
			("RUSTY_HYPERLINKS", Some("1")),
			("RUSTY_IMAGE_PROTOCOL", Some("kitty")),
		],
		|| {
			let probed = std::cell::Cell::new(false);
			let caps = detect_capabilities(|| {
				probed.set(true);
				false
			});
			assert!(!probed.get());
			assert!(caps.hyperlinks);
			assert_eq!(images_name(caps.images), Some("kitty"));
		},
	);
	with_env(
		&[
			("TMUX", Some("/tmp/tmux-1000/default,1234,0")),
			("TERM_PROGRAM", Some("ghostty")),
		],
		|| {
			let caps = detect_capabilities(|| true);
			assert!(caps.hyperlinks);
			assert_eq!(images_name(caps.images), None);
			let caps = detect_capabilities(|| false);
			assert!(!caps.hyperlinks);
			assert_eq!(images_name(caps.images), None);
		},
	);
	with_env(
		&[("TERM", Some("tmux-256color")), ("TERM_PROGRAM", Some("iterm.app"))],
		|| {
			assert!(detect_capabilities(|| true).hyperlinks);
			assert_eq!(images_name(detect_capabilities(|| true).images), None);
			assert!(!detect_capabilities(|| false).hyperlinks);
		},
	);
}

#[test]
fn capability_detection_terminal_families() {
	with_env(&[("TERM", Some("screen-256color"))], || {
		let caps = detect_capabilities(|| false);
		assert!(!caps.hyperlinks);
		assert_eq!(caps.images, ImageProtocol::None);
	});
	with_env(
		&[
			("TERM", Some("screen.xterm-256color")),
			("COLORTERM", Some("truecolor")),
		],
		|| {
			assert!(!detect_capabilities(|| false).true_color);
		},
	);
	with_env(&[("TERM", Some("screen-direct"))], || {
		assert!(detect_capabilities(|| false).true_color);
	});
	with_env(
		&[
			("TERM_PROGRAM", Some("herdr")),
			("TERM", Some("xterm-256color")),
			("COLORTERM", Some("truecolor")),
			("KITTY_WINDOW_ID", Some("1")),
		],
		|| {
			assert_eq!(shell(detect_capabilities(|| false)), (Some("kitty"), true, true));
		},
	);
	with_env(
		&[("TERM_PROGRAM", Some("herdr")), ("RUSTY_HYPERLINKS", Some("0"))],
		|| {
			assert!(!detect_capabilities(|| false).hyperlinks);
		},
	);
	with_env(
		&[
			("TERM_PROGRAM", Some("rex")),
			("TERM", Some("xterm-256color")),
			("KITTY_WINDOW_ID", Some("1")),
		],
		|| {
			assert_eq!(shell(detect_capabilities(|| false)), (Some("kitty"), true, true));
		},
	);
	with_env(
		&[("TERM_PROGRAM", Some("rex")), ("RUSTY_HYPERLINKS", Some("0"))],
		|| {
			assert!(!detect_capabilities(|| false).hyperlinks);
		},
	);
	with_env(&[("TERM_PROGRAM", Some("Orca"))], || {
		assert_eq!(images_name(detect_capabilities(|| false).images), None);
	});
	with_env(
		&[("TERM_PROGRAM", Some("Orca")), ("ORCA_IMAGE_PROTOCOL", Some("kitty"))],
		|| {
			assert_eq!(shell(detect_capabilities(|| false)), (Some("kitty"), true, true));
		},
	);
	with_env(&[("TERM_PROGRAM", Some("ghostty"))], || {
		assert!(detect_capabilities(|| false).hyperlinks);
	});
	with_env(
		&[
			("TERM_PROGRAM", Some("ghostty")),
			("CMUX_WORKSPACE_ID", Some("workspace")),
		],
		|| {
			let caps = detect_capabilities(|| false);
			assert_eq!(images_name(caps.images), Some("kitty"));
			assert!(caps.hyperlinks);
		},
	);
	with_env(&[("KITTY_WINDOW_ID", Some("1"))], || {
		assert!(detect_capabilities(|| false).hyperlinks);
	});
	with_env(&[("WEZTERM_PANE", Some("0"))], || {
		assert!(detect_capabilities(|| false).hyperlinks);
	});
	for overrides in [
		vec![("TERM_PROGRAM", Some("WarpTerminal"))],
		vec![("WARP_SESSION_ID", Some("some-session-id"))],
		vec![(
			"WARP_TERMINAL_SESSION_UUID",
			Some("d0e1a2e5-7ca7-44cd-9037-ac7222011161"),
		)],
	] {
		with_env(&overrides, || {
			assert_eq!(shell(detect_capabilities(|| false)), (Some("kitty"), true, true));
		});
	}
	with_env(
		&[
			("TERM_PROGRAM", Some("WarpTerminal")),
			("TMUX", Some("/tmp/tmux-1000/default,1234,0")),
			("TERM", Some("tmux-256color")),
		],
		|| {
			let caps = detect_capabilities(|| true);
			assert_eq!(images_name(caps.images), None);
			assert!(caps.hyperlinks);
		},
	);
	with_env(&[("TERM_PROGRAM", Some("iterm.app"))], || {
		assert!(detect_capabilities(|| false).hyperlinks);
	});
	with_env(&[("TERM_PROGRAM", Some("vscode"))], || {
		assert!(detect_capabilities(|| false).hyperlinks);
	});
	with_env(&[("TERM", Some("alacritty")), ("COLORTERM", Some("truecolor"))], || {
		assert_eq!(shell(detect_capabilities(|| false)), (None, true, true));
	});
	with_env(
		&[
			("TERM", Some("xterm-256color")),
			("COLORTERM", Some("truecolor")),
			("ALACRITTY_WINDOW_ID", Some("1")),
		],
		|| {
			assert_eq!(shell(detect_capabilities(|| false)), (None, true, true));
		},
	);
	with_env(&[("TERM_PROGRAM", Some("zed"))], || {
		assert_eq!(shell(detect_capabilities(|| false)), (None, true, true));
	});
	with_env(
		&[("WT_SESSION", Some("session")), ("TERM", Some("xterm-256color"))],
		|| {
			let caps = detect_capabilities(|| false);
			assert!(caps.true_color);
			assert!(caps.hyperlinks);
			assert_eq!(images_name(caps.images), None);
		},
	);
	with_env(
		&[
			("TERMINAL_EMULATOR", Some("JetBrains-JediTerm")),
			("TERM", Some("xterm-256color")),
		],
		|| {
			let caps = detect_capabilities(|| false);
			assert!(caps.true_color);
			assert!(!caps.hyperlinks);
			assert_eq!(images_name(caps.images), None);
		},
	);
	with_env(
		&[
			("WT_SESSION", Some("session")),
			("TMUX", Some("/tmp/tmux-1000/default,1234,0")),
			("TERM", Some("tmux-256color")),
		],
		|| {
			assert_eq!(shell(detect_capabilities(|| false)), (None, false, false));
		},
	);
	with_env(
		&[
			("COLORTERM", Some("truecolor")),
			("TMUX", Some("/tmp/tmux-1000/default,1234,0")),
			("TERM", Some("tmux-256color")),
		],
		|| {
			assert_eq!(shell(detect_capabilities(|| false)), (None, true, false));
		},
	);
	with_env(&[("TERM", Some("xterm-direct"))], || {
		assert!(detect_capabilities(|| false).true_color);
	});
}

#[test]
fn iterm2_encoding_and_kitty_commands() {
	let sequence = encode_iterm2(
		"AAAA",
		&rusty_tui::terminal_image::Iterm2Options {
			width: Some("2".to_string()),
			height: Some("auto".to_string()),
			..Default::default()
		},
	);
	assert_eq!(sequence, "\x1b]1337;File=inline=1;size=3;width=2;height=auto:AAAA\x07");
	let sequence = encode_kitty(
		"AAAA",
		&KittyOptions {
			columns: Some(2),
			rows: Some(2),
			move_cursor: Some(false),
			..Default::default()
		},
	);
	assert!(sequence.starts_with("\x1b_Ga=T,f=100,q=2,C=1,c=2,r=2;"));
	let sequence = encode_kitty(
		"AAAA",
		&KittyOptions {
			columns: Some(2),
			rows: Some(3),
			move_cursor: Some(false),
			..Default::default()
		},
	);
	assert_eq!(get_kitty_image_placement_rows(&sequence), Some(3));
	assert_eq!(delete_kitty_image(42), "\x1b_Ga=d,d=I,i=42,q=2\x1b\\");
	assert_eq!(delete_all_kitty_images(), "\x1b_Ga=d,d=A,q=2\x1b\\");
	assert_eq!(delete_all_kitty_placements(), "\x1b_Ga=d,d=a,q=2\x1b\\");
	let id = allocate_image_id();
	assert!((1..=0x7fff_ffff).contains(&id));
}

#[test]
fn render_image_cursor_kwargs_metadata_and_crop() {
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Kitty,
		true_color: true,
		hyperlinks: true,
	});
	set_cell_dimensions(CellDimensions {
		width_px: 10,
		height_px: 10,
	});
	let result = render_image(
		"AAAA",
		ImageDimensions {
			width_px: 20,
			height_px: 20,
		},
		&rusty_tui::terminal_image::ImageRenderOptions {
			max_width_cells: Some(2),
			..Default::default()
		},
	)
	.unwrap();
	assert!(!result.sequence.contains(",C=1,"));
	assert_eq!(result.rows, 2);
	let result = render_image(
		"AAAA",
		ImageDimensions {
			width_px: 20,
			height_px: 20,
		},
		&rusty_tui::terminal_image::ImageRenderOptions {
			max_width_cells: Some(2),
			move_cursor: Some(false),
			..Default::default()
		},
	)
	.unwrap();
	assert!(result.sequence.contains(",C=1,"));
	let result = render_image(
		"AAAA",
		ImageDimensions {
			width_px: 100,
			height_px: 100,
		},
		&rusty_tui::terminal_image::ImageRenderOptions {
			max_width_cells: Some(3),
			image_id: Some(42),
			move_cursor: Some(false),
			..Default::default()
		},
	)
	.unwrap();
	assert_eq!(
		get_kitty_image_metadata(&result.sequence),
		Some(KittyImageMetadata {
			image_id: 42,
			columns: 3,
			rows: 3,
			width_px: 100,
			height_px: 100,
		})
	);
	assert!(crop_kitty_image_line(&result.sequence, 2, 1).contains("y=66,h=34,r=1"));

	let result = render_image(
		"AAAA",
		ImageDimensions {
			width_px: 10,
			height_px: 100,
		},
		&rusty_tui::terminal_image::ImageRenderOptions {
			max_width_cells: Some(10),
			max_height_cells: Some(5),
			..Default::default()
		},
	)
	.unwrap();
	assert_eq!(result.rows, 5);
	assert!(result.sequence.contains(",c=1,r=5"));
	reset_capabilities_cache();
	set_cell_dimensions(CellDimensions {
		width_px: 9,
		height_px: 18,
	});
}

#[test]
fn kitty_placement_only_commands_and_crop_metadata() {
	register_kitty_image_metadata(KittyImageMetadata {
		image_id: 42,
		columns: 3,
		rows: 3,
		width_px: 100,
		height_px: 100,
	});
	let transmission = encode_kitty(
		&"A".repeat(8192),
		&KittyOptions {
			columns: Some(3),
			rows: Some(3),
			image_id: Some(42),
			move_cursor: Some(false),
		},
	);
	let cropped = crop_kitty_image_line(&transmission, 2, 1);
	let line = format!("left {} right", cropped);
	let placement = get_kitty_image_placement(&line).unwrap();
	assert_eq!(get_kitty_image_placement_rows(&line), Some(1));
	assert_eq!(
		placement.transmission_bytes,
		line.len() - "left ".len() - " right".len()
	);
	assert_eq!(placement.estimated_decoded_bytes, 100 * 100 * 4);
	assert_eq!(placement.rows, 1);
	assert_eq!(placement.sequence, "\x1b_Ga=p,q=2,C=1,c=3,i=42,y=66,h=34,r=1\x1b\\");
	assert_eq!(placement.replacement_line, format!("left {} right", placement.sequence));
	assert!(!placement.replacement_line.contains("AAAA"));
}

#[test]
fn image_cell_sizing_kitty_and_iterm2() {
	set_cell_dimensions(CellDimensions {
		width_px: 10,
		height_px: 10,
	});
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Kitty,
		true_color: true,
		hyperlinks: true,
	});
	let result = render_image(
		"AAAA",
		ImageDimensions {
			width_px: 10,
			height_px: 100,
		},
		&rusty_tui::terminal_image::ImageRenderOptions {
			max_width_cells: Some(10),
			max_height_cells: Some(5),
			..Default::default()
		},
	)
	.unwrap();
	assert_eq!(result.rows, 5);

	set_cell_dimensions(CellDimensions {
		width_px: 9,
		height_px: 18,
	});
	let mut image = Image::new(
		"AAAA",
		"image/png",
		ImageTheme {
			fallback_color: Box::new(|value| value.to_string()),
		},
		ImageOptions {
			max_width_cells: Some(60),
			image_id: Some(8938),
			..Default::default()
		},
		Some(ImageDimensions {
			width_px: 615,
			height_px: 86,
		}),
	);
	let lines = image.render(62);
	assert_eq!(lines.len(), 4);
	assert_eq!(&lines[1..], ["", "", ""]);
	assert!(lines[0].contains(",c=60,r=4,i=8938;"));
	assert_eq!(get_kitty_image_metadata(&lines[0]).unwrap().rows, 4);
	let cropped = crop_kitty_image_line(&lines[0], 1, 2);
	assert_eq!(
		get_kitty_image_placement(&cropped).unwrap().sequence,
		"\x1b_Ga=p,q=2,C=1,c=60,i=8938,y=21,h=44,r=2\x1b\\"
	);
	let narrower = image.render(32);
	assert_eq!(narrower.len(), 2);
	assert!(narrower[0].contains(",c=30,r=2,i=8938;"));

	set_cell_dimensions(CellDimensions {
		width_px: 15,
		height_px: 28,
	});
	let result = render_image(
		"AAAA",
		ImageDimensions {
			width_px: 615,
			height_px: 86,
		},
		&rusty_tui::terminal_image::ImageRenderOptions {
			max_width_cells: Some(60),
			..Default::default()
		},
	)
	.unwrap();
	assert_eq!(result.rows, 5);

	set_cell_dimensions(CellDimensions {
		width_px: 14,
		height_px: 28,
	});
	let mut image = Image::new(
		"AAAA",
		"image/png",
		ImageTheme {
			fallback_color: Box::new(|value| value.to_string()),
		},
		ImageOptions {
			max_width_cells: Some(30),
			image_id: Some(8938),
			..Default::default()
		},
		Some(ImageDimensions {
			width_px: 400,
			height_px: 900,
		}),
	);
	let lines = image.render(32);
	assert_eq!(lines.len(), 15);
	assert!(lines[0].contains(",c=13,r=15,i=8938;"));
	assert_eq!(
		get_kitty_image_placement(&crop_kitty_image_line(&lines[0], 1, 2))
			.unwrap()
			.sequence,
		"\x1b_Ga=p,q=2,C=1,c=13,i=8938,y=60,h=120,r=2\x1b\\"
	);
	let narrower = image.render(22);
	assert_eq!(narrower.len(), 10);
	assert!(narrower[0].contains(",c=9,r=10,i=8938;"));

	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Iterm2,
		true_color: true,
		hyperlinks: true,
	});
	set_cell_dimensions(CellDimensions {
		width_px: 14,
		height_px: 28,
	});
	let result = render_image(
		"AAAA",
		ImageDimensions {
			width_px: 400,
			height_px: 900,
		},
		&rusty_tui::terminal_image::ImageRenderOptions {
			max_width_cells: Some(30),
			max_height_cells: Some(15),
			..Default::default()
		},
	)
	.unwrap();
	assert_eq!(result.columns, 14);
	assert_eq!(result.rows, 15);
	assert_eq!(
		result.sequence,
		"\x1b]1337;File=inline=1;size=3;width=14;height=auto:AAAA\x07"
	);

	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Iterm2,
		true_color: true,
		hyperlinks: true,
	});
	set_cell_dimensions(CellDimensions {
		width_px: 9,
		height_px: 18,
	});
	let mut image = Image::new(
		"AAAA",
		"image/png",
		ImageTheme {
			fallback_color: Box::new(|value| value.to_string()),
		},
		ImageOptions {
			max_width_cells: Some(60),
			..Default::default()
		},
		Some(ImageDimensions {
			width_px: 615,
			height_px: 86,
		}),
	);
	assert_eq!(
		image.render(62),
		vec![
			"".to_string(),
			"".to_string(),
			"".to_string(),
			"".to_string(),
			"\x1b[4A\x1b]1337;File=inline=1;size=3;width=60;height=auto:AAAA\x07".to_string(),
		]
	);
	reset_capabilities_cache();
	set_cell_dimensions(CellDimensions {
		width_px: 9,
		height_px: 18,
	});
}

fn fallback_image(width: usize, filename: Option<&str>, dimensions: ImageDimensions) -> Vec<String> {
	let mut image = Image::new(
		"AAAA",
		"image/png",
		ImageTheme {
			fallback_color: Box::new(|value| format!("\x1b[33m{}\x1b[0m", value)),
		},
		ImageOptions {
			filename: filename.map(|s| s.to_string()),
			..Default::default()
		},
		Some(dimensions),
	);
	image.render(width)
}

#[test]
fn image_fallback_and_hyperlink_cases() {
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::None,
		true_color: false,
		hyperlinks: false,
	});
	let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".to_string());
	let abs = format!("{}/.pi/agent/shot.png", home.trim_end_matches('/'));
	assert_eq!(
		image_fallback(
			"image/png",
			Some(ImageDimensions {
				width_px: 1280,
				height_px: 720
			}),
			Some(&abs)
		),
		"[Image: ~/.pi/agent/shot.png [image/png] 1280x720]"
	);
	assert_eq!(
		image_fallback(
			"image/png",
			Some(ImageDimensions {
				width_px: 8,
				height_px: 6
			}),
			None
		),
		"[Image: [image/png] 8x6]"
	);
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::None,
		true_color: false,
		hyperlinks: true,
	});
	let linked = image_fallback(
		"image/png",
		Some(ImageDimensions {
			width_px: 10,
			height_px: 10,
		}),
		Some(&abs),
	);
	assert!(linked.contains("\x1b]8;;file://"));
	assert!(linked.contains("file:///"));
	assert!(linked.contains("~/.pi/agent/shot.png"));
	assert!(linked.contains("[image/png] 10x10]"));
	let plain = image_fallback(
		"image/png",
		Some(ImageDimensions {
			width_px: 1,
			height_px: 1,
		}),
		Some("clankolas.png"),
	);
	assert_eq!(plain, "[Image: clankolas.png [image/png] 1x1]");
	assert!(!plain.contains("\x1b]8;"));

	assert_eq!(
		hyperlink("click me", "https://example.com"),
		"\x1b]8;;https://example.com\x1b\\click me\x1b]8;;\x1b\\"
	);
	let styled = "\x1b[4m\x1b[34mclick me\x1b[0m";
	let linked = hyperlink(styled, "https://example.com");
	assert!(linked.starts_with("\x1b]8;;https://example.com\x1b\\"));
	assert!(linked.contains(styled));
	assert!(linked.ends_with("\x1b]8;;\x1b\\"));
	assert_eq!(
		hyperlink("", "https://example.com"),
		"\x1b]8;;https://example.com\x1b\\\x1b]8;;\x1b\\"
	);
	assert!(hyperlink("README.md", "file:///home/user/README.md").contains("file:///home/user/README.md"));

	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::None,
		true_color: false,
		hyperlinks: false,
	});
	let long_path = format!(
		"{}/images/{}.png",
		home.trim_end_matches('/'),
		"generated-image-with-a-very-long-absolute-path".repeat(4)
	);
	let lines = fallback_image(
		40,
		Some(&long_path),
		ImageDimensions {
			width_px: 1280,
			height_px: 720,
		},
	);
	assert_eq!(lines.len(), 1);
	assert!(visible_width(&lines[0]) <= 40);
	assert!(lines[0].contains("..."));
	assert!(lines[0].contains('~'));
	reset_capabilities_cache();
}

fn kitty_image_render(data: &str, mime: &str) -> Vec<String> {
	let mut image = Image::new(
		data,
		mime,
		ImageTheme {
			fallback_color: Box::new(|value| value.to_string()),
		},
		ImageOptions::default(),
		Some(ImageDimensions {
			width_px: 20,
			height_px: 20,
		}),
	);
	image.render(20)
}

fn encoder_static(data: &str, _mime: &str) -> Option<String> {
	let png = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAK";
	if data == "jpeg" { Some(png.to_string()) } else { None }
}

#[test]
fn image_transcoding_cases() {
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Kitty,
		true_color: true,
		hyperlinks: true,
	});
	set_cell_dimensions(CellDimensions {
		width_px: 10,
		height_px: 10,
	});
	set_image_transcoder(Some(encoder_static));
	let lines = kitty_image_render("jpeg", "image/jpeg");
	let png = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAK";
	assert!(lines[0].contains("f=100") && lines[0].contains(&format!(";{}\x1b\\", png)));
	assert_eq!(lines.len(), 5);

	set_image_transcoder(None);
	let mut image = Image::new(
		"jpeg",
		"image/jpeg",
		ImageTheme {
			fallback_color: Box::new(|value| value.to_string()),
		},
		ImageOptions::default(),
		None,
	);
	let first = image.render(80);
	assert!(first[0].starts_with("[Image: [image/jpeg]"));
	set_image_transcoder(Some(|_, _| None));
	image.invalidate();
	assert!(image.render(80)[0].starts_with("[Image: [image/jpeg]"));
	set_image_transcoder(Some(encoder_static));
	image.invalidate();
	assert!(image.render(80)[0].contains("\x1b_G"));

	set_image_transcoder(Some(encoder_static));
	let png_input = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAK";
	let lines = kitty_image_render(png_input, "image/png");
	assert!(lines[0].contains(&format!(";{}\x1b\\", png_input)));
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::Iterm2,
		true_color: true,
		hyperlinks: true,
	});
	let lines = kitty_image_render("jpeg", "image/jpeg");
	assert!(lines.last().unwrap().ends_with(":jpeg\x07"));
	set_image_transcoder(None);
	reset_capabilities_cache();
	set_cell_dimensions(CellDimensions {
		width_px: 9,
		height_px: 18,
	});
}
