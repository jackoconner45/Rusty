//! `hostname` format check, ported from TypeBox 1.3.27 (MIT).

use crate::formats::typebox::idna::is_hostname as idna_is_hostname;

/// A valid hostname.
pub fn is_hostname(value: &str) -> bool {
	idna_is_hostname(value)
}
