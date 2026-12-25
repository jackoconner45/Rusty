//! Port of `packages/tui/src/index.ts`: the public barrel.
//!
//! Re-exports the stable public surface. Modules still being ported are added as they land.

pub use crate::autocomplete::{
	AppliedCompletion, AutocompleteItem, AutocompleteProvider, AutocompleteSuggestions, CombinedAutocompleteProvider,
	CommandEntry, SlashCommand,
};
pub use crate::colors::{
	Color, ColorMixSpace, TerminalColorMode, TextStyle, background_ansi, color_to_hex, color_to_oklch, color_to_rgb,
	foreground_ansi, mix_colors, parse_color, style_text, style_text_with_ansi,
};
pub use crate::components::r#box::Box;
pub use crate::components::editor::{Editor, EditorTheme, TopBorderContext, TopBorderRenderer};
pub use crate::components::h_stack::HStack;
pub use crate::components::input::Input;
pub use crate::components::spacer::Spacer;
pub use crate::components::text::Text;
pub use crate::components::truncated_text::TruncatedText;
pub use crate::components::v_stack::VStack;
pub use crate::editor_component::EditorComponent;
pub use crate::fuzzy::{FuzzyMatch, fuzzy_filter, fuzzy_match};
pub use crate::keybindings::{KeybindingsManager, get_keybindings, set_keybindings, tui_keybindings};
pub use crate::keys::{decode_printable_key, is_key_release, is_key_repeat, matches_key, parse_key};
pub use crate::kill_ring::KillRing;
pub use crate::native_platform::{ModifierKey, NativeClipboard, NativePlatformHelper, get_native_clipboard};
pub use crate::program_resume::{
	ProgramResumeCommand, ProgramResumeSender, format_program_resume, format_program_resume_clear,
	take_program_resume_token,
};
pub use crate::program_status::{ProgramStatus, format_program_status};
pub use crate::stdin_buffer::{StdinBuffer, StdinBufferEvent, StdinBufferOptions};
pub use crate::terminal::{ProcessTerminal, Terminal, is_apple_terminal_session};
pub use crate::terminal_image::{
	ImageDimensions, ImageProtocol, TerminalCapabilities, get_capabilities, get_image_dimensions, hyperlink,
	image_fallback, is_image_line, render_image,
};
pub use crate::tui::{
	CURSOR_MARKER, Component, Container, SEGMENT_RESET, TerminalColorLateReply, TerminalColorQueryState,
	TerminalColorsFuture, Tui,
};
pub use crate::tui_alt_screen::TuiAltScreen;
pub use crate::tui_main_screen::TuiMainScreen;
pub use crate::undo_stack::{UNDO_STACK_LIMIT, UndoStack};
pub use crate::wheel_scroll::{WheelScrollAccelerator, WheelScrollLines};
