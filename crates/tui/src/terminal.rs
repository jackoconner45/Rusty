//! Port of `packages/tui/src/terminal.ts`: the real terminal using process stdio.
//!
//! The Node version relies on `process.stdin/stdout` events. This port writes ANSI to stdout and, on
//! Unix, uses `libc` termios for raw mode and a reader thread that feeds a [`StdinBuffer`]. A 2ms
//! timer thread flushes pending incomplete escape sequences once the buffer timeout elapses.

#![allow(unsafe_code)]

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::keys::set_kitty_protocol_active;
use crate::native_modifiers::is_native_modifier_pressed;
use crate::native_platform::ModifierKey;
use crate::program_status::{PROGRAM_STATUS_QUERY, ProgramState, format_program_status, is_program_status_reply};
use crate::stdin_buffer::{StdinBuffer, StdinBufferEvent, StdinBufferOptions};
use crate::utils::replace_control_characters;

const TERMINAL_PROGRESS_ACTIVE_SEQUENCE: &str = "\x1b]9;4;3\x07";
const TERMINAL_PROGRESS_CLEAR_SEQUENCE: &str = "\x1b]9;4;0\x07";
const NATIVE_SHIFT_ENTER_SEQUENCE: &str = "\x1b[13;2u";
const DESIRED_KITTY_KEYBOARD_PROTOCOL_FLAGS: u32 = 7;
const KEYBOARD_PROTOCOL_RESPONSE_FRAGMENT_TIMEOUT_MS: u64 = 150;
const DEVICE_ATTRIBUTES_QUERY: &str = "\x1b[c";

static SUSPEND_SIGNAL_ENABLED: AtomicBool = AtomicBool::new(false);
static SUSPEND_SIGNAL_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Enable/disable catching SIGTSTP while a TUI owns the terminal.
pub fn set_suspend_signal_enabled(enabled: bool) {
	SUSPEND_SIGNAL_ENABLED.store(enabled, Ordering::SeqCst);
}

/// Take a pending external SIGTSTP request recorded by the signal handler.
pub fn take_suspend_signal_requested() -> bool {
	SUSPEND_SIGNAL_REQUESTED.swap(false, Ordering::SeqCst)
}

