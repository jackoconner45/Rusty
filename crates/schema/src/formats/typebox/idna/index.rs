//! IDNA validation, ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/index.ts`.

#[path = "hostname.rs"]
pub mod hostname;
#[path = "idn-hostname.rs"]
pub mod idn_hostname;
#[path = "format/mod.rs"]
pub(crate) mod format;
#[path = "label/mod.rs"]
pub(crate) mod label;
#[path = "pattern/mod.rs"]
pub(crate) mod pattern;

pub use hostname::is_hostname;
pub use idn_hostname::is_idn_hostname;
