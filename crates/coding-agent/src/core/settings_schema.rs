//! Typed views over `packages/coding-agent/src/core/settings-schema.ts`.
//!
//! The reference validates settings with TypeBox but stores loose objects; the
//! port keeps JSON as the source of truth and exposes these enums for the
//! closed sets of string values the UI and callers switch on.

/// Model transport selection (`transport`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportSetting {
	Auto,
	Sse,
	Websocket,
	WebsocketCached,
}

impl TransportSetting {
	pub fn as_str(self) -> &'static str {
		match self {
			TransportSetting::Auto => "auto",
			TransportSetting::Sse => "sse",
			TransportSetting::Websocket => "websocket",
			TransportSetting::WebsocketCached => "websocket-cached",
		}
	}

	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"auto" => Some(TransportSetting::Auto),
			"sse" => Some(TransportSetting::Sse),
			"websocket" => Some(TransportSetting::Websocket),
			"websocket-cached" => Some(TransportSetting::WebsocketCached),
			_ => None,
		}
	}
}

/// `quietStartup`: `true`, `"header"`, or `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietStartup {
	Off,
	All,
	Header,
}

impl QuietStartup {
	pub fn as_str(self) -> &'static str {
		match self {
			QuietStartup::Off => "false",
			QuietStartup::All => "true",
			QuietStartup::Header => "header",
		}
	}
}

/// `defaultProjectTrust`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultProjectTrust {
	Ask,
	Always,
	Never,
}

impl DefaultProjectTrust {
	pub fn as_str(self) -> &'static str {
		match self {
			DefaultProjectTrust::Ask => "ask",
			DefaultProjectTrust::Always => "always",
			DefaultProjectTrust::Never => "never",
		}
	}
}

/// `tuiMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiMode {
	Regular,
	Fullscreen,
}

impl TuiMode {
	pub fn as_str(self) -> &'static str {
		match self {
			TuiMode::Regular => "regular",
			TuiMode::Fullscreen => "fullscreen",
		}
	}
}

/// `markdown.mermaid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MermaidRenderingMode {
	Off,
	Final,
	Streaming,
}

impl MermaidRenderingMode {
	pub fn as_str(self) -> &'static str {
		match self {
			MermaidRenderingMode::Off => "off",
			MermaidRenderingMode::Final => "final",
			MermaidRenderingMode::Streaming => "streaming",
		}
	}
}

/// `cacheWarming`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheWarmingMode {
	Off,
	Streaming,
	Idle,
}

impl CacheWarmingMode {
	pub const MODES: [CacheWarmingMode; 3] = [
		CacheWarmingMode::Off,
		CacheWarmingMode::Streaming,
		CacheWarmingMode::Idle,
	];

	pub fn as_str(self) -> &'static str {
		match self {
			CacheWarmingMode::Off => "off",
			CacheWarmingMode::Streaming => "streaming",
			CacheWarmingMode::Idle => "idle",
		}
	}

	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"off" => Some(CacheWarmingMode::Off),
			"streaming" => Some(CacheWarmingMode::Streaming),
			"idle" => Some(CacheWarmingMode::Idle),
			_ => None,
		}
	}
}

/// `fullscreenExitOutput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenExitOutput {
	Transcript,
	ResumeHint,
}

impl FullscreenExitOutput {
	pub fn as_str(self) -> &'static str {
		match self {
			FullscreenExitOutput::Transcript => "transcript",
			FullscreenExitOutput::ResumeHint => "resume-hint",
		}
	}
}