#[cfg(unix)]
extern "C" fn suspend_signal_handler(_signal: libc::c_int) {
	SUSPEND_SIGNAL_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_suspend_signal_handler(previous: &mut Option<libc::sighandler_t>) {
	if !SUSPEND_SIGNAL_ENABLED.load(Ordering::SeqCst) {
		return;
	}
	let handler = suspend_signal_handler as *const () as libc::sighandler_t;
	let prior = unsafe { libc::signal(libc::SIGTSTP, handler) };
	if prior != libc::SIG_ERR {
		*previous = Some(prior);
	}
}

#[cfg(unix)]
fn restore_suspend_signal_handler(previous: &mut Option<libc::sighandler_t>) {
	if let Some(prior) = previous.take() {
		unsafe {
			libc::signal(libc::SIGTSTP, prior);
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardProtocolNegotiationSequence {
	KittyFlags(u32),
	DeviceAttributes,
}

/// Parse a Kitty keyboard protocol reply or a DA1 reply.
pub fn parse_keyboard_protocol_negotiation_sequence(sequence: &str) -> Option<KeyboardProtocolNegotiationSequence> {
	if let Some(inner) = sequence.strip_prefix("\x1b[?") {
		if let Some(digits) = inner.strip_suffix('u')
			&& !digits.is_empty()
			&& digits.bytes().all(|b| b.is_ascii_digit())
		{
			return Some(KeyboardProtocolNegotiationSequence::KittyFlags(digits.parse().ok()?));
		}
		if let Some(body) = inner.strip_suffix('c')
			&& body.bytes().all(|b| b.is_ascii_digit() || b == b';')
		{
			return Some(KeyboardProtocolNegotiationSequence::DeviceAttributes);
		}
	}
	None
}

fn is_keyboard_protocol_negotiation_sequence_prefix(sequence: &str) -> bool {
	if sequence == "\x1b[" {
		return true;
	}
	match sequence.strip_prefix("\x1b[?") {
		Some(body) => body.bytes().all(|b| b.is_ascii_digit() || b == b';'),
		None => false,
	}
}

pub fn is_apple_terminal_session() -> bool {
	std::env::consts::OS == "macos"
		&& std::env::var("TERM_PROGRAM")
			.map(|v| v == "Apple_Terminal")
			.unwrap_or(false)
}

pub fn refresh_terminal_dimensions() {
	#[cfg(unix)]
	unsafe {
		libc::kill(libc::getpid(), libc::SIGWINCH);
	}
}

fn is_native_shift_enter_candidate(data: &str) -> bool {
	data == "\r" || data == "\x1b\r"
}

pub fn normalize_native_shift_enter_input(data: &str, should_detect: bool, is_shift_pressed: bool) -> String {
	if should_detect && is_native_shift_enter_candidate(data) && is_shift_pressed {
		NATIVE_SHIFT_ENTER_SEQUENCE.to_string()
	} else {
		data.to_string()
	}
}

pub fn normalize_apple_terminal_input(data: &str, is_apple_terminal: bool, is_shift_pressed: bool) -> String {
	normalize_native_shift_enter_input(data, is_apple_terminal, is_shift_pressed)
}

/// Resolve the escape timeout from an explicit environment lookup (mirrors the reference's
/// `resolveEscapeTimeoutMs(env)` so tests can pass a synthetic environment).
pub fn resolve_escape_timeout_from(lookup: impl Fn(&str) -> Option<String>) -> u64 {
	if let Some(value) = lookup("RUSTY_TUI_ESC_TIMEOUT")
		&& let Ok(parsed) = value.parse::<f64>()
		&& parsed.is_finite()
		&& parsed > 0.0
	{
		return parsed as u64;
	}
	let has = |name: &str| lookup(name).map(|v| !v.is_empty()).unwrap_or(false);
	if has("SSH_CONNECTION") || has("SSH_TTY") {
		100
	} else {
		10
	}
}

pub fn resolve_escape_timeout_ms() -> u64 {
	resolve_escape_timeout_from(|name| std::env::var(name).ok())
}

fn write_out(data: &str) {
	let mut stdout = std::io::stdout();
	let _ = stdout.write_all(data.as_bytes());
	let _ = stdout.flush();
}

#[cfg(unix)]
fn enable_raw_mode() -> Option<libc::termios> {
	unsafe {
		let mut term: libc::termios = std::mem::zeroed();
		if libc::tcgetattr(libc::STDIN_FILENO, &mut term) != 0 {
			return None;
		}
		let saved = term;
		libc::cfmakeraw(&mut term);
		if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &term) != 0 {
			return None;
		}
		Some(saved)
	}
}

#[cfg(not(unix))]
fn enable_raw_mode() -> Option<()> {
	None
}

#[cfg(unix)]
fn restore_termios(saved: &libc::termios) {
	unsafe {
		libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved);
	}
}

#[cfg(unix)]
fn terminal_size() -> Option<(usize, usize)> {
	unsafe {
		let mut ws: libc::winsize = std::mem::zeroed();
		if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
			Some((ws.ws_col as usize, ws.ws_row as usize))
		} else {
			None
		}
	}
}

#[cfg(not(unix))]
fn terminal_size() -> Option<(usize, usize)> {
	None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
	Input(String),
	Resize,
}

/// Minimal terminal interface for the TUI.
pub trait Terminal {
	fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>);
	/// Drain asynchronous terminal events for single-threaded dispatch (real process terminal).
	fn take_events(&mut self) -> Vec<TerminalEvent> {
		Vec::new()
	}
	fn stop(&mut self);
	fn restore_on_exit(&mut self, before: &str, after: &str);
	fn drain_input(&mut self);
	fn write(&mut self, data: &str);
	fn columns(&self) -> usize;
	fn rows(&self) -> usize;
	fn kitty_protocol_active(&self) -> bool;
	fn move_by(&mut self, lines: i32);
	fn hide_cursor(&mut self);
	fn show_cursor(&mut self);
	fn clear_line(&mut self);
	fn clear_from_cursor(&mut self);
	fn clear_screen(&mut self);
	fn set_title(&mut self, title: &str);
	fn set_progress(&mut self, active: bool);
	fn set_program_status(&mut self, status: crate::program_status::ProgramStatus);
}

#[derive(Default)]
struct TerminalInputState {
	kitty_protocol_active: bool,
	modify_other_keys_active: bool,
	pending_device_attributes: usize,
	program_status_supported: bool,
	program_status_query_pending: bool,
	program_status: Option<crate::program_status::ProgramStatus>,
	negotiation_buffer: String,
	negotiation_buffer_at: Option<Instant>,
}

impl TerminalInputState {
	fn clear_negotiation_buffer(&mut self) {
		self.negotiation_buffer.clear();
		self.negotiation_buffer_at = None;
	}
}

fn enable_modify_other_keys_state(state: &mut TerminalInputState) {
	if state.kitty_protocol_active || state.modify_other_keys_active {
		return;
	}
	write_out("\x1b[>4;2m");
	state.modify_other_keys_active = true;
}

fn disable_modify_other_keys_state(state: &mut TerminalInputState) {
	if !state.modify_other_keys_active {
		return;
	}
	write_out("\x1b[>4;0m");
	state.modify_other_keys_active = false;
}

pub struct ProcessTerminal {
	was_raw: bool,
	keyboard_protocol_pushed: bool,
	progress_active: bool,
	input_state: Arc<std::sync::Mutex<TerminalInputState>>,
	#[cfg(unix)]
	saved_termios: Option<libc::termios>,
	#[cfg(unix)]
	previous_suspend_handler: Option<libc::sighandler_t>,
	stop_flag: Arc<AtomicBool>,
	handles: Vec<std::thread::JoinHandle<()>>,
	pending_events: Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
	on_input: Option<Box<dyn FnMut(String)>>,
	on_resize: Option<Box<dyn Fn()>>,
}

