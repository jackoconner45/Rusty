//! Port of `packages/tui`: custom terminal rendering, differential renderer, components, and editor.

#![deny(unsafe_code)]

pub mod alt_screen_search;
pub mod autocomplete;
pub mod colors;
pub mod components;
pub mod editor_component;
pub mod fuzzy;
pub mod index;
pub mod keybindings;
pub mod keys;
pub mod kill_ring;
pub mod latex;
pub mod layout;
pub mod layout_node;
pub mod marked;
pub mod native_modifiers;
pub mod native_module_path;
pub mod native_platform;
pub mod oklab;
pub mod program_resume;
pub mod program_status;
pub mod stdin_buffer;
pub mod terminal;
pub mod terminal_colors;
pub mod terminal_image;
pub mod tui;
pub mod tui_alt_screen;
pub mod tui_main_screen;
pub mod undo_stack;
pub mod utils;
pub mod wheel_scroll;
pub mod word_navigation;
