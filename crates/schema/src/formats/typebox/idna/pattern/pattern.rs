#![allow(dead_code)]
//! The raw patterns of TypeBox's IDNA validation. Consumers compile the ones they use with `fancy_regex`;
//! the sources keep TypeBox's spelling so `pattern.ts` maps one-to-one.

pub(crate) const RE_RULE_HYPHEN_PLACEMENT: &str = r#"^(?!-).*(?<!-)$"#;
pub(crate) const RE_RULE_NOT_RESERVED_ACE: &str = r#"^(?!..--)"#;
pub(crate) const RE_ASCII_LDH: &str = r#"^[a-zA-Z0-9-]*$"#;

pub(crate) const RE_ASCII: &str = r#"^\p{ASCII}*$"#;
pub(crate) const RE_NON_ASCII: &str = r#"[^\p{ASCII}]"#;

pub(crate) const RE_HIGH_SURROGATE: &str = r#"[\u{d800}-\u{dbff}]"#;
pub(crate) const RE_REGIONAL_INDICATOR: &str = r#"[\u{1f1e6}-\u{1f1ff}]"#;
pub(crate) const RE_VARIATION_SELECTOR: &str = r#"[\u{fe00}-\u{fe0f}]"#;
pub(crate) const RE_ZERO_WIDTH_JOINER: &str = r#"\u{200d}"#;

pub(crate) const RE_ASCII_DIGIT: &str = r#"[0-9]"#;
pub(crate) const RE_ARABIC_INDIC_DIGIT: &str = r#"[\u{0660}-\u{0669}]"#;
pub(crate) const RE_EXT_ARABIC_INDIC_DIGIT: &str = r#"[\u{06f0}-\u{06f9}]"#;

pub(crate) const RE_COMMON_SEPARATOR: &str = r#"[\u{002e}\u{002c}\u{003a}\u{002f}]"#;
pub(crate) const RE_EUROPEAN_SEPARATOR: &str = r#"[\u{002d}\u{002b}]"#;

pub(crate) const RE_MARK_NONSPACING: &str = r#"\p{Mn}"#;
pub(crate) const RE_MARK_SPACING_COMBINING: &str = r#"\p{Mc}"#;
pub(crate) const RE_MARK_ENCLOSING: &str = r#"\p{Me}"#;
pub(crate) const RE_COMBINING_MARK: &str = r#"[\p{Mn}\p{Mc}\p{Me}]"#;
pub(crate) const RE_LETTER: &str = r#"\p{L}"#;
pub(crate) const RE_NUMBER_DECIMAL: &str = r#"\p{Nd}"#;

pub(crate) const RE_SCRIPT_GREEK: &str = r#"\p{Script=Greek}"#;
pub(crate) const RE_SCRIPT_HEBREW: &str = r#"\p{Script=Hebrew}"#;
pub(crate) const RE_SCRIPT_JAPANESE: &str = r#"[\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Han}]"#;
pub(crate) const RE_SCRIPT_ARABIC_LETTER: &str =
	r#"[\p{Script=Arabic}\p{Script=Syriac}\p{Script=Thaana}\p{Script=Mandaic}]"#;

pub(crate) const RE_VIRAMA: &str =
	r#"[\u{094d}\u{09cd}\u{0a4d}\u{0acd}\u{0b4d}\u{0bcd}\u{0c4d}\u{0ccd}\u{0d3b}\u{0d3c}\u{0d4d}\u{0dca}\u{1b44}\u{1baa}\u{1bab}\u{a9c0}\u{11046}\u{1107f}\u{110b9}\u{11133}\u{11134}\u{111c0}\u{11235}\u{1134d}\u{11442}\u{114c2}\u{115bf}\u{1163f}\u{116b6}\u{11c3f}\u{11d44}\u{11d45}]"#;
pub(crate) const RE_RFC5892_DISALLOWED: &str =
	r#"[\u{0640}\u{07fa}\u{302e}\u{302f}\u{3031}\u{3032}\u{3033}\u{3034}\u{3035}\u{303b}]"#;
pub(crate) const RE_CONTEXTO_EXCEPTIONS: &str = r#"[\u{00b7}\u{0375}\u{05f3}\u{05f4}\u{200c}\u{200d}\u{30fb}]"#;
pub(crate) const RE_PVALID_EXCEPTIONS: &str = r#"[\u{00df}\u{03c2}\u{06fd}\u{06fe}\u{0f0b}\u{3007}]"#;

pub(crate) fn is_match(regex: &fancy_regex::Regex, value: &str) -> bool {
	regex.is_match(value).unwrap_or(false)
}