impl Default for ProcessTerminal {
	fn default() -> Self {
		Self::new()
	}
}

impl ProcessTerminal {
	pub fn new() -> Self {
		Self {
			was_raw: false,
			keyboard_protocol_pushed: false,
			progress_active: false,
			input_state: Arc::new(std::sync::Mutex::new(TerminalInputState::default())),
			#[cfg(unix)]
			saved_termios: None,
			#[cfg(unix)]
			previous_suspend_handler: None,
			stop_flag: Arc::new(AtomicBool::new(false)),
			handles: Vec::new(),
			pending_events: Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
			on_input: None,
			on_resize: None,
		}
	}

	fn write_program_status(&self) {
		let status = {
			let state = self.input_state.lock().unwrap();
			if state.program_status_supported {
				state.program_status.clone()
			} else {
				None
			}
		};
		if let Some(status) = status {
			write_out(&format_program_status(&status));
		}
	}

	fn program_status_supported(&self) -> bool {
		self.input_state.lock().unwrap().program_status_supported
	}

	fn program_status(&self) -> Option<crate::program_status::ProgramStatus> {
		self.input_state.lock().unwrap().program_status.clone()
	}
}

fn is_control_string(sequence: &str) -> bool {
	sequence.starts_with("\x1b]") || sequence.starts_with("\x1bP") || sequence.starts_with("\x1b_")
}

fn forward_input_sequence(
	sequence: &str,
	pending_events: &Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
) {
	let should_detect = is_native_shift_enter_candidate(sequence) && (is_apple_terminal_session() || cfg!(windows));
	let input = normalize_native_shift_enter_input(
		sequence,
		should_detect,
		should_detect && is_native_modifier_pressed(ModifierKey::Shift),
	);
	pending_events.lock().unwrap().push_back(TerminalEvent::Input(input));
}

fn handle_keyboard_protocol_negotiation(
	parsed: KeyboardProtocolNegotiationSequence,
	state: &mut TerminalInputState,
) -> bool {
	match parsed {
		KeyboardProtocolNegotiationSequence::DeviceAttributes => {
			if state.pending_device_attributes == 0 {
				return false;
			}
			state.pending_device_attributes -= 1;
			if state.pending_device_attributes == 0 {
				state.program_status_query_pending = false;
			}
			if !state.kitty_protocol_active {
				enable_modify_other_keys_state(state);
			}
			true
		}
		KeyboardProtocolNegotiationSequence::KittyFlags(flags) => {
			if flags != 0 {
				disable_modify_other_keys_state(state);
				if !state.kitty_protocol_active {
					state.kitty_protocol_active = true;
					set_kitty_protocol_active(true);
				}
			} else {
				enable_modify_other_keys_state(state);
			}
			true
		}
	}
}

fn consume_input_sequence(
	sequence: String,
	state: &mut TerminalInputState,
	pending_events: &Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
	now: Instant,
) {
	if !state.negotiation_buffer.is_empty() {
		let combined = format!("{}{}", state.negotiation_buffer, sequence);
		if let Some(parsed) = parse_keyboard_protocol_negotiation_sequence(&combined) {
			state.clear_negotiation_buffer();
			if !handle_keyboard_protocol_negotiation(parsed, state) {
				forward_input_sequence(&combined, pending_events);
			}
			return;
		}
		if is_keyboard_protocol_negotiation_sequence_prefix(&combined) {
			state.negotiation_buffer = combined;
			state.negotiation_buffer_at = Some(now);
			return;
		}
		let buffered = std::mem::take(&mut state.negotiation_buffer);
		state.negotiation_buffer_at = None;
		forward_input_sequence(&buffered, pending_events);
	}
	if let Some(parsed) = parse_keyboard_protocol_negotiation_sequence(&sequence) {
		if !handle_keyboard_protocol_negotiation(parsed, state) {
			forward_input_sequence(&sequence, pending_events);
		}
		return;
	}
	if is_keyboard_protocol_negotiation_sequence_prefix(&sequence) {
		state.negotiation_buffer = sequence;
		state.negotiation_buffer_at = Some(now);
		return;
	}
	forward_input_sequence(&sequence, pending_events);
}

fn publish_stdin_event(
	event: StdinBufferEvent,
	pending_events: &Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
	input_state: &Arc<std::sync::Mutex<TerminalInputState>>,
	now: Instant,
) {
	match event {
		StdinBufferEvent::Paste(content) => {
			pending_events
				.lock()
				.unwrap()
				.push_back(TerminalEvent::Input(format!("\x1b[200~{}\x1b[201~", content)));
		}
		StdinBufferEvent::Data(sequence) => {
			if is_program_status_reply(&sequence) {
				let mut state = input_state.lock().unwrap();
				if state.program_status_query_pending {
					state.program_status_query_pending = false;
					state.program_status_supported = true;
					if let Some(status) = state.program_status.clone() {
						write_out(&format_program_status(&status));
					}
				}
				return;
			}
			let mut state = input_state.lock().unwrap();
			consume_input_sequence(sequence, &mut state, pending_events, now);
		}
	}
}

