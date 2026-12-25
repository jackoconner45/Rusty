//! `idn-hostname` format check, ported from TypeBox 1.3.27 (MIT).

use crate::formats::typebox::idna::is_idn_hostname as idna_is_idn_hostname;

/// A valid internationalized (IDN) hostname.
pub fn is_idn_hostname(value: &str) -> bool {
	idna_is_idn_hostname(value)
}