struct StdinPump {
	buffer: std::sync::Mutex<StdinBuffer>,
	last_input: std::sync::Mutex<std::time::Instant>,
	pending_events: Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
	input_state: Arc<std::sync::Mutex<TerminalInputState>>,
}

impl StdinPump {
	#[cfg(test)]
	fn new(
		options: StdinBufferOptions,
		pending_events: Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
	) -> Self {
		Self::new_with_state(
			options,
			pending_events,
			Arc::new(std::sync::Mutex::new(TerminalInputState::default())),
		)
	}

	fn new_with_state(
		options: StdinBufferOptions,
		pending_events: Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
		input_state: Arc<std::sync::Mutex<TerminalInputState>>,
	) -> Self {
		Self {
			buffer: std::sync::Mutex::new(StdinBuffer::new(options)),
			last_input: std::sync::Mutex::new(std::time::Instant::now()),
			pending_events,
			input_state,
		}
	}

	fn process(&self, text: &str) {
		self.process_at(text, std::time::Instant::now());
	}

	fn process_at(&self, text: &str, now: std::time::Instant) {
		*self.last_input.lock().unwrap() = now;
		let mut buffer = self.buffer.lock().unwrap();
		let events = buffer.process(text);
		for event in events {
			publish_stdin_event(event, &self.pending_events, &self.input_state, now);
		}
	}

	fn flush_if_due(&self, now: std::time::Instant) -> bool {
		let mut flushed_any = false;
		{
			// Keep the buffer lock while publishing so timed-out sequences stay ordered with new input.
			let mut buffer = self.buffer.lock().unwrap();
			if let Some(timeout_ms) = buffer.pending_timeout_ms() {
				let elapsed = {
					let last = *self.last_input.lock().unwrap();
					now.saturating_duration_since(last)
				};
				if elapsed >= std::time::Duration::from_millis(timeout_ms) {
					let flushed = buffer.flush();
					for sequence in flushed {
						// Reference timeout handler recovers legacy Alt input from an unterminated control string
						// by emitting its introducer and reparsing the tail.
						if sequence.chars().count() > 2 && is_control_string(&sequence) {
							let prefix: String = sequence.chars().take(2).collect();
							publish_stdin_event(
								StdinBufferEvent::Data(prefix),
								&self.pending_events,
								&self.input_state,
								now,
							);
							let tail: String = sequence.chars().skip(2).collect();
							let events = buffer.process(&tail);
							for event in events {
								publish_stdin_event(event, &self.pending_events, &self.input_state, now);
							}
						} else {
							publish_stdin_event(
								StdinBufferEvent::Data(sequence),
								&self.pending_events,
								&self.input_state,
								now,
							);
						}
						flushed_any = true;
					}
				}
			}
		}
		let sequence = {
			let mut state = self.input_state.lock().unwrap();
			let due = state.negotiation_buffer_at.is_some_and(|at| {
				now.saturating_duration_since(at)
					>= std::time::Duration::from_millis(KEYBOARD_PROTOCOL_RESPONSE_FRAGMENT_TIMEOUT_MS)
			});
			if due {
				state.negotiation_buffer_at = None;
				Some(std::mem::take(&mut state.negotiation_buffer))
			} else {
				None
			}
		};
		if let Some(sequence) = sequence {
			forward_input_sequence(&sequence, &self.pending_events);
			flushed_any = true;
		}
		flushed_any
	}
}

fn spawn_stdin_flush_timer(pump: Arc<StdinPump>, stop_flag: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
	std::thread::spawn(move || {
		loop {
			if stop_flag.load(Ordering::SeqCst) {
				break;
			}
			std::thread::sleep(std::time::Duration::from_millis(2));
			if stop_flag.load(Ordering::SeqCst) {
				break;
			}
			pump.flush_if_due(std::time::Instant::now());
		}
	})
}

#[cfg(unix)]
fn read_stdin_chunk(stop_flag: &AtomicBool, chunk: &mut [u8]) -> Option<usize> {
	loop {
		if stop_flag.load(Ordering::SeqCst) {
			return None;
		}
		let mut fds = libc::pollfd {
			fd: libc::STDIN_FILENO,
			events: libc::POLLIN,
			revents: 0,
		};
		let ready = unsafe { libc::poll(&mut fds, 1, 50) };
		if ready < 0 {
			if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
				continue;
			}
			return None;
		}
		if ready == 0 {
			continue;
		}
		let read = unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
		if read <= 0 {
			return None;
		}
		return Some(read as usize);
	}
}

#[cfg(not(unix))]
fn read_stdin_chunk(stop_flag: &AtomicBool, chunk: &mut [u8]) -> Option<usize> {
	if stop_flag.load(Ordering::SeqCst) {
		return None;
	}
	match std::io::Read::read(&mut std::io::stdin(), chunk) {
		Ok(0) | Err(_) => None,
		Ok(n) => Some(n),
	}
}

impl Terminal for ProcessTerminal {
	fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
		self.on_input = Some(on_input);
		self.on_resize = Some(on_resize);
		self.was_raw = false;
		#[cfg(unix)]
		{
			self.saved_termios = enable_raw_mode();
			install_suspend_signal_handler(&mut self.previous_suspend_handler);
		}
		write_out("\x1b[?2004h");
		refresh_terminal_dimensions();

		self.keyboard_protocol_pushed = true;
		let query = {
			let mut state = self.input_state.lock().unwrap();
			state.pending_device_attributes += 1;
			state.clear_negotiation_buffer();
			let program_status_override = std::env::var("RUSTY_PROGRAM_STATUS").ok();
			state.program_status_supported = program_status_override.as_deref() == Some("1");
			state.program_status_query_pending =
				program_status_override.as_deref() != Some("1") && program_status_override.as_deref() != Some("0");
			format!(
				"\x1b[>{}u\x1b[?u{}{}",
				DESIRED_KITTY_KEYBOARD_PROTOCOL_FLAGS,
				if state.program_status_query_pending {
					PROGRAM_STATUS_QUERY
				} else {
					""
				},
				DEVICE_ATTRIBUTES_QUERY
			)
		};
		write_out(&query);
		self.write_program_status();

		self.stop_flag.store(false, Ordering::SeqCst);
		let escape_timeout = resolve_escape_timeout_ms();
		let pump = Arc::new(StdinPump::new_with_state(
			StdinBufferOptions {
				timeout_ms: 50,
				escape_timeout_ms: escape_timeout,
			},
			self.pending_events.clone(),
			self.input_state.clone(),
		));

		let reader_pump = pump.clone();
		let reader_stop = self.stop_flag.clone();
		let reader = std::thread::spawn(move || {
			let mut chunk = [0u8; 4096];
			while let Some(read) = read_stdin_chunk(&reader_stop, &mut chunk) {
				let text = String::from_utf8_lossy(&chunk[..read]).to_string();
				reader_pump.process(&text);
			}
		});
		self.handles.push(reader);

		// Flush incomplete escape sequences when the StdinBuffer timeout elapses without more input.
		let timer = spawn_stdin_flush_timer(pump, self.stop_flag.clone());
		self.handles.push(timer);

		let resize_flag = self.stop_flag.clone();
		let pending_events_resize = self.pending_events.clone();
		let resize = std::thread::spawn(move || {
			let mut previous = terminal_size();
			while !resize_flag.load(Ordering::SeqCst) {
				std::thread::sleep(std::time::Duration::from_millis(200));
				let current = terminal_size();
				if current != previous {
					previous = current;
					pending_events_resize.lock().unwrap().push_back(TerminalEvent::Resize);
				}
			}
		});
		self.handles.push(resize);
	}

	fn take_events(&mut self) -> Vec<TerminalEvent> {
		let mut queue = self.pending_events.lock().unwrap();
		queue.drain(..).collect()
	}

	fn stop(&mut self) {
		self.on_input = None;
		self.on_resize = None;
		self.stop_flag.store(true, Ordering::SeqCst);
		if self.progress_active {
			write_out(TERMINAL_PROGRESS_CLEAR_SEQUENCE);
		}
		if self.program_status_supported() && self.program_status().is_some() {
			let clear = crate::program_status::ProgramStatus {
				state: ProgramState::Clear,
				app: None,
				kind: None,
				message: None,
			};
			write_out(&format_program_status(&clear));
		}
		write_out("\x1b[?2004l");
		{
			let mut state = self.input_state.lock().unwrap();
			state.program_status_supported = false;
			state.program_status_query_pending = false;
			state.clear_negotiation_buffer();
			if self.keyboard_protocol_pushed || state.kitty_protocol_active {
				write_out("\x1b[<u");
				self.keyboard_protocol_pushed = false;
				state.kitty_protocol_active = false;
				set_kitty_protocol_active(false);
			}
			disable_modify_other_keys_state(&mut state);
		}
		#[cfg(unix)]
		if let Some(saved) = self.saved_termios.take() {
			restore_termios(&saved);
		}
		#[cfg(unix)]
		restore_suspend_signal_handler(&mut self.previous_suspend_handler);
		for handle in self.handles.drain(..) {
			#[cfg(unix)]
			let _ = handle.join();
			// Windows stdin reads are blocking; stop_flag ends them after the next read, so stop()
			// does not join the blocked reader thread.
			#[cfg(not(unix))]
			let _ = handle;
		}
		let _ = self.was_raw;
	}

	fn restore_on_exit(&mut self, before: &str, after: &str) {
		let state = self.input_state.lock().unwrap();
		let mut sequence = before.to_string();
		if self.progress_active {
			sequence.push_str(TERMINAL_PROGRESS_CLEAR_SEQUENCE);
		}
		sequence.push_str("\x1b[?2004l");
		if self.keyboard_protocol_pushed || state.kitty_protocol_active {
			sequence.push_str("\x1b[<u");
		}
		if state.modify_other_keys_active {
			sequence.push_str("\x1b[>4;0m");
		}
		sequence.push_str(after);
		write_out(&sequence);
	}

	fn drain_input(&mut self) {
		let mut state = self.input_state.lock().unwrap();
		state.clear_negotiation_buffer();
		if self.keyboard_protocol_pushed || state.kitty_protocol_active {
			write_out("\x1b[<u");
			self.keyboard_protocol_pushed = false;
			state.kitty_protocol_active = false;
			set_kitty_protocol_active(false);
		}
		disable_modify_other_keys_state(&mut state);
	}

	fn write(&mut self, data: &str) {
		write_out(data);
	}

	fn columns(&self) -> usize {
		terminal_size()
			.map(|(cols, _)| cols)
			.or_else(|| std::env::var("COLUMNS").ok().and_then(|v| v.parse().ok()))
			.unwrap_or(80)
	}

	fn rows(&self) -> usize {
		terminal_size()
			.map(|(_, rows)| rows)
			.or_else(|| std::env::var("LINES").ok().and_then(|v| v.parse().ok()))
			.unwrap_or(24)
	}

	fn kitty_protocol_active(&self) -> bool {
		self.input_state.lock().unwrap().kitty_protocol_active
	}

	fn move_by(&mut self, lines: i32) {
		if lines > 0 {
			write_out(&format!("\x1b[{}B", lines));
		} else if lines < 0 {
			write_out(&format!("\x1b[{}A", -lines));
		}
	}

	fn hide_cursor(&mut self) {
		write_out("\x1b[?25l");
	}

	fn show_cursor(&mut self) {
		write_out("\x1b[?25h");
	}

	fn clear_line(&mut self) {
		write_out("\x1b[K");
	}

	fn clear_from_cursor(&mut self) {
		write_out("\x1b[J");
	}

	fn clear_screen(&mut self) {
		write_out("\x1b[2J\x1b[H");
	}

	fn set_title(&mut self, title: &str) {
		write_out(&format!("\x1b]0;{}\x07", replace_control_characters(title)));
	}

	fn set_progress(&mut self, active: bool) {
		if active {
			write_out(TERMINAL_PROGRESS_ACTIVE_SEQUENCE);
			self.progress_active = true;
		} else {
			self.progress_active = false;
			write_out(TERMINAL_PROGRESS_CLEAR_SEQUENCE);
		}
	}

	fn set_program_status(&mut self, status: crate::program_status::ProgramStatus) {
		let mut state = self.input_state.lock().unwrap();
		state.program_status = if status.state == ProgramState::Clear {
			None
		} else {
			Some(status.clone())
		};
		if state.program_status_supported {
			write_out(&format_program_status(&status));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_negotiation() {
		assert_eq!(
			parse_keyboard_protocol_negotiation_sequence("\x1b[?7u"),
			Some(KeyboardProtocolNegotiationSequence::KittyFlags(7))
		);
		assert_eq!(
			parse_keyboard_protocol_negotiation_sequence("\x1b[?62;4c"),
			Some(KeyboardProtocolNegotiationSequence::DeviceAttributes)
		);
		assert_eq!(parse_keyboard_protocol_negotiation_sequence("a"), None);
	}

	#[test]
	fn normalizes_shift_enter() {
		assert_eq!(normalize_native_shift_enter_input("\r", true, true), "\x1b[13;2u");
		assert_eq!(normalize_native_shift_enter_input("\r", true, false), "\r");
		assert_eq!(normalize_apple_terminal_input("\x1b\r", true, true), "\x1b[13;2u");
	}

	#[test]
	fn escape_timeout_default() {
		assert!(resolve_escape_timeout_ms() > 0);
	}

	fn env_lookup(map: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
		let owned: Vec<(String, String)> = map.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
		move |name: &str| owned.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
	}

	#[test]
	fn escape_timeout_resolution() {
		assert_eq!(
			resolve_escape_timeout_from(env_lookup(&[("RUSTY_TUI_ESC_TIMEOUT", "80")])),
			80
		);
		assert_eq!(
			resolve_escape_timeout_from(env_lookup(&[
				("RUSTY_TUI_ESC_TIMEOUT", "80"),
				("SSH_TTY", "/dev/pts/1")
			])),
			80
		);
		assert_eq!(
			resolve_escape_timeout_from(env_lookup(&[("RUSTY_TUI_ESC_TIMEOUT", "abc")])),
			10
		);
		assert_eq!(
			resolve_escape_timeout_from(env_lookup(&[("RUSTY_TUI_ESC_TIMEOUT", "0")])),
			10
		);
		assert_eq!(
			resolve_escape_timeout_from(env_lookup(&[("RUSTY_TUI_ESC_TIMEOUT", "-5")])),
			10
		);
		assert_eq!(
			resolve_escape_timeout_from(env_lookup(&[("SSH_CONNECTION", "10.0.0.1 22")])),
			100
		);
		assert_eq!(
			resolve_escape_timeout_from(env_lookup(&[("SSH_TTY", "/dev/pts/1")])),
			100
		);
		assert_eq!(resolve_escape_timeout_from(env_lookup(&[])), 10);
	}

	#[test]
	fn shift_enter_normalization() {
		assert_eq!(normalize_native_shift_enter_input("\r", true, true), "\x1b[13;2u");
		assert_eq!(normalize_native_shift_enter_input("\x1b\r", true, true), "\x1b[13;2u");
		assert_eq!(normalize_native_shift_enter_input("\x1b\r", true, false), "\x1b\r");
		assert_eq!(normalize_native_shift_enter_input("\x1b\r", false, true), "\x1b\r");
		assert_eq!(
			normalize_native_shift_enter_input("\x1b[13;2u", true, true),
			"\x1b[13;2u"
		);
		assert_eq!(normalize_native_shift_enter_input("a", true, true), "a");
		assert_eq!(normalize_apple_terminal_input("\r", true, true), "\x1b[13;2u");
		assert_eq!(normalize_apple_terminal_input("a", true, true), "a");
	}

	fn drain_inputs(pending: &Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>) -> Vec<String> {
		let mut queue = pending.lock().unwrap();
		queue
			.drain(..)
			.map(|event| match event {
				TerminalEvent::Input(data) => data,
				TerminalEvent::Resize => panic!("unexpected resize event"),
			})
			.collect()
	}

	#[test]
	fn lone_escape_timeout_flushes() {
		let pending = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
		let pump = StdinPump::new(
			StdinBufferOptions {
				timeout_ms: 50,
				escape_timeout_ms: 10,
			},
			pending.clone(),
		);
		let base = std::time::Instant::now();
		pump.process_at("\x1b", base);
		assert!(drain_inputs(&pending).is_empty());
		assert!(!pump.flush_if_due(base + std::time::Duration::from_millis(9)));
		assert!(drain_inputs(&pending).is_empty());
		assert!(pump.flush_if_due(base + std::time::Duration::from_millis(10)));
		assert_eq!(drain_inputs(&pending), vec!["\x1b".to_string()]);

		pump.process_at("\r", base + std::time::Duration::from_millis(20));
		assert_eq!(drain_inputs(&pending), vec!["\r".to_string()]);
	}

	#[test]
	fn escape_followed_by_key_before_timeout_stays_combined() {
		let pending = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
		let pump = StdinPump::new(
			StdinBufferOptions {
				timeout_ms: 50,
				escape_timeout_ms: 10,
			},
			pending.clone(),
		);
		let base = std::time::Instant::now();
		pump.process_at("\x1b", base);
		pump.process_at("a", base + std::time::Duration::from_millis(9));
		assert_eq!(drain_inputs(&pending), vec!["\x1ba".to_string()]);
		assert!(!pump.flush_if_due(base + std::time::Duration::from_secs(1)));
		assert!(drain_inputs(&pending).is_empty());
	}

	#[test]
	fn incomplete_csi_timeout_flushes_as_one_sequence() {
		let pending = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
		let pump = StdinPump::new(
			StdinBufferOptions {
				timeout_ms: 50,
				escape_timeout_ms: 10,
			},
			pending.clone(),
		);
		let base = std::time::Instant::now();
		pump.process_at("\x1b[1;", base);
		assert!(drain_inputs(&pending).is_empty());
		assert!(!pump.flush_if_due(base + std::time::Duration::from_millis(49)));
		assert!(pump.flush_if_due(base + std::time::Duration::from_millis(50)));
		assert_eq!(drain_inputs(&pending), vec!["\x1b[1;".to_string()]);
	}

	#[test]
	fn incomplete_osc_timeout_recovers_legacy_alt_tail() {
		let pending = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
		let pump = StdinPump::new(
			StdinBufferOptions {
				timeout_ms: 50,
				escape_timeout_ms: 10,
			},
			pending.clone(),
		);
		let base = std::time::Instant::now();
		pump.process_at("\x1b]0;title", base);
		assert!(drain_inputs(&pending).is_empty());
		assert!(!pump.flush_if_due(base + std::time::Duration::from_millis(49)));
		assert!(pump.flush_if_due(base + std::time::Duration::from_millis(50)));
		assert_eq!(
			drain_inputs(&pending),
			vec![
				"\x1b]".to_string(),
				"0".to_string(),
				";".to_string(),
				"t".to_string(),
				"i".to_string(),
				"t".to_string(),
				"l".to_string(),
				"e".to_string(),
			]
		);

		pump.process_at("\x1b]", base + std::time::Duration::from_millis(60));
		assert!(pump.flush_if_due(base + std::time::Duration::from_millis(110)));
		assert_eq!(drain_inputs(&pending), vec!["\x1b]".to_string()]);
	}

	#[test]
	fn flush_timer_thread_flushes_and_joins_on_stop() {
		let pending = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
		let pump = Arc::new(StdinPump::new(
			StdinBufferOptions {
				timeout_ms: 100,
				escape_timeout_ms: 5,
			},
			pending.clone(),
		));
		let stop = Arc::new(AtomicBool::new(false));
		let handle = spawn_stdin_flush_timer(pump.clone(), stop.clone());
		pump.process("\x1b");

		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
		let mut flushed = Vec::new();
		while flushed.is_empty() {
			assert!(std::time::Instant::now() < deadline, "timer did not flush lone ESC");
			flushed.extend(drain_inputs(&pending));
			std::thread::sleep(std::time::Duration::from_millis(2));
		}
		assert_eq!(flushed, vec!["\x1b".to_string()]);

		stop.store(true, Ordering::SeqCst);
		let stopped = std::time::Instant::now();
		handle.join().expect("timer thread joins");
		assert!(stopped.elapsed() < std::time::Duration::from_millis(200));
	}

	fn negotiation_test_state() -> (
		Arc<std::sync::Mutex<TerminalInputState>>,
		Arc<std::sync::Mutex<std::collections::VecDeque<TerminalEvent>>>,
	) {
		(
			Arc::new(std::sync::Mutex::new(TerminalInputState::default())),
			Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
		)
	}

	#[test]
	fn reassembles_split_keyboard_protocol_negotiation() {
		let (state, pending) = negotiation_test_state();
		let base = Instant::now();
		publish_stdin_event(StdinBufferEvent::Data("\x1b[?7".into()), &pending, &state, base);
		assert!(drain_inputs(&pending).is_empty());
		assert!(!state.lock().unwrap().kitty_protocol_active);
		publish_stdin_event(StdinBufferEvent::Data("u".into()), &pending, &state, base);
		assert!(drain_inputs(&pending).is_empty());
		assert!(state.lock().unwrap().kitty_protocol_active);
		set_kitty_protocol_active(false);
	}

	#[test]
	fn split_negotiation_fragment_flushes_as_input_after_150ms() {
		let (state, pending) = negotiation_test_state();
		let pump = StdinPump::new_with_state(
			StdinBufferOptions {
				timeout_ms: 50,
				escape_timeout_ms: 10,
			},
			pending.clone(),
			state.clone(),
		);
		let base = Instant::now();
		publish_stdin_event(StdinBufferEvent::Data("\x1b[?62".into()), &pending, &state, base);
		assert!(!pump.flush_if_due(base + std::time::Duration::from_millis(149)));
		assert!(drain_inputs(&pending).is_empty());
		assert!(pump.flush_if_due(base + std::time::Duration::from_millis(150)));
		assert_eq!(drain_inputs(&pending), vec!["\x1b[?62".to_string()]);
	}

	#[test]
	fn da_reply_owed_enables_modify_other_keys_and_later_da_is_forwarded() {
		let (state, pending) = negotiation_test_state();
		let base = Instant::now();
		state.lock().unwrap().pending_device_attributes = 1;
		state.lock().unwrap().program_status_query_pending = true;
		publish_stdin_event(StdinBufferEvent::Data("\x1b[?62;4c".into()), &pending, &state, base);
		assert_eq!(state.lock().unwrap().pending_device_attributes, 0);
		assert!(!state.lock().unwrap().program_status_query_pending);
		assert!(state.lock().unwrap().modify_other_keys_active);
		assert!(drain_inputs(&pending).is_empty());
		publish_stdin_event(StdinBufferEvent::Data("\x1b[?62;4c".into()), &pending, &state, base);
		assert_eq!(drain_inputs(&pending), vec!["\x1b[?62;4c".to_string()]);
	}

	#[test]
	fn program_status_reply_enables_and_resends_latest_status() {
		let (state, pending) = negotiation_test_state();
		{
			let mut state = state.lock().unwrap();
			state.program_status_query_pending = true;
			state.program_status = Some(crate::program_status::ProgramStatus {
				state: ProgramState::Working,
				app: None,
				kind: None,
				message: Some("working".into()),
			});
		}
		publish_stdin_event(
			StdinBufferEvent::Data("\x1b]7501;?\x07".into()),
			&pending,
			&state,
			Instant::now(),
		);
		let state = state.lock().unwrap();
		assert!(state.program_status_supported);
		assert!(!state.program_status_query_pending);
		assert!(drain_inputs(&pending).is_empty());
	}
}
