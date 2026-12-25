#![allow(dead_code, unused_assignments, clippy::all)]
//! Port of the `marked` v18.0.11 lexer (with the `marked-cjk-friendly` emphasis rules and the `Markdown`
//! tokenizer overrides) that `markdown` uses. It keeps marked's two passes (block, then inline) so reference
//! links resolve against definitions anywhere in the text and inline state carries across blocks.
//!
//! The rule patterns are copied from marked's generated rules; `fancy-regex` provides the lookaround and
//! backreference support that marked's patterns rely on.

use std::collections::HashMap;
use std::sync::OnceLock;

use fancy_regex::{Captures, Regex};

use crate::utils::is_cjk_punctuation;

const BLOCK_BLOCKQUOTE: &str = r##"^( {0,3}> ?(([^\n]+(?:\n(?! {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)| {0,3}#{1,6}(?:\s|$)| {0,3}>| {0,3}(?:`{3,}(?=[^`\n]*(?:\n|$))|~~~)[^\n]*(?:\n|$)| {0,3}(?:[*+-]|\d{1,9}[.)])(?:[ \t]|\n|$)|<\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\n|\/?>)|<(?:script|pre|style|textarea|!--)|[ \t]+\n)[^\n]+)*)|[^\n]*)(?:\n|$))+"##;
const BLOCK_CODE: &str = r##"^((?: {4}| {0,3}\t)[^\n]+(?:\n(?:[ \t]*(?:\n|$))*)?)+"##;
const BLOCK_DEF: &str = r##"^ {0,3}\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\]: *(?:\n[ \t]*)?([^<\s][^\s]*|<.*?>)(?:(?: +(?:\n[ \t]*)?| *\n[ \t]*)((?:"(?:\\"?|[^"\\])*"|'[^'\n]*(?:\n[^'\n]+)*\n?'|\([^()]*\))))? *(?:\n+|$)"##;
const BLOCK_FENCES: &str =
	r##"^ {0,3}(`{3,}(?=[^`\n]*(?:\n|$))|~{3,})([^\n]*)(?:\n|$)(?:|([\s\S]*?)(?:\n|$))(?: {0,3}\1[~`]* *(?=\n|$)|$)"##;
const BLOCK_HEADING: &str = r##"^ {0,3}(#{1,6})(?=\s|$)(.*)(?:\n+|$)"##;
const BLOCK_HR: &str = r##"^ {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)"##;
const BLOCK_HTML: &str = r##"^ {0,3}(?:<(script|pre|style|textarea)[\s>][\s\S]*?(?:<\/\1>[^\n]*\n*|$)|<!--(?:-?>|[\s\S]*?(?:-->|$))[^\n]*(\n+|$)|<\?[\s\S]*?(?:\?>[^\n]*\n*|$)|<![A-Z][\s\S]*?(?:>[^\n]*\n*|$)|<!\[CDATA\[[\s\S]*?(?:\]\]>[^\n]*\n*|$)|<\/?(address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\n|\/?>)[\s\S]*?(?:(?:\n[ 	]*)+\n|$)|<(?!script|pre|style|textarea)([a-z][\w-]*)(?: +[a-zA-Z:_][\w.:-]*(?: *= *"[^"\n]*"| *= *'[^'\n]*'| *= *[^\s"'=<>`]+)?)*? *\/?>(?=[ \t]*(?:\n|$))[\s\S]*?(?:(?:\n[ 	]*)+\n|$)|<\/(?!script|pre|style|textarea)[a-z][\w-]*\s*>(?=[ \t]*(?:\n|$))[\s\S]*?(?:(?:\n[ 	]*)+\n|$))"##;
const BLOCK_LHEADING: &str = r##"^(?! {0,3}(?:[*+-]|\d{1,9}[.)]) |(?: {4}| {0,3}\t)| {0,3}(?:`{3,}|~{3,})| {0,3}>| {0,3}#{1,6}(?:\s|$)| {0,3}<[^\n>]+>\n| {0,3}\|?(?:[:\- ]*\|)+[\:\- ]*\n)((?:.|\n(?!\s*?\n| {0,3}(?:[*+-]|\d{1,9}[.)]) |(?: {4}| {0,3}\t)| {0,3}(?:`{3,}|~{3,})| {0,3}>| {0,3}#{1,6}(?:\s|$)| {0,3}<[^\n>]+>\n| {0,3}\|?(?:[:\- ]*\|)+[\:\- ]*\n))+?)\n {0,3}(=+|-+) *(?:\n+|$)"##;
const BLOCK_LIST: &str = r##"^( {0,3}(?:[*+-]|\d{1,9}[.)]))([ \t][^\n]*?)?(?:\n|$)"##;
const BLOCK_NEWLINE: &str = r##"^(?:[ \t]*(?:\n|$))+"##;
const BLOCK_PARAGRAPH: &str = r##"^([^\n]+(?:\n(?! {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)| {0,3}#{1,6}(?:\s|$)| {0,3}>| {0,3}(?:`{3,}(?=[^`\n]*(?:\n|$))|~~~)[^\n]*(?:\n|$)| {0,3}(?:[*+-]|1[.)])[ \t]+[^ \t\n]|<\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\n|\/?>)|<(?:script|pre|style|textarea|!--)| *([^\n ].*)\n {0,3}((?:\| *)?:?-+:? *(?:\| *:?-+:? *)*(?:\| *)?)(?:\n((?:(?! *\n| {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)| {0,3}#{1,6}(?:\s|$)| {0,3}>|(?: {4}| {0,3}	)[^\n]| {0,3}(?:`{3,}(?=[^`\n]*(?:\n|$))|~~~)[^\n]*(?:\n|$)| {0,3}(?:[*+-]|1[.)])[ \t]|<\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\n|\/?>)|<(?:script|pre|style|textarea|!--)).*(?:\n|$))*)\n*|$)|[ \t]+\n)[^\n]+)*)"##;
const BLOCK_TABLE: &str = r##"^ *([^\n ].*)\n {0,3}((?:\| *)?:?-+:? *(?:\| *:?-+:? *)*(?:\| *)?)(?:\n((?:(?! *\n| {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)| {0,3}#{1,6}(?:\s|$)| {0,3}>|(?: {4}| {0,3}	)[^\n]| {0,3}(?:`{3,}(?=[^`\n]*(?:\n|$))|~~~)[^\n]*(?:\n|$)| {0,3}(?:[*+-]|1[.)])[ \t]|<\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\n|\/?>)|<(?:script|pre|style|textarea|!--)).*(?:\n|$))*)\n*|$)"##;
const BLOCK_TEXT: &str = r##"^[^\n]+"##;
const INLINE__BACKPEDAL: &str = r##"(?:[^?!.,:;*_'"~()&]+|\([^)]*\)|&(?![a-zA-Z0-9]+;$)|[?!.,:;*_'"~)]+(?!$))+"##;
const INLINE_ANY_PUNCTUATION: &str = r##"\\([\p{P}\p{S}])"##;
const INLINE_AUTOLINK: &str = r##"^<([a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\s\x00-\x1f<>]*|[a-zA-Z0-9.!#$%&'*+/=?_`{|}~-]+(@)[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)+(?![-_]))>"##;
const INLINE_BLOCK_SKIP: &str = r##"\[(?:[^\[\]`]|(?<a>`+)[^`]+\k<a>(?!`))*?\]\((?:\\[\s\S]|[^\\\(\)]|\((?:\\[\s\S]|[^\\\(\)])*\))*\)|(?<!`)()(?<b>`+)[^`]+\k<b>(?!`)|<(?! )[^<>]*?>"##;
const INLINE_BR: &str = r##"^( {2,}|\\)\n(?!\s*$)"##;
const INLINE_CODE: &str = r##"^(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)"##;
const INLINE_DEL: &str = r##"^(~~?)(?=[^\s~])((?:\\[\s\S]|[^\\])*?(?:\\[\s\S]|[^\s~\\]))\1(?=[^~]|$)"##;
const INLINE_DEL_L_DELIM: &str = r##"^~~?(?:((?!~)[\p{P}\p{S}])|[^\s~])"##;
const INLINE_DEL_R_DELIM: &str = r##"^[^~]+(?=[^~])|(?!~)[\p{P}\p{S}](~~?)(?=[\s]|$)|[^\s\p{P}\p{S}](~~?)(?!~)(?=[\s\p{P}\p{S}]|$)|(?!~)[\s\p{P}\p{S}](~~?)(?=[^\s\p{P}\p{S}])|[\s](~~?)(?!~)(?=[\p{P}\p{S}])|(?!~)[\p{P}\p{S}](~~?)(?!~)(?=[\p{P}\p{S}])|[^\s\p{P}\p{S}](~~?)(?=[^\s\p{P}\p{S}])"##;
const INLINE_EM_STRONG_L_DELIM: &str =
	r##"^(?:\*+(?:((?!\*)(?!~)[\p{P}\p{S}])|([^\s*]))?)|^_+(?:((?!_)(?!~)[\p{P}\p{S}])|([^\s_]))?"##;
const INLINE_EM_STRONG_R_DELIM_AST: &str = r##"^[^_*]*?__[^_*]*?\*[^_*]*?(?=__)|[^*]+(?=[^*])|(?!\*)(?!~)[\p{P}\p{S}](\*+)(?=[\s]|$)|(?:[^\s\p{P}\p{S}]|~)(\*+)(?!\*)(?=(?!~)[\s\p{P}\p{S}]|$)|(?!\*)(?!~)[\s\p{P}\p{S}](\*+)(?=(?:[^\s\p{P}\p{S}]|~))|[\s](\*+)(?!\*)(?=(?!~)[\p{P}\p{S}])|(?!\*)(?!~)[\p{P}\p{S}](\*+)(?!\*)(?=(?!~)[\p{P}\p{S}])|(?:[^\s\p{P}\p{S}]|~)(\*+)(?=(?:[^\s\p{P}\p{S}]|~))"##;
const INLINE_EM_STRONG_R_DELIM_UND: &str = r##"^[^_*]*?\*\*[^_*]*?_[^_*]*?(?=\*\*)|[^_]+(?=[^_])|(?!_)[\p{P}\p{S}](_+)(?=[\s]|$)|[^\s\p{P}\p{S}](_+)(?!_)(?=[\s\p{P}\p{S}]|$)|(?!_)[\s\p{P}\p{S}](_+)(?=[^\s\p{P}\p{S}])|[\s](_+)(?!_)(?=[\p{P}\p{S}])|(?!_)[\p{P}\p{S}](_+)(?!_)(?=[\p{P}\p{S}])"##;
const INLINE_ESCAPE: &str = r##"^\\([!"#$%&'()*+,\-./:;<=>?@\[\]\\^_`{|}~])"##;
const INLINE_LINK: &str = r##"^!?\[((?:\[(?:\\[\s\S]|[^\[\]\\])*\]|\\[\s\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\])|[^\[\]\\`])*?)\]\(\s*(<(?:\\.|[^\n<>\\])+>|[^ \t\n\x00-\x1f]+|(?=\)))(?:(?:[ \t]+(?:\n[ \t]*)?|\n[ \t]*)("(?:\\"?|[^"\\])*"|'(?:\\'?|[^'\\])*'|\((?:\\\)?|[^)\\])*\)))?\s*\)"##;
const INLINE_NOLINK: &str = r##"^!?\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\](?:\[\])?"##;
const INLINE_PUNCTUATION: &str = r##"^((?![*_])[\s\p{P}\p{S}])"##;
const INLINE_REFLINK: &str = r##"^!?\[((?:\[(?:\\[\s\S]|[^\[\]\\])*\]|\\[\s\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\])|[^\[\]\\`])*?)\]\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\]"##;
const INLINE_REFLINK_SEARCH: &str = r##"!?\[((?:\[(?:\\[\s\S]|[^\[\]\\])*\]|\\[\s\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\])|[^\[\]\\`])*?)\]\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\]|!?\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\](?:\[\])?(?!\()"##;
const INLINE_TAG: &str = r##"^<!--(?:-?>|[\s\S]*?-->)|^<\/[a-zA-Z][\w:-]*\s*>|^<[a-zA-Z][\w-]*(?:\s+[a-zA-Z:_][\w.:-]*(?:\s*=\s*"[^"]*"|\s*=\s*'[^']*'|\s*=\s*[^\s"'=<>`]+)?)*?\s*\/?>|^<\?[\s\S]*?\?>|^<![a-zA-Z]+\s[\s\S]*?>|^<!\[CDATA\[[\s\S]*?\]\]>"##;
const INLINE_TEXT: &str = r##"^(`+|~+|[^`~])(?:(?=[`~])|(?= {2,}\n)|(?=[a-zA-Z0-9.!#$%&'*+\/=?_`{\|}~-]+@)|[\s\S]*?(?:(?=[\\<!\[`*~_]|\b_|[hH][tT][tT][pP][sS]?|[fF][tT][pP]:\/\/|www\.|$)|[^ ](?= {2,}\n)|[^a-zA-Z0-9.!#$%&'*+\/=?_`{\|}~-](?=[a-zA-Z0-9.!#$%&'*+\/=?_`{\|}~-]+@)))"##;
const INLINE_URL: &str = r##"^((?:[hH][tT][tT][pP][sS]?|[fF][tT][pP]):\/\/|www\.)(?:[a-zA-Z0-9\-]+\.?)+[^\s<]*|^[A-Za-z0-9._+-]+(@)[a-zA-Z0-9-_]+(?:\.[a-zA-Z0-9-_]*[a-zA-Z0-9])+(?![-_])"##;
const CJK_AST: &str = r##"^[^_*]*?__[^_*]*?\*[^_*]*?(?=__)|[^*]+(?=[^*])|(?!\*)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?=[\s]|$)|[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?!\*)(?=[\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]|$)|(?!\*)[\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?=[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])|[\s](\*+)(?!\*)(?=[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])|(?!\*)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?!\*)(?=[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])|[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?=[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])"##;
const CJK_AST_GFM: &str = r##"^[^_*]*?__[^_*]*?\*[^_*]*?(?=__)|[^*]+(?=[^*])|(?!\*)(?!~)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?=[\s]|$)|(?:[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]|~)(\*+)(?!\*)(?=(?!~)[\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]|$)|(?!\*)(?!~)[\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?=(?:[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]|~))|[\s](\*+)(?!\*)(?=(?!~)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])|(?!\*)(?!~)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](\*+)(?!\*)(?=(?!~)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])|(?:[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]|~)(\*+)(?=(?:[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]|~))"##;
const CJK_UND: &str = r##"^[^_*]*?\*\*[^_*]*?_[^_*]*?(?=\*\*)|[^_]+(?=[^_])|(?!_)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](_+)(?=[\s]|$)|[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](_+)(?!_)(?=[\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]|$)|(?!_)[\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](_+)(?=[^\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])|[\s](_+)(?!_)(?=[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])|(?!_)[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}](_+)(?!_)(?=[\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])"##;
const CJK_PUNCT: &str = r##"^((?![*_])[\s\p{P}\p{S}\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}])"##;
const CJK_TEST: &str = r##"[\u1100-\u11ff\u20a9\u2329-\u232a\u2630-\u2637\u268a-\u268f\u2e80-\u2e99\u2e9b-\u2ef3\u2f00-\u2fd5\u2ff0-\u303e\u3041-\u3096\u3099-\u30ff\u3105-\u312f\u3131-\u318e\u3190-\u31e5\u31ef-\u321e\u3220-\u3247\u3250-\ua48c\ua490-\ua4c6\ua960-\ua97c\uac00-\ud7a3\ud7b0-\ud7c6\ud7cb-\ud7fb\uf900-\ufaff\ufe10-\ufe19\ufe30\ufe52\ufe54-\ufe66\ufe68\ufe6b\uff01-\uffbe\uffc2-\uffc7\uffca-\uffcf\uffd2-\uffd7\uffda-\uffdc\uffe0-\uffe6\uffe8-\uffee\u{16fe0}-\u{16fe4}\u{16ff0}-\u{16ff6}\u{17000}-\u{18cda}\u{18cff}-\u{18d20}\u{18d80}-\u{18df2}\u{18e00}-\u{19191}\u{191a0}-\u{191d2}\u{1aff0}-\u{1aff3}\u{1aff5}-\u{1affb}\u{1affd}-\u{1affe}\u{1b000}-\u{1b128}\u{1b132}\u{1b150}-\u{1b152}\u{1b155}\u{1b164}-\u{1b168}\u{1b170}-\u{1b2fb}\u{1d300}-\u{1d356}\u{1d360}-\u{1d376}\u{1f1ae}\u{1f200}\u{1f202}\u{1f210}-\u{1f219}\u{1f21b}-\u{1f22e}\u{1f230}-\u{1f231}\u{1f237}\u{1f23b}\u{1f240}-\u{1f248}\u{1f260}-\u{1f265}\u{1f7da}\u{20000}-\u{3fffd}]"##;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
	Left,
	Center,
	Right,
	None,
}

#[derive(Clone, Debug, Default)]
pub struct ListItem {
	pub raw: String,
	pub task: bool,
	pub checked: Option<bool>,
	pub loose: bool,
	pub text: String,
	pub tokens: Vec<Token>,
}

#[derive(Clone, Debug)]
pub struct TableCell {
	pub text: String,
	pub tokens: Vec<Token>,
	pub header: bool,
	pub align: Align,
}

#[derive(Clone, Debug)]
pub struct LinkDef {
	pub href: String,
	pub title: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Token {
	Space {
		raw: String,
	},
	Code {
		raw: String,
		text: String,
		lang: Option<String>,
		indented: bool,
	},
	Heading {
		raw: String,
		depth: usize,
		text: String,
		tokens: Vec<Token>,
	},
	Hr {
		raw: String,
	},
	Blockquote {
		raw: String,
		text: String,
		tokens: Vec<Token>,
	},
	List {
		raw: String,
		ordered: bool,
		start: usize,
		loose: bool,
		items: Vec<ListItem>,
	},
	Html {
		raw: String,
		block: bool,
		text: String,
		pre: bool,
		in_link: bool,
		in_raw_block: bool,
	},
	Def {
		raw: String,
		tag: String,
		href: String,
		title: Option<String>,
	},
	Table {
		raw: String,
		header: Vec<TableCell>,
		align: Vec<Align>,
		rows: Vec<Vec<TableCell>>,
	},
	Paragraph {
		raw: String,
		text: String,
		tokens: Vec<Token>,
	},
	Text {
		raw: String,
		text: String,
		tokens: Vec<Token>,
	},
	Escape {
		raw: String,
		text: String,
	},
	Link {
		raw: String,
		href: String,
		title: Option<String>,
		text: String,
		tokens: Vec<Token>,
	},
	Image {
		raw: String,
		href: String,
		title: Option<String>,
		text: String,
		tokens: Vec<Token>,
	},
	Strong {
		raw: String,
		text: String,
		tokens: Vec<Token>,
	},
	Em {
		raw: String,
		text: String,
		tokens: Vec<Token>,
	},
	Codespan {
		raw: String,
		text: String,
	},
	Br {
		raw: String,
	},
	Del {
		raw: String,
		text: String,
		tokens: Vec<Token>,
	},
	Checkbox {
		raw: String,
		checked: bool,
	},
	Latex {
		raw: String,
		text: String,
		pending: bool,
	},
	LatexBlock {
		raw: String,
		text: String,
		pending: bool,
	},
}

impl Token {
	pub fn type_name(&self) -> &'static str {
		match self {
			Token::Space { .. } => "space",
			Token::Code { .. } => "code",
			Token::Heading { .. } => "heading",
			Token::Hr { .. } => "hr",
			Token::Blockquote { .. } => "blockquote",
			Token::List { .. } => "list",
			Token::Html { .. } => "html",
			Token::Def { .. } => "def",
			Token::Table { .. } => "table",
			Token::Paragraph { .. } => "paragraph",
			Token::Text { .. } => "text",
			Token::Escape { .. } => "escape",
			Token::Link { .. } => "link",
			Token::Image { .. } => "image",
			Token::Strong { .. } => "strong",
			Token::Em { .. } => "em",
			Token::Codespan { .. } => "codespan",
			Token::Br { .. } => "br",
			Token::Del { .. } => "del",
			Token::Checkbox { .. } => "checkbox",
			Token::Latex { .. } => "latex",
			Token::LatexBlock { .. } => "latexBlock",
		}
	}

	pub fn raw(&self) -> &str {
		match self {
			Token::Space { raw }
			| Token::Hr { raw }
			| Token::Br { raw }
			| Token::Checkbox { raw, .. }
			| Token::Codespan { raw, .. }
			| Token::Escape { raw, .. }
			| Token::Code { raw, .. }
			| Token::Heading { raw, .. }
			| Token::Blockquote { raw, .. }
			| Token::List { raw, .. }
			| Token::Html { raw, .. }
			| Token::Def { raw, .. }
			| Token::Table { raw, .. }
			| Token::Paragraph { raw, .. }
			| Token::Text { raw, .. }
			| Token::Link { raw, .. }
			| Token::Image { raw, .. }
			| Token::Strong { raw, .. }
			| Token::Em { raw, .. }
			| Token::Del { raw, .. }
			| Token::Latex { raw, .. }
			| Token::LatexBlock { raw, .. } => raw,
		}
	}

	pub fn set_raw(&mut self, value: String) {
		match self {
			Token::Space { raw }
			| Token::Hr { raw }
			| Token::Br { raw }
			| Token::Checkbox { raw, .. }
			| Token::Codespan { raw, .. }
			| Token::Escape { raw, .. }
			| Token::Code { raw, .. }
			| Token::Heading { raw, .. }
			| Token::Blockquote { raw, .. }
			| Token::List { raw, .. }
			| Token::Html { raw, .. }
			| Token::Def { raw, .. }
			| Token::Table { raw, .. }
			| Token::Paragraph { raw, .. }
			| Token::Text { raw, .. }
			| Token::Link { raw, .. }
			| Token::Image { raw, .. }
			| Token::Strong { raw, .. }
			| Token::Em { raw, .. }
			| Token::Del { raw, .. }
			| Token::Latex { raw, .. }
			| Token::LatexBlock { raw, .. } => *raw = value,
		}
	}

	pub fn text(&self) -> Option<&str> {
		match self {
			Token::Code { text, .. }
			| Token::Heading { text, .. }
			| Token::Blockquote { text, .. }
			| Token::Html { text, .. }
			| Token::Paragraph { text, .. }
			| Token::Text { text, .. }
			| Token::Escape { text, .. }
			| Token::Link { text, .. }
			| Token::Image { text, .. }
			| Token::Strong { text, .. }
			| Token::Em { text, .. }
			| Token::Codespan { text, .. }
			| Token::Del { text, .. }
			| Token::Latex { text, .. }
			| Token::LatexBlock { text, .. } => Some(text),
			_ => None,
		}
	}

	pub fn tokens(&self) -> Option<&Vec<Token>> {
		match self {
			Token::Heading { tokens, .. }
			| Token::Blockquote { tokens, .. }
			| Token::Paragraph { tokens, .. }
			| Token::Text { tokens, .. }
			| Token::Link { tokens, .. }
			| Token::Image { tokens, .. }
			| Token::Strong { tokens, .. }
			| Token::Em { tokens, .. }
			| Token::Del { tokens, .. } => Some(tokens),
			_ => None,
		}
	}

	pub fn tokens_mut(&mut self) -> Option<&mut Vec<Token>> {
		match self {
			Token::Heading { tokens, .. }
			| Token::Blockquote { tokens, .. }
			| Token::Paragraph { tokens, .. }
			| Token::Text { tokens, .. }
			| Token::Link { tokens, .. }
			| Token::Image { tokens, .. }
			| Token::Strong { tokens, .. }
			| Token::Em { tokens, .. }
			| Token::Del { tokens, .. } => Some(tokens),
			_ => None,
		}
	}

	pub fn set_tokens(&mut self, value: Vec<Token>) {
		if let Some(tokens) = self.tokens_mut() {
			*tokens = value;
		}
	}
}

fn regex(source: &str) -> Regex {
	Regex::new(source).expect("marked rule regex must compile")
}

fn first_line_indented_byte(src: &str, expected: u8) -> bool {
	let bytes = src.as_bytes();
	let mut index = 0;
	while index < 3 && bytes.get(index) == Some(&b' ') {
		index += 1;
	}
	bytes.get(index) == Some(&expected)
}

fn first_line_indented_list_marker(src: &str) -> bool {
	let bytes = src.as_bytes();
	let mut index = 0;
	while index < 3 && bytes.get(index) == Some(&b' ') {
		index += 1;
	}
	matches!(bytes.get(index), Some(b'*' | b'+' | b'-' | b'0'..=b'9'))
}

fn starts_indented_code(src: &str) -> bool {
	let bytes = src.as_bytes();
	if bytes.starts_with(b"    ") {
		return true;
	}
	let mut index = 0;
	while index < 3 && bytes.get(index) == Some(&b' ') {
		index += 1;
	}
	bytes.get(index) == Some(&b'\t')
}

fn has_setext_line(src: &str) -> bool {
	let mut lines = src.split('\n');
	let Some(first) = lines.next() else {
		return false;
	};
	if first.trim().is_empty() {
		return false;
	}
	for line in lines {
		if line.trim().is_empty() {
			break;
		}
		let bytes = line.as_bytes();
		let mut index = 0;
		while index < 3 && bytes.get(index) == Some(&b' ') {
			index += 1;
		}
		let Some(marker) = bytes.get(index).copied() else {
			continue;
		};
		if marker != b'=' && marker != b'-' {
			continue;
		}
		let mut cursor = index;
		while cursor < bytes.len() && bytes[cursor] == marker {
			cursor += 1;
		}
		while cursor < bytes.len() && bytes[cursor] == b' ' {
			cursor += 1;
		}
		if cursor == bytes.len() {
			return true;
		}
	}
	false
}

fn captures<'a>(re: &Regex, source: &'a str) -> Option<Captures<'a>> {
	re.captures(source).ok().flatten()
}

fn group<'a>(caps: &Captures<'a>, index: usize) -> Option<&'a str> {
	caps.get(index).map(|m| m.as_str())
}

fn non_empty_group<'a>(caps: &Captures<'a>, index: usize) -> Option<&'a str> {
	group(caps, index).filter(|value| !value.is_empty())
}

/// marked's `trimEnd`: drop trailing blank lines, keeping up to two.
fn trim_end_blank_lines(source: &str) -> String {
	let lines: Vec<&str> = source.split('\n').collect();
	let mut last = lines.len() as isize - 1;
	while last >= 0 && is_blank_line(lines[last as usize]) {
		last -= 1;
	}
	if lines.len() as isize - last <= 2 {
		return source.to_string();
	}
	lines[..=last as usize].join("\n")
}

fn is_blank_line(line: &str) -> bool {
	line.chars().all(|ch| ch == ' ' || ch == '\t')
}

/// marked's `stripTrailing`: drop trailing occurrences of `needle` characters.
fn strip_trailing(source: &str, needle: char) -> &str {
	let bytes = source.as_bytes();
	let needle_byte = needle as u8;
	let mut end = bytes.len();
	while end > 0 && bytes[end - 1] == needle_byte {
		end -= 1;
	}
	&source[..end]
}

fn is_unicode_alnum(ch: char) -> bool {
	ch.is_alphabetic() || ch.is_numeric()
}

fn has_unicode_alnum(source: &str) -> bool {
	source.chars().any(is_unicode_alnum)
}

/// marked's `indentCodeCompensation`.
fn indent_code_compensation(raw: &str, text: &str) -> String {
	let first_line = raw.split('\n').next().unwrap_or("");
	let indent: String = first_line.chars().take_while(|ch| *ch == ' ').collect();
	if indent.is_empty() {
		return text.to_string();
	}
	text.split('\n')
		.map(|line| {
			let leading: usize = line.chars().take_while(|ch| *ch == ' ').count();
			if leading >= indent.len() {
				line[indent.len()..].to_string()
			} else {
				line.to_string()
			}
		})
		.collect::<Vec<_>>()
		.join("\n")
}

fn remove_code_indent(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for line in text.split('\n') {
		let mut indent = 0;
		let mut rest = line;
		if line.starts_with('\t') {
			indent = 1;
			rest = &line[1..];
		} else {
			while indent < 4 && rest.starts_with(' ') {
				indent += 1;
				rest = &rest[1..];
			}
		}
		out.push_str(rest);
		out.push('\n');
	}
	if out.ends_with('\n') {
		out.pop();
	}
	out
}

/// marked's `splitCells`.
fn split_cells(row: &str, count: Option<usize>) -> Vec<String> {
	let mut cells: Vec<String> = Vec::new();
	let mut current = String::new();
	let mut escaped_pipe = false;
	let chars: Vec<char> = row.chars().collect();
	let mut index = 0;
	while index < chars.len() {
		let ch = chars[index];
		if ch == '\\' {
			let mut backslashes = 0;
			let mut probe = index;
			while probe < chars.len() && chars[probe] == '\\' {
				backslashes += 1;
				probe += 1;
			}
			if probe < chars.len() && chars[probe] == '|' && backslashes % 2 == 1 {
				current.push('\\');
				current.push('|');
				index = probe + 1;
				escaped_pipe = true;
				continue;
			}
			current.push(ch);
			index += 1;
			continue;
		}
		if ch == '|' && !escaped_pipe {
			cells.push(current);
			current = String::new();
		} else {
			current.push(ch);
		}
		escaped_pipe = false;
		index += 1;
	}
	cells.push(current);
	if cells[0].trim().is_empty() {
		cells.remove(0);
	}
	if cells.last().is_some_and(|cell| cell.trim().is_empty()) {
		cells.pop();
	}
	if let Some(count) = count {
		if cells.len() > count {
			cells.truncate(count);
		}
		while cells.len() < count {
			cells.push(String::new());
		}
	}
	cells.into_iter().map(|cell| cell.trim().replace("\\|", "|")).collect()
}

fn tab_expand(source: &str, start: usize) -> String {
	let mut column = start;
	let mut out = String::new();
	for ch in source.chars() {
		if ch == '\t' {
			let spaces = 4 - (column % 4);
			out.push_str(&" ".repeat(spaces));
			column += spaces;
		} else {
			out.push(ch);
			column += 1;
		}
	}
	out
}

fn first_line(source: &str) -> &str {
	match source.find('\n') {
		Some(index) => &source[..index],
		None => source,
	}
}

fn line_at_least(source: &str, minimum: usize, maximum: usize) -> bool {
	let width = source.chars().take_while(|ch| *ch == ' ').count();
	(width >= minimum) && (width <= maximum)
}

fn strip_up_to(source: &str, count: usize) -> &str {
	let mut offset = 0;
	for (index, byte) in source.char_indices() {
		if index >= count {
			break;
		}
		offset = index + byte.len_utf8();
	}
	&source[offset..]
}

struct Rules {
	newline: Regex,
	code: Regex,
	fences: Regex,
	heading: Regex,
	hr: Regex,
	blockquote: Regex,
	list: Regex,
	html: Regex,
	def: Regex,
	table: Regex,
	lheading: Regex,
	paragraph: Regex,
	text: Regex,
	escape: Regex,
	tag: Regex,
	link: Regex,
	reflink: Regex,
	nolink: Regex,
	em_strong_l_delim: Regex,
	em_strong_r_delim_ast: Regex,
	em_strong_r_delim_und: Regex,
	codespan: Regex,
	br: Regex,
	del: Regex,
	autolink: Regex,
	url: Regex,
	inline_text: Regex,
	punctuation: Regex,
	any_punctuation: Regex,
	block_skip: Regex,
	reflink_search: Regex,
	unicode_alnum: Regex,
	cjk_ast: Regex,
	cjk_ast_gfm: Regex,
	cjk_und: Regex,
	cjk_punct: Regex,
	cjk_test: Regex,
	strict_del: Regex,
	table_delimiter_row: Regex,
	blockquote_start: Regex,
	blockquote_setext_replace: Regex,
	blockquote_setext_replace2: Regex,
	list_is_task: Regex,
	list_replace_task: Regex,
	list_task_checkbox: Regex,
	table_delimiter: Regex,
	table_align_chars: Regex,
	table_row_blank_line: Regex,
	table_align_right: Regex,
	table_align_center: Regex,
	table_align_left: Regex,
	start_a_tag: Regex,
	end_a_tag: Regex,
	start_pre_script_tag: Regex,
	end_pre_script_tag: Regex,
	title_brackets: Regex,
	multiple_space: Regex,
	href_brackets: Regex,
	non_space: Regex,
	blank_line: Regex,
	double_blank_line: Regex,
	list_is_task_body: Regex,
	output_link_replace: Regex,
	backpedal: Regex,
	latex_block_dollar: Regex,
	latex_block_bracket: Regex,
	latex_pending_bracket: Regex,
	latex_pending_dollar: Regex,
	latex_blank_line: Regex,
	latex_block_start: Regex,
}

fn rules() -> &'static Rules {
	static RULES: OnceLock<Rules> = OnceLock::new();
	RULES.get_or_init(|| Rules {
		newline: regex(BLOCK_NEWLINE),
		code: regex(BLOCK_CODE),
		fences: regex(BLOCK_FENCES),
		heading: regex(BLOCK_HEADING),
		hr: regex(BLOCK_HR),
		blockquote: regex(BLOCK_BLOCKQUOTE),
		list: regex(BLOCK_LIST),
		html: regex(BLOCK_HTML),
		def: regex(BLOCK_DEF),
		table: regex(BLOCK_TABLE),
		lheading: regex(BLOCK_LHEADING),
		paragraph: regex(BLOCK_PARAGRAPH),
		text: regex(BLOCK_TEXT),
		escape: regex(INLINE_ESCAPE),
		tag: regex(INLINE_TAG),
		link: regex(INLINE_LINK),
		reflink: regex(INLINE_REFLINK),
		nolink: regex(INLINE_NOLINK),
		em_strong_l_delim: regex(INLINE_EM_STRONG_L_DELIM),
		em_strong_r_delim_ast: regex(INLINE_EM_STRONG_R_DELIM_AST),
		em_strong_r_delim_und: regex(INLINE_EM_STRONG_R_DELIM_UND),
		codespan: regex(INLINE_CODE),
		br: regex(INLINE_BR),
		del: regex(INLINE_DEL),
		autolink: regex(INLINE_AUTOLINK),
		url: regex(INLINE_URL),
		inline_text: regex(INLINE_TEXT),
		punctuation: regex(INLINE_PUNCTUATION),
		any_punctuation: regex(INLINE_ANY_PUNCTUATION),
		block_skip: regex(INLINE_BLOCK_SKIP),
		reflink_search: regex(INLINE_REFLINK_SEARCH),
		unicode_alnum: Regex::new(r"[\p{L}\p{N}]").unwrap(),
		cjk_ast: regex(CJK_AST),
		cjk_ast_gfm: regex(CJK_AST_GFM),
		cjk_und: regex(CJK_UND),
		cjk_punct: regex(CJK_PUNCT),
		cjk_test: regex(CJK_TEST),
		strict_del: Regex::new(r"^(~~)(?=[^\s~])((?:\\.|[^\\])*?(?:\\.|[^\s~\\]))\1(?=[^~]|$)").unwrap(),
		table_delimiter_row: Regex::new(r"^ {0,3}\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$").unwrap(),
		blockquote_start: Regex::new(r"^ {0,3}>").unwrap(),
		blockquote_setext_replace: Regex::new(r"\n {0,3}(\=+|-+) *(?=\n|$)").unwrap(),
		blockquote_setext_replace2: Regex::new(r"(?m)^ {0,3}>[ \t]?").unwrap(),
		list_is_task: Regex::new(r"^\[[ xX]\] +\S").unwrap(),
		list_replace_task: Regex::new(r"^\[[ xX]\] +").unwrap(),
		list_task_checkbox: Regex::new(r"\[[ xX]\]").unwrap(),
		table_delimiter: Regex::new(r"[:|]").unwrap(),
		table_align_chars: Regex::new(r"^\||\| *$").unwrap(),
		table_row_blank_line: Regex::new(r"\n[ \t]*$").unwrap(),
		table_align_right: Regex::new(r"^ *-+: *$").unwrap(),
		table_align_center: Regex::new(r"^ *:-+: *$").unwrap(),
		table_align_left: Regex::new(r"^ *:-+ *$").unwrap(),
		start_a_tag: Regex::new(r"(?i)^<a ").unwrap(),
		end_a_tag: Regex::new(r"(?i)^</a>").unwrap(),
		start_pre_script_tag: Regex::new(r"(?i)^<(pre|code|kbd|script)(\s|>)").unwrap(),
		end_pre_script_tag: Regex::new(r"(?i)^</(pre|code|kbd|script)(\s|>)").unwrap(),
		title_brackets: Regex::new(r"^<(.*)>$").unwrap(),
		multiple_space: Regex::new(r"\s+").unwrap(),
		href_brackets: Regex::new(r"^<(.*)>$").unwrap(),
		non_space: Regex::new(r"\S").unwrap(),
		blank_line: Regex::new(r"^[ \t]*$").unwrap(),
		double_blank_line: Regex::new(r"\n[ \t]*\n[ \t]*$").unwrap(),
		list_is_task_body: Regex::new(r"\[[ xX]\]").unwrap(),
		output_link_replace: Regex::new(r"\\([\[\]])").unwrap(),
		backpedal: regex(INLINE__BACKPEDAL),
		latex_block_dollar: Regex::new("^ {0,3}\\$\\$[ \\t]*(?:\\n)?((?s:.)*?)\\$\\$[ \\t]*(?:\\n|$)").unwrap(),
		latex_block_bracket: Regex::new("^ {0,3}\\\\\\[[ \\t]*(?:\\n)?((?s:.)*?)\\\\\\][ \\t]*(?:\\n|$)").unwrap(),
		latex_pending_bracket: Regex::new("^ {0,3}\\\\\\[[ \\t]*(?:\\n)?((?s:.)*)$").unwrap(),
		latex_pending_dollar: Regex::new("^ {0,3}\\$\\$[ \\t]*(?:\\n)?((?s:.)*)$").unwrap(),
		latex_blank_line: Regex::new("\\n[ \\t]*\\n").unwrap(),
		latex_block_start: Regex::new("(?:^|\\n) {0,3}(?:\\$\\$|\\\\\\[)").unwrap(),
	})
}

fn next_bullet_regex(indent: usize) -> &'static Regex {
	static CACHE: [OnceLock<Regex>; 4] = [const { OnceLock::new() }; 4];
	let indent = indent.min(3);
	CACHE[indent].get_or_init(|| {
		Regex::new(&format!(
			r"^ {{0,{indent}}}(?:[*+-]|\d{{1,9}}[.)])((?:[ \t][^\n]*)?(?:\n|$))"
		))
		.unwrap()
	})
}

fn hr_regex(indent: usize) -> &'static Regex {
	static CACHE: [OnceLock<Regex>; 4] = [const { OnceLock::new() }; 4];
	let indent = indent.min(3);
	CACHE[indent].get_or_init(|| {
		Regex::new(&format!(
			r"^ {{0,{indent}}}((?:-[\t ]*){{3,}}|(?:_[ \t]*){{3,}}|(?:\*[ \t]*){{3,}})(?:\n+|$)"
		))
		.unwrap()
	})
}

/// Parse a fenced code block without backtracking (equivalent to marked's BLOCK_FENCES regex).
fn parse_fenced_block(src: &str) -> Option<(String, String, String)> {
	let bytes = src.as_bytes();
	let mut index = 0;
	while index < bytes.len() && index < 3 && bytes[index] == b' ' {
		index += 1;
	}
	let marker = *bytes.get(index)?;
	if marker != b'`' && marker != b'~' {
		return None;
	}
	let run_start = index;
	while index < bytes.len() && bytes[index] == marker {
		index += 1;
	}
	let run_len = index - run_start;
	if run_len < 3 {
		return None;
	}
	let open_line_end = bytes[index..]
		.iter()
		.position(|byte| *byte == b'\n')
		.map_or(bytes.len(), |offset| index + offset);
	let info = &src[index..open_line_end];
	if marker == b'`' && info.contains('`') {
		return None;
	}
	let body_start = if open_line_end < bytes.len() {
		open_line_end + 1
	} else {
		open_line_end
	};
	let marker_run = src[run_start..run_start + run_len].as_bytes();
	let mut line_start = body_start;
	while line_start <= bytes.len() {
		let line_end = bytes[line_start..]
			.iter()
			.position(|byte| *byte == b'\n')
			.map_or(bytes.len(), |offset| line_start + offset);
		let mut cursor = line_start;
		let mut spaces = 0;
		while cursor < line_end && spaces < 4 && bytes[cursor] == b' ' {
			cursor += 1;
			spaces += 1;
		}
		if spaces <= 3 && bytes[cursor..line_end].starts_with(marker_run) {
			let mut after_run = cursor + run_len;
			while after_run < line_end && (bytes[after_run] == b'`' || bytes[after_run] == b'~') {
				after_run += 1;
			}
			while after_run < line_end && bytes[after_run] == b' ' {
				after_run += 1;
			}
			if after_run == line_end {
				let body_end = if line_start > body_start && bytes[line_start - 1] == b'\n' {
					line_start - 1
				} else {
					body_start
				};
				return Some((
					src[..line_end].to_string(),
					info.to_string(),
					src[body_start..body_end].to_string(),
				));
			}
		}
		if line_end >= bytes.len() {
			break;
		}
		line_start = line_end + 1;
	}
	let mut body_end = bytes.len();
	if body_end > body_start && bytes[body_end - 1] == b'\n' {
		body_end -= 1;
	}
	Some((src.to_string(), info.to_string(), src[body_start..body_end].to_string()))
}

fn fences_begin_regex(indent: usize) -> &'static Regex {
	static CACHE: [OnceLock<Regex>; 4] = [const { OnceLock::new() }; 4];
	let indent = indent.min(3);
	CACHE[indent].get_or_init(|| Regex::new(&format!(r"^ {{0,{indent}}}(?:```|~~~)")).unwrap())
}

fn heading_begin_regex(indent: usize) -> &'static Regex {
	static CACHE: [OnceLock<Regex>; 4] = [const { OnceLock::new() }; 4];
	let indent = indent.min(3);
	CACHE[indent].get_or_init(|| Regex::new(&format!(r"^ {{0,{indent}}}#")).unwrap())
}

fn html_begin_regex(indent: usize) -> &'static Regex {
	static CACHE: [OnceLock<Regex>; 4] = [const { OnceLock::new() }; 4];
	let indent = indent.min(3);
	CACHE[indent].get_or_init(|| Regex::new(&format!(r"(?i)^ {{0,{indent}}}<(?:[a-z].*>|!--)")).unwrap())
}

fn blockquote_begin_regex(indent: usize) -> &'static Regex {
	static CACHE: [OnceLock<Regex>; 4] = [const { OnceLock::new() }; 4];
	let indent = indent.min(3);
	CACHE[indent].get_or_init(|| Regex::new(&format!(r"^ {{0,{indent}}}>")).unwrap())
}

fn list_item_regex(marker: &str) -> &'static Regex {
	static CACHE: [OnceLock<Regex>; 5] = [const { OnceLock::new() }; 5];
	let index = match marker {
		r"\*" => 0,
		r"\+" => 1,
		r"\-" => 2,
		r"\d{1,9}\." => 3,
		r"\d{1,9}\)" => 4,
		_ => panic!("unexpected list marker {marker}"),
	};
	CACHE[index].get_or_init(|| Regex::new(&format!(r"^( {{0,3}}{marker})((?:[ \t][^\n]*)?(?:\n|$))")).unwrap())
}

fn panic_free<T>(value: Option<T>) -> Option<T> {
	value
}

pub struct Lexer {
	pub links: HashMap<String, LinkDef>,
	in_link: bool,
	in_raw_block: bool,
	link_emitted: bool,
	top: bool,
}

impl Default for Lexer {
	fn default() -> Self {
		Self::new()
	}
}

impl Lexer {
	pub fn new() -> Self {
		Self {
			links: HashMap::new(),
			in_link: false,
			in_raw_block: false,
			link_emitted: false,
			top: true,
		}
	}

	fn space(&self, src: &str) -> Option<Token> {
		let caps = captures(&rules().newline, src)?;
		let raw = &caps[0];
		if raw.is_empty() {
			return None;
		}
		Some(Token::Space { raw: raw.to_string() })
	}

	fn code(&self, src: &str) -> Option<Token> {
		if !starts_indented_code(src) {
			return None;
		}
		let caps = captures(&rules().code, src)?;
		let raw = trim_end_blank_lines(&caps[0]);
		let text = remove_code_indent(&raw);
		Some(Token::Code {
			raw,
			text,
			lang: None,
			indented: true,
		})
	}

	fn fences(&self, src: &str) -> Option<Token> {
		let (raw, info, body) = parse_fenced_block(src)?;
		let text = indent_code_compensation(&raw, &body);
		let lang = info.trim();
		let lang = rules().any_punctuation.replace_all(lang, "$1").into_owned();
		Some(Token::Code {
			raw,
			text,
			lang: Some(lang),
			indented: false,
		})
	}

	fn heading(&self, src: &str) -> Option<Token> {
		if !first_line_indented_byte(src, b'#') {
			return None;
		}
		let caps = captures(&rules().heading, src)?;
		let mut text = group(&caps, 2).unwrap_or("").trim().to_string();
		if text.ends_with('#') {
			let stripped = strip_trailing(&text, '#').to_string();
			if stripped.trim().is_empty() || stripped.ends_with(' ') {
				text = stripped.trim().to_string();
			}
		}
		let depth = group(&caps, 1).unwrap_or("").len();
		Some(Token::Heading {
			raw: strip_trailing(&caps[0], '\n').to_string(),
			depth,
			text,
			tokens: Vec::new(),
		})
	}

	fn hr(&self, src: &str) -> Option<Token> {
		let bytes = src.as_bytes();
		let mut index = 0;
		while index < 3 && bytes.get(index) == Some(&b' ') {
			index += 1;
		}
		if !matches!(bytes.get(index), Some(b'-' | b'_' | b'*')) {
			return None;
		}
		let caps = captures(&rules().hr, src)?;
		Some(Token::Hr {
			raw: strip_trailing(&caps[0], '\n').to_string(),
		})
	}

	fn blockquote(&mut self, src: &str) -> Option<Token> {
		let bytes = src.as_bytes();
		let mut index = 0;
		while index < 3 && bytes.get(index) == Some(&b' ') {
			index += 1;
		}
		if bytes.get(index) != Some(&b'>') {
			return None;
		}
		let caps = captures(&rules().blockquote, src)?;
		let mut lines: Vec<String> = strip_trailing(&caps[0], '\n')
			.split('\n')
			.map(|line| line.to_string())
			.collect();
		let mut raw = String::new();
		let mut text = String::new();
		let mut tokens: Vec<Token> = Vec::new();
		while !lines.is_empty() {
			let mut any = false;
			let mut chunk: Vec<String> = Vec::new();
			let mut consumed = 0;
			for (index, line) in lines.iter().enumerate() {
				consumed = index + 1;
				if rules().blockquote_start.is_match(line).unwrap_or(false) {
					chunk.push(line.clone());
					any = true;
				} else if !any {
					chunk.push(line.clone());
				} else {
					consumed = index;
					break;
				}
			}
			lines = lines[consumed.min(lines.len())..].to_vec();
			let paragraph = chunk.join("\n");
			let content = rules()
				.blockquote_setext_replace2
				.replace_all(
					&rules().blockquote_setext_replace.replace_all(&paragraph, "\n    $1"),
					"",
				)
				.into_owned();
			raw = if raw.is_empty() {
				paragraph.clone()
			} else {
				format!("{raw}\n{paragraph}")
			};
			text = if text.is_empty() {
				content.clone()
			} else {
				format!("{text}\n{content}")
			};
			let top = self.top;
			self.top = true;
			self.block_tokens(&content, &mut tokens, true);
			self.top = top;
			if lines.is_empty() {
				break;
			}
			match tokens.last() {
				Some(Token::Code { .. }) => break,
				Some(Token::Blockquote { .. }) => {
					let previous_raw = tokens.last().map(|token| token.raw().to_string()).unwrap_or_default();
					let previous_text_len = tokens
						.last()
						.and_then(|token| token.text())
						.map(|text| text.len())
						.unwrap_or(0);
					let rest = lines.join("\n");
					let source = format!(
						"{previous_raw}\n{}",
						rules().blockquote_setext_replace2.replace_all(&rest, "")
					);
					let nested = self.blockquote(&source)?;
					let nested_text = nested.text().unwrap_or("").to_string();
					tokens.pop();
					tokens.push(nested);
					raw = format!("{raw}\n{rest}");
					text = format!("{}{nested_text}", &text[..text.len().saturating_sub(previous_text_len)]);
					break;
				}
				Some(Token::List { .. }) => {
					let previous = tokens.pop().expect("list token");
					let previous_raw = previous.raw().to_string();
					let rest = lines.join("\n");
					let source = format!("{previous_raw}\n{rest}");
					let list = self.list(&source)?;
					let list_raw = list.raw().to_string();
					raw = format!("{}{list_raw}", &raw[..raw.len().saturating_sub(previous_raw.len())]);
					text = format!("{}{list_raw}", &text[..text.len().saturating_sub(previous_raw.len())]);
					tokens.push(list);
					lines = source[list_raw.len().min(source.len())..]
						.split('\n')
						.map(|line| line.to_string())
						.collect();
					if lines.first().is_some_and(|line| line.is_empty()) {
						lines.remove(0);
					}
					continue;
				}
				_ => {}
			}
		}
		Some(Token::Blockquote { raw, text, tokens })
	}

	fn list(&mut self, src: &str) -> Option<Token> {
		if !first_line_indented_list_marker(src) {
			return None;
		}
		let caps = captures(&rules().list, src)?;
		let marker = group(&caps, 1)?.trim().to_string();
		let ordered = marker.len() > 1;
		let start = if ordered {
			marker[..marker.len() - 1].parse::<usize>().ok()?
		} else {
			1
		};
		let pattern = if ordered {
			format!(r"\d{{1,9}}\{}", marker.chars().last()?)
		} else {
			format!(r"\{}", marker)
		};
		let item_re = list_item_regex(&pattern);
		let mut remaining = src.to_string();
		let mut loose = false;
		let mut seen_double_blank = false;
		let mut items: Vec<ListItem> = Vec::new();
		let mut list_raw = String::new();
		while !remaining.is_empty() {
			let (mut raw, bullet_indent, content) = match captures(&item_re, &remaining) {
				Some(item) => {
					let raw = item[0].to_string();
					let bullet_indent = group(&item, 1).unwrap_or("").len();
					let content = group(&item, 2).unwrap_or("").to_string();
					(raw, bullet_indent, content)
				}
				None => break,
			};
			if rules().hr.is_match(&remaining).unwrap_or(false) {
				break;
			}
			remaining = remaining[raw.len().min(remaining.len())..].to_string();
			let mut line = tab_expand(first_line(&content), bullet_indent);
			let mut current = first_line(&remaining).to_string();
			let mut empty_first = line.trim().is_empty();
			let gap;
			let mut text = String::new();
			if empty_first {
				gap = bullet_indent + 1;
			} else {
				let non_space = char_index_of_non_space(&line);
				let skip = if non_space > 4 { 1 } else { non_space };
				text = char_slice_from(&line, skip).to_string();
				gap = skip + bullet_indent;
			}
			let mut blank_start = false;
			if empty_first && rules().blank_line.is_match(&current).unwrap_or(false) {
				raw.push_str(&current);
				raw.push('\n');
				remaining = remaining[(current.len() + 1).min(remaining.len())..].to_string();
				blank_start = true;
			}
			if !blank_start {
				let level = gap.saturating_sub(1).min(3);
				let next_bullet = next_bullet_regex(level);
				let hr_rule = hr_regex(level);
				let fences_begin = fences_begin_regex(level);
				let heading_begin = heading_begin_regex(level);
				let html_begin = html_begin_regex(level);
				let blockquote_begin = blockquote_begin_regex(level);
				while !remaining.is_empty() {
					let raw_line = first_line(&remaining).to_string();
					let expanded = raw_line.replace('\t', "    ");
					if fences_begin.is_match(&expanded).unwrap_or(false)
						|| heading_begin.is_match(&expanded).unwrap_or(false)
						|| html_begin.is_match(&expanded).unwrap_or(false)
						|| blockquote_begin.is_match(&expanded).unwrap_or(false)
						|| next_bullet.is_match(&expanded).unwrap_or(false)
						|| hr_rule.is_match(&expanded).unwrap_or(false)
					{
						break;
					}
					if char_index_of_non_space(&expanded) >= gap || raw_line.trim().is_empty() {
						text.push('\n');
						text.push_str(char_slice_from(&expanded, gap));
					} else {
						let expanded_line = line.replace('\t', "    ");
						if empty_first
							|| char_index_of_non_space(&expanded_line) >= 4
							|| fences_begin.is_match(&line).unwrap_or(false)
							|| heading_begin.is_match(&line).unwrap_or(false)
							|| hr_rule.is_match(&line).unwrap_or(false)
						{
							break;
						}
						text.push('\n');
						text.push_str(&raw_line);
					}
					empty_first = raw_line.trim().is_empty();
					raw.push_str(&raw_line);
					raw.push('\n');
					remaining = remaining[(raw_line.len() + 1).min(remaining.len())..].to_string();
					line = char_slice_from(&expanded, gap).to_string();
					current = raw_line;
				}
			}
			if !loose {
				if seen_double_blank {
					loose = true;
				} else if rules().double_blank_line.is_match(&raw).unwrap_or(false) {
					seen_double_blank = true;
				}
			}
			let task = rules().list_is_task.is_match(&text).unwrap_or(false);
			items.push(ListItem {
				raw: raw.clone(),
				task,
				checked: None,
				loose: false,
				text,
				tokens: Vec::new(),
			});
			list_raw.push_str(&raw);
		}
		if let Some(last) = items.last_mut() {
			last.raw = last.raw.trim_end().to_string();
			last.text = last.text.trim_end().to_string();
		} else {
			return None;
		}
		let list_raw = list_raw.trim_end().to_string();
		for item in items.iter_mut() {
			self.top = false;
			let mut tokens = Vec::new();
			self.block_tokens(&item.text, &mut tokens, false);
			item.tokens = tokens;
			if !loose {
				let spaces: Vec<&Token> = item
					.tokens
					.iter()
					.filter(|token| matches!(token, Token::Space { .. }))
					.collect();
				loose = !spaces.is_empty() && spaces.iter().any(|token| token.raw().matches('\n').count() >= 2);
			}
		}
		let replace_task = rules().list_replace_task.clone();
		let checkbox_rule = rules().list_task_checkbox.clone();
		for item in items.iter_mut() {
			let first_is_text_block = matches!(
				item.tokens.first(),
				Some(Token::Text { .. }) | Some(Token::Paragraph { .. })
			);
			if item.task && first_is_text_block {
				item.text = replace_task.replace(&item.text, "").into_owned();
				if let Some(first) = item.tokens.first_mut() {
					let stripped_raw = replace_task.replace(first.raw(), "").into_owned();
					let stripped_text = first.text().map(|text| replace_task.replace(text, "").into_owned());
					first.set_raw(stripped_raw);
					match first {
						Token::Paragraph { text, .. } | Token::Text { text, .. } => {
							if let Some(value) = stripped_text {
								*text = value;
							}
						}
						_ => {}
					}
				}
				if let Some(found) = checkbox_rule.find(&item.raw).ok().flatten() {
					let matched = found.as_str().to_string();
					let checked = matched != "[ ]";
					let checkbox = Token::Checkbox {
						raw: format!("{matched} "),
						checked,
					};
					item.checked = Some(checked);
					if loose {
						match item.tokens.first_mut() {
							Some(Token::Paragraph { tokens, .. } | Token::Text { tokens, .. }) => {
								tokens.insert(0, checkbox);
							}
							_ => {
								let prefix = format!("{matched} ");
								item.tokens.insert(
									0,
									Token::Paragraph {
										text: prefix.clone(),
										raw: prefix,
										tokens: vec![checkbox],
									},
								);
							}
						}
					} else {
						item.tokens.insert(0, checkbox);
					}
				}
			} else if item.task {
				item.task = false;
			}
		}
		if loose {
			for item in items.iter_mut() {
				item.loose = true;
				for token in item.tokens.iter_mut() {
					if let Token::Text { raw, text, tokens } = token {
						*token = Token::Paragraph {
							raw: std::mem::take(raw),
							text: std::mem::take(text),
							tokens: std::mem::take(tokens),
						};
					}
				}
			}
		}
		Some(Token::List {
			raw: list_raw,
			ordered,
			start,
			loose,
			items,
		})
	}

	fn html(&self, src: &str) -> Option<Token> {
		if !first_line_indented_byte(src, b'<') {
			return None;
		}
		let caps = captures(&rules().html, src)?;
		let raw = trim_end_blank_lines(&caps[0]);
		let pre = matches!(group(&caps, 1), Some("pre" | "script" | "style" | "textarea"));
		Some(Token::Html {
			text: raw.clone(),
			raw,
			block: true,
			pre,
			in_link: false,
			in_raw_block: false,
		})
	}

	fn def(&self, src: &str) -> Option<Token> {
		if !first_line_indented_byte(src, b'[') {
			return None;
		}
		let caps = captures(&rules().def, src)?;
		let tag = rules()
			.multiple_space
			.replace_all(&group(&caps, 1)?.to_lowercase(), " ")
			.into_owned();
		let href = match group(&caps, 2) {
			Some(raw) => {
				let unbracketed = rules().href_brackets.replace(raw, "$1").into_owned();
				rules().any_punctuation.replace_all(&unbracketed, "$1").into_owned()
			}
			None => String::new(),
		};
		let title = group(&caps, 3).map(|raw| {
			let inner = if raw.len() >= 2 {
				raw[1..raw.len() - 1].to_string()
			} else {
				String::new()
			};
			rules().any_punctuation.replace_all(&inner, "$1").into_owned()
		});
		Some(Token::Def {
			raw: strip_trailing(&caps[0], '\n').to_string(),
			tag,
			href,
			title,
		})
	}

	fn table(&self, src: &str) -> Option<Token> {
		let Some(newline) = src.find('\n') else {
			return None;
		};
		let second_line = src[newline + 1..].split('\n').next().unwrap_or("");
		if !second_line.contains('-') {
			return None;
		}
		let caps = captures(&rules().table, src)?;
		let header_cells = split_cells(group(&caps, 1)?, None);
		let delimiter = group(&caps, 2)?;
		if !rules().table_delimiter.is_match(delimiter).unwrap_or(false) {
			return None;
		}
		let align_cells: Vec<String> = rules()
			.table_align_chars
			.replace_all(delimiter, "")
			.split('|')
			.map(|cell| cell.to_string())
			.collect();
		let row_source = group(&caps, 3).unwrap_or("");
		let rows: Vec<String> = if !row_source.trim().is_empty() {
			rules()
				.table_row_blank_line
				.replace_all(row_source, "")
				.split('\n')
				.filter(|line| !line.is_empty())
				.map(|line| line.to_string())
				.collect()
		} else {
			Vec::new()
		};
		if header_cells.len() != align_cells.len() {
			return None;
		}
		let mut align = Vec::new();
		for cell in &align_cells {
			align.push(if rules().table_align_right.is_match(cell).unwrap_or(false) {
				Align::Right
			} else if rules().table_align_center.is_match(cell).unwrap_or(false) {
				Align::Center
			} else if rules().table_align_left.is_match(cell).unwrap_or(false) {
				Align::Left
			} else {
				Align::None
			});
		}
		let header: Vec<TableCell> = header_cells
			.iter()
			.enumerate()
			.map(|(index, cell)| TableCell {
				text: cell.clone(),
				tokens: Vec::new(),
				header: true,
				align: align[index],
			})
			.collect();
		let column_count = header.len();
		let rows: Vec<Vec<TableCell>> = rows
			.iter()
			.map(|row| {
				split_cells(row, Some(column_count))
					.into_iter()
					.enumerate()
					.map(|(index, cell)| TableCell {
						text: cell,
						tokens: Vec::new(),
						header: false,
						align: align[index],
					})
					.collect()
			})
			.collect();
		Some(Token::Table {
			raw: strip_trailing(&caps[0], '\n').to_string(),
			header,
			align,
			rows,
		})
	}

	fn lheading(&self, src: &str) -> Option<Token> {
		if !has_setext_line(src) {
			return None;
		}
		let caps = captures(&rules().lheading, src)?;
		let text = group(&caps, 1)?.trim().to_string();
		let depth = if group(&caps, 2)?.starts_with('=') { 1 } else { 2 };
		Some(Token::Heading {
			raw: strip_trailing(&caps[0], '\n').to_string(),
			depth,
			text,
			tokens: Vec::new(),
		})
	}

	fn paragraph(&self, src: &str) -> Option<Token> {
		let caps = captures(&rules().paragraph, src)?;
		let mut text = group(&caps, 1)?.to_string();
		if text.ends_with('\n') {
			text.pop();
		}
		Some(Token::Paragraph {
			raw: caps[0].to_string(),
			text,
			tokens: Vec::new(),
		})
	}

	fn text(&self, src: &str) -> Option<Token> {
		let caps = captures(&rules().text, src)?;
		Some(Token::Text {
			raw: caps[0].to_string(),
			text: caps[0].to_string(),
			tokens: Vec::new(),
		})
	}

	fn block_tokens(&mut self, source: &str, tokens: &mut Vec<Token>, in_paragraph: bool) {
		let mut src = source.to_string();
		let mut merge = in_paragraph;
		let mut minimum = usize::MAX;
		while !src.is_empty() {
			if src.len() < minimum {
				minimum = src.len();
			} else {
				break;
			}
			if let Some((token, consumed)) = self.latex_block(&src) {
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.space(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				if consumed == 1 && !tokens.is_empty() {
					let raw = format!("{}\n", tokens.last().map(|last| last.raw()).unwrap_or(""));
					tokens.last_mut().expect("not empty").set_raw(raw);
				} else {
					tokens.push(token);
				}
				continue;
			}
			if let Some(token) = self.code(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				if last_block_is_text(tokens) {
					let raw = token.raw().to_string();
					let text = token.text().unwrap_or("").to_string();
					append_block(tokens, &raw, &text);
				} else {
					tokens.push(token);
				}
				continue;
			}
			if let Some(token) = self.fences(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.heading(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.hr(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.blockquote(&src) {
				let consumed = token.raw().len();
				if consumed == 0 {
					break;
				}
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.list(&src) {
				let consumed = token.raw().len();
				if consumed == 0 {
					tokens.push(token);
					break;
				}
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.html(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.def(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				let (tag, href, title) = match &token {
					Token::Def { tag, href, title, .. } => (tag.clone(), href.clone(), title.clone()),
					_ => (String::new(), String::new(), None),
				};
				if last_block_is_text(tokens) {
					let raw = token.raw().to_string();
					append_block(tokens, &raw, &raw);
				} else if !self.links.contains_key(&tag) {
					self.links.insert(tag, LinkDef { href, title });
					tokens.push(token);
				}
				continue;
			}
			if let Some(token) = self.table(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			if let Some(token) = self.lheading(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				tokens.push(token);
				continue;
			}
			let mut paragraph_src = src.clone();
			let tail = char_slice_from(&src, 1);
			if let Some(start) = self.latex_block_start(tail) {
				paragraph_src = src.chars().take(start + 1).collect();
			}
			if self.top {
				if let Some(token) = self.paragraph(&paragraph_src) {
					if merge && matches!(tokens.last(), Some(Token::Paragraph { .. })) {
						let raw = token.raw().to_string();
						let text = token.text().unwrap_or("").to_string();
						append_block(tokens, &raw, &text);
					} else {
						tokens.push(token.clone());
					}
					merge = paragraph_src.len() != src.len();
					src = src[token.raw().len().min(src.len())..].to_string();
					continue;
				}
			}
			if let Some(token) = self.text(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				if matches!(tokens.last(), Some(Token::Text { .. })) {
					let raw = token.raw().to_string();
					let text = token.text().unwrap_or("").to_string();
					append_block(tokens, &raw, &text);
				} else {
					tokens.push(token);
				}
				continue;
			}
			break;
		}
		self.top = true;
	}

	fn inline_pass(&mut self, tokens: &mut [Token]) {
		for token in tokens.iter_mut() {
			match token {
				Token::List { items, .. } => {
					for item in items.iter_mut() {
						self.inline_pass(&mut item.tokens);
					}
				}
				Token::Table { header, rows, .. } => {
					for cell in header.iter_mut() {
						let text = cell.text.clone();
						self.inline_tokens(&text, &mut cell.tokens);
					}
					for row in rows.iter_mut() {
						for cell in row.iter_mut() {
							let text = cell.text.clone();
							self.inline_tokens(&text, &mut cell.tokens);
						}
					}
				}
				Token::Blockquote { tokens: children, .. } => self.inline_pass(children),
				Token::Heading {
					text, tokens: children, ..
				}
				| Token::Paragraph {
					text, tokens: children, ..
				}
				| Token::Text {
					text, tokens: children, ..
				} => {
					let source = text.clone();
					self.inline_tokens(&source, children);
				}
				_ => {}
			}
		}
	}
}

fn last_block_is_text(tokens: &[Token]) -> bool {
	matches!(tokens.last(), Some(Token::Paragraph { .. }) | Some(Token::Text { .. }))
}

fn append_block(tokens: &mut Vec<Token>, raw: &str, text: &str) {
	if let Some(last) = tokens.last_mut() {
		let separator = if last.raw().ends_with('\n') { "" } else { "\n" };
		let value = format!("{}{separator}{raw}", last.raw());
		last.set_raw(value);
		match last {
			Token::Paragraph { text: inner, .. } | Token::Text { text: inner, .. } => {
				inner.push('\n');
				inner.push_str(text);
			}
			_ => {}
		}
	}
}

fn char_index_of_non_space(source: &str) -> usize {
	source
		.char_indices()
		.find(|(_, ch)| !ch.is_whitespace())
		.map(|(index, _)| source[..index].chars().count())
		.unwrap_or_else(|| source.chars().count())
}

fn char_slice_from(source: &str, count: usize) -> &str {
	match source.char_indices().nth(count) {
		Some((index, _)) => &source[index..],
		None => "",
	}
}

pub struct Lexed {
	pub tokens: Vec<Token>,
	pub links: HashMap<String, LinkDef>,
}

pub fn lex(source: &str) -> Lexed {
	let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
	let mut lexer = Lexer::new();
	let mut tokens: Vec<Token> = Vec::new();
	lexer.block_tokens(&normalized, &mut tokens, false);
	lexer.inline_pass(&mut tokens);
	Lexed {
		tokens,
		links: lexer.links,
	}
}

fn is_escaped(source: &[char], index: usize) -> bool {
	let mut backslashes = 0;
	let mut position = index;
	while position > 0 {
		position -= 1;
		if source[position] == '\\' {
			backslashes += 1;
		} else {
			break;
		}
	}
	backslashes % 2 == 1
}

fn find_closing_delimiter(source: &[char], closing: &[char], start: usize) -> Option<usize> {
	let mut index = start;
	while index + closing.len() <= source.len() {
		if source[index..index + closing.len()] == *closing && !is_escaped(source, index) {
			return Some(index);
		}
		index += 1;
	}
	None
}

fn chars_of(source: &str) -> Vec<char> {
	source.chars().collect()
}

fn looks_like_pending_dollar_math(source: &str) -> bool {
	let has_command = source
		.chars()
		.collect::<Vec<_>>()
		.windows(2)
		.any(|pair| pair[0] == '\\' && pair[1].is_ascii_alphabetic());
	if has_command {
		return true;
	}
	source.chars().any(|ch| {
		matches!(
			ch,
			'_' | '^'
				| '=' | '+' | '*'
				| '/' | '<' | '>'
				| '(' | ')' | '['
				| ']' | '|' | '±'
				| '≤' | '≥' | '≠'
				| '≈' | '∈' | '→'
				| '⇒' | '∞' | '∫'
				| '∑' | '√' | '-'
		)
	})
}

fn starts_with_dollar_space(source: &str) -> bool {
	let mut chars = source.chars();
	chars.next() == Some('$') && chars.next().is_some_and(|ch| ch.is_whitespace())
}

fn is_currency_identifier_before(source: &str) -> bool {
	fn is_ident(source: &str) -> bool {
		let mut chars = source.chars();
		match chars.next() {
			Some(first) if first.is_ascii_uppercase() || first == '_' => {}
			_ => return false,
		}
		let rest: Vec<char> = chars.collect();
		if let Some(position) = rest
			.iter()
			.position(|ch| !(ch.is_ascii_uppercase() || ch.is_ascii_digit() || *ch == '_'))
		{
			if position + 1 != rest.len() {
				return false;
			}
			let trailing = rest[position];
			return !trailing.is_alphanumeric() && !trailing.is_whitespace() && trailing != '_';
		}
		true
	}
	is_ident(source)
}

fn starts_with_identifier(source: &str) -> bool {
	let mut chars = source.chars();
	match chars.next() {
		Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
		_ => return false,
	}
	chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn tokenize_inline_latex(source: &str) -> Option<Token> {
	let (opening, closing) = if source.starts_with("$$") {
		("$$", "$$")
	} else if source.starts_with("\\(") {
		("\\(", "\\)")
	} else if source.starts_with("\\[") {
		("\\[", "\\]")
	} else if source.starts_with('$') && !starts_with_dollar_space(source) {
		("$", "$")
	} else {
		return None;
	};
	let source_chars = chars_of(source);
	let opening_chars = chars_of(opening);
	let closing_chars = chars_of(closing);
	let closing_index = find_closing_delimiter(&source_chars, &closing_chars, opening_chars.len());
	if let Some(index) = closing_index {
		if opening == "$" {
			let inner: String = source_chars[opening_chars.len()..index].iter().collect();
			let after: String = source_chars[index + closing_chars.len()..].iter().collect();
			if inner.ends_with(|ch: char| ch.is_whitespace())
				|| after.starts_with(|ch: char| ch.is_ascii_digit())
				|| (is_currency_identifier_before(&inner) && starts_with_identifier(&after))
				|| inner.contains('`')
			{
				return None;
			}
		}
	}
	if closing_index.is_none() {
		let pending_source: String = source_chars[opening_chars.len()..].iter().collect();
		let pending = opening.starts_with('\\')
			|| (!pending_source.starts_with(|ch: char| ch.is_ascii_digit())
				&& !pending_source.contains('\n')
				&& looks_like_pending_dollar_math(&pending_source));
		if pending {
			return Some(Token::Latex {
				raw: source.to_string(),
				text: pending_source,
				pending: true,
			});
		}
		return None;
	}
	let index = closing_index?;
	let text: String = source_chars[opening_chars.len()..index].iter().collect();
	if text.is_empty() || text.contains('\n') {
		return None;
	}
	let raw: String = source_chars[..index + closing_chars.len()].iter().collect();
	Some(Token::Latex {
		raw,
		text,
		pending: false,
	})
}

fn contains_table_start(source: &str) -> bool {
	let lines: Vec<&str> = source.split('\n').collect();
	for index in 0..lines.len().saturating_sub(1) {
		let delimiter = lines[index + 1];
		if (delimiter.contains('|') || lines[index].contains('|'))
			&& rules().table_delimiter_row.is_match(delimiter).unwrap_or(false)
		{
			return true;
		}
	}
	false
}

fn tokenize_block_latex(source: &str) -> Option<Token> {
	let dollar = rules().latex_block_dollar.captures(source).ok().flatten();
	if let Some(caps) = dollar {
		if let Some(inner) = caps.get(1) {
			if !inner.as_str().is_empty() && !contains_table_start(inner.as_str()) {
				return Some(Token::LatexBlock {
					raw: caps[0].to_string(),
					text: inner.as_str().trim().to_string(),
					pending: false,
				});
			}
		}
	}
	let bracket = rules().latex_block_bracket.captures(source).ok().flatten();
	if let Some(caps) = bracket {
		if let Some(inner) = caps.get(1) {
			if !inner.as_str().is_empty() && !contains_table_start(inner.as_str()) {
				return Some(Token::LatexBlock {
					raw: caps[0].to_string(),
					text: inner.as_str().trim().to_string(),
					pending: false,
				});
			}
		}
	}
	let pending_bracket = rules().latex_pending_bracket.captures(source).ok().flatten();
	if let Some(caps) = pending_bracket {
		if let Some(inner) = caps.get(1) {
			if !inner.as_str().is_empty() && !contains_table_start(inner.as_str()) {
				return Some(Token::LatexBlock {
					raw: caps[0].to_string(),
					text: inner.as_str().to_string(),
					pending: true,
				});
			}
		}
	}
	let pending_dollar = rules().latex_pending_dollar.captures(source).ok().flatten();
	if let Some(caps) = pending_dollar {
		if let Some(inner) = caps.get(1) {
			if !inner.as_str().is_empty()
				&& looks_like_pending_dollar_math(inner.as_str())
				&& !contains_table_start(inner.as_str())
			{
				return Some(Token::LatexBlock {
					raw: caps[0].to_string(),
					text: inner.as_str().to_string(),
					pending: true,
				});
			}
		}
	}
	None
}

fn replace_block_skip(re: &Regex, source: &str) -> String {
	let mut out = String::new();
	let mut cursor = 0;
	for caps in re.captures_iter(source).flatten() {
		let matched = caps.get(0).unwrap();
		let start = matched.start();
		let end = matched.end();
		if start < cursor {
			continue;
		}
		out.push_str(&source[cursor..start]);
		let length = source[start..end].chars().count();
		let prefix = caps.get(2).map(|group| group.as_str().chars().count()).unwrap_or(0);
		let text: String = source[start..end].chars().take(prefix).collect();
		out.push_str(&text);
		out.push('[');
		out.push_str(&"a".repeat(length.saturating_sub(prefix + 2)));
		out.push(']');
		cursor = end;
	}
	out.push_str(&source[cursor..]);
	out
}

fn replace_any_punctuation(source: &str) -> String {
	let re = &rules().any_punctuation;
	let mut out = String::new();
	let mut cursor = 0;
	for caps in re.captures_iter(source).flatten() {
		let matched = caps.get(0).unwrap();
		if matched.start() < cursor {
			continue;
		}
		out.push_str(&source[cursor..matched.start()]);
		out.push_str(&"+".repeat(matched.as_str().chars().count()));
		cursor = matched.end();
	}
	out.push_str(&source[cursor..]);
	out
}

fn is_cjk_flank(ch: char) -> bool {
	ch.is_whitespace() || crate::utils::is_cjk_punctuation(ch) || is_cjk_script(ch)
}

fn is_cjk_script(ch: char) -> bool {
	let code = ch as u32;
	matches!(
		code,
		0x1100..=0x11ff
			| 0x2e80..=0x2eff
			| 0x3000..=0x30ff
			| 0x3100..=0x312f
			| 0x3130..=0x318f
			| 0x3190..=0x31ff
			| 0x3200..=0x3247
			| 0x3250..=0xa48c
			| 0xa960..=0xa97c
			| 0xac00..=0xd7a3
			| 0xf900..=0xfaff
			| 0xff01..=0xffbe
			| 0xffc2..=0xffc7
			| 0xffca..=0xffcf
			| 0xffd2..=0xffd7
			| 0xffda..=0xffdc
			| 0xfe10..=0xfe19
			| 0xfe30..=0xfe6b
			| 0x1f200..=0x1f2ff
			| 0x20000..=0x3fffd
	)
}

impl Lexer {
	fn latex_block_start(&self, source: &str) -> Option<usize> {
		let blank = rules().latex_blank_line.find(source).ok().flatten();
		let prefix = match blank {
			Some(found) => &source[..found.start()],
			None => source,
		};
		let found = rules().latex_block_start.find(prefix).ok().flatten()?;
		let text = found.as_str();
		let offset = if text.starts_with('\n') { 1 } else { 0 };
		Some(found.start() + offset)
	}

	fn latex_block(&mut self, source: &str) -> Option<(Token, usize)> {
		let token = tokenize_block_latex(source)?;
		let consumed = token.raw().len();
		Some((token, consumed))
	}

	fn latex_inline(&self, source: &str) -> Option<Token> {
		tokenize_inline_latex(source)
	}

	fn inline_latex_start(&self, source: &str) -> Option<usize> {
		let candidates = [source.find('$'), source.find("\\("), source.find("\\[")];
		candidates.into_iter().flatten().min()
	}

	fn escape(&self, source: &str) -> Option<Token> {
		let caps = captures(&rules().escape, source)?;
		Some(Token::Escape {
			raw: caps[0].to_string(),
			text: group(&caps, 1)?.to_string(),
		})
	}

	fn tag(&mut self, source: &str) -> Option<Token> {
		let caps = captures(&rules().tag, source)?;
		let raw = caps[0].to_string();
		if !self.in_link && rules().start_a_tag.is_match(&raw).unwrap_or(false) {
			self.in_link = true;
		} else if self.in_link && rules().end_a_tag.is_match(&raw).unwrap_or(false) {
			self.in_link = false;
		}
		if !self.in_raw_block && rules().start_pre_script_tag.is_match(&raw).unwrap_or(false) {
			self.in_raw_block = true;
		} else if self.in_raw_block && rules().end_pre_script_tag.is_match(&raw).unwrap_or(false) {
			self.in_raw_block = false;
		}
		Some(Token::Html {
			text: raw.clone(),
			raw,
			block: false,
			pre: false,
			in_link: self.in_link,
			in_raw_block: self.in_raw_block,
		})
	}

	fn link(&mut self, source: &str) -> Option<Token> {
		let caps = captures(&rules().link, source)?;
		let mut href = group(&caps, 2)?.trim().to_string();
		let mut raw = caps[0].to_string();
		let mut title = group(&caps, 3).map(|value| value.to_string());
		if href.starts_with('<') {
			if !href.ends_with('>') {
				return None;
			}
			let inner = &href[..href.len() - 1];
			let trailing = strip_trailing(inner, '\\');
			if (href.chars().count() - trailing.chars().count()) % 2 == 0 {
				return None;
			}
		} else {
			match delimiter_balance(&href, '(', ')') {
				DelimiterBalance::Unclosed => return None,
				DelimiterBalance::Closed(index) => {
					let prefix = if raw.starts_with('!') { 5 } else { 4 };
					let cut = prefix + group(&caps, 1).unwrap_or("").chars().count() + index;
					href = href.chars().take(index).collect();
					raw = raw.chars().take(cut).collect::<String>().trim_end().to_string();
					title = Some(String::new());
				}
				DelimiterBalance::None => {}
			}
		}
		href = href.trim().to_string();
		if href.starts_with('<') {
			href = if href.ends_with('>') {
				href[1..href.len() - 1].to_string()
			} else {
				href[1..].to_string()
			};
		}
		let href = rules().any_punctuation.replace_all(&href, "$1").into_owned();
		let title = title
			.map(|value| {
				let inner = if value.len() >= 2 {
					value[1..value.len() - 1].to_string()
				} else {
					String::new()
				};
				rules().any_punctuation.replace_all(&inner, "$1").into_owned()
			})
			.filter(|value| !value.is_empty());
		self.create_link(&caps, 1, &href, title, &raw)
	}

	fn create_link(
		&mut self,
		caps: &Captures,
		label_group: usize,
		href: &str,
		title: Option<String>,
		raw: &str,
	) -> Option<Token> {
		let text = group(caps, label_group)
			.and_then(|label| {
				let replaced = rules().output_link_replace.replace_all(label, "$1");
				if replaced.is_empty() {
					None
				} else {
					Some(replaced.into_owned())
				}
			})
			.unwrap_or_else(|| group(caps, label_group).unwrap_or("").to_string());
		let image = raw.starts_with('!');
		self.in_link = true;
		let emitted = self.link_emitted;
		let raw_block = self.in_raw_block;
		self.link_emitted = false;
		let mut children = Vec::new();
		self.inline_tokens(&text, &mut children);
		let child_emitted = self.link_emitted;
		self.link_emitted = emitted;
		self.in_link = false;
		if !image {
			if child_emitted {
				self.in_raw_block = raw_block;
				return None;
			}
			self.link_emitted = true;
		}
		if image {
			Some(Token::Image {
				raw: raw.to_string(),
				href: href.to_string(),
				title,
				text,
				tokens: children,
			})
		} else {
			Some(Token::Link {
				raw: raw.to_string(),
				href: href.to_string(),
				title,
				text,
				tokens: children,
			})
		}
	}

	fn reflink(&mut self, source: &str) -> Option<Token> {
		let caps = match captures(&rules().reflink, source) {
			Some(caps) => caps,
			None => captures(&rules().nolink, source)?,
		};
		let label = group(&caps, 2).or_else(|| group(&caps, 1)).unwrap_or("");
		let key = rules().multiple_space.replace_all(label.trim(), " ").to_lowercase();
		let raw = caps[0].to_string();
		let (href, title) = match self.links.get(&key) {
			Some(def) => (def.href.clone(), def.title.clone()),
			None => {
				let first: String = raw.chars().take(1).collect();
				return Some(Token::Text {
					raw: first.clone(),
					text: first,
					tokens: Vec::new(),
				});
			}
		};
		self.create_link(&caps, 1, &href, title, &raw)
	}

	fn em_strong(&mut self, source: &str, masked: &str, prev: &str) -> Option<Token> {
		let caps = captures(&rules().em_strong_l_delim, source)?;
		let groups: Vec<Option<String>> = (1..=4)
			.map(|index| group(&caps, index).map(|value| value.to_string()))
			.collect();
		if groups.iter().all(|value| value.as_deref().is_none_or(str::is_empty)) {
			return None;
		}
		if groups[3].as_deref().is_some_and(|value| !value.is_empty()) && has_unicode_alnum(prev) {
			return None;
		}
		let next_char = groups[0].clone().or_else(|| groups[2].clone()).unwrap_or_default();
		let prev_char = prev.chars().next();
		let prev_is_cjk = prev_char.is_some_and(is_cjk_flank);
		let prev_is_same = prev_char.is_some_and(|ch| same_delimiter(ch, &caps[0]));
		let proceeds = next_char.is_empty()
			|| prev.is_empty()
			|| prev_char.is_some_and(|ch| rules().punctuation.is_match(&ch.to_string()).unwrap_or(false))
			|| prev_is_cjk
			|| next_char
				.chars()
				.next()
				.is_some_and(|ch| rules().cjk_test.is_match(&ch.to_string()).unwrap_or(false));
		if !proceeds {
			return None;
		}
		let src_chars = chars_of(source);
		let masked_chars = chars_of(masked);
		let l_len = chars_of(&caps[0]).len() - 1;
		if masked_chars.len() < l_len || src_chars.len() < l_len {
			return None;
		}
		let clipped: Vec<char> = masked_chars[l_len..].to_vec();
		let delim = if caps[0].starts_with('*') {
			&rules().cjk_ast_gfm
		} else {
			&rules().cjk_und
		};
		let mut delim_total: isize = l_len as isize;
		let mut mid_total: isize = 0;
		let mut position = 0;
		loop {
			let clipped_string: String = clipped.iter().collect();
			let found = delim.captures_from_pos(&clipped_string, position).ok().flatten();
			let Some(found) = found else { break };
			let Some(matched) = found.get(0) else { break };
			let match_len = chars_of(matched.as_str()).len();
			position = matched.start() + match_len.max(1);
			let r_delim = (1..=6)
				.find_map(|index| group(&found, index).filter(|value| !value.is_empty()))
				.map(|value| value.to_string());
			let Some(r_delim) = r_delim else { continue };
			let r_len = chars_of(&r_delim).len() as isize;
			let match_chars: Vec<char> = matched.as_str().chars().collect();
			let after_index = chars_of(&clipped_string[..matched.end()]).len();
			let adjacent = match_chars
				.first()
				.is_some_and(|ch| rules().cjk_test.is_match(&ch.to_string()).unwrap_or(false))
				|| clipped
					.get(after_index)
					.is_some_and(|ch| rules().cjk_test.is_match(&ch.to_string()).unwrap_or(false));
			let left_only = (3..=4).any(|index| group(&found, index).is_some_and(|value| !value.is_empty()));
			let both = (5..=6).any(|index| group(&found, index).is_some_and(|value| !value.is_empty()));
			if left_only && !adjacent {
				delim_total += r_len;
				continue;
			}
			if both || adjacent {
				if l_len % 3 != 0 && (l_len as isize + r_len) % 3 == 0 {
					mid_total += r_len;
					continue;
				}
				if prev_is_same && both {
					break;
				}
			}
			delim_total -= r_len;
			if delim_total > 0 {
				continue;
			}
			let r_len = (r_len + delim_total + mid_total).max(0).min(r_len) as usize;
			let start_chars = chars_of(&clipped_string[..matched.start()]).len();
			let raw_len = (l_len + start_chars + 1 + r_len).min(src_chars.len());
			let raw: String = src_chars[..raw_len].iter().collect();
			if l_len.min(r_len) % 2 == 1 {
				let text: String = src_chars[1..raw_len.saturating_sub(1)].iter().collect();
				let mut children = Vec::new();
				self.inline_tokens(&text, &mut children);
				return Some(Token::Em {
					raw,
					text,
					tokens: children,
				});
			}
			let text: String = src_chars[2..raw_len.saturating_sub(2)].iter().collect();
			let mut children = Vec::new();
			self.inline_tokens(&text, &mut children);
			return Some(Token::Strong {
				raw,
				text,
				tokens: children,
			});
		}
		None
	}

	fn codespan(&self, source: &str) -> Option<Token> {
		let caps = captures(&rules().codespan, source)?;
		let mut text = group(&caps, 2)?.replace('\n', " ");
		let non_space = text.chars().any(|ch| !ch.is_whitespace());
		let boundary = text.starts_with(' ') && text.ends_with(' ') && text.chars().count() > 1;
		if non_space && boundary {
			text = text.chars().skip(1).take(text.chars().count() - 2).collect();
		}
		Some(Token::Codespan {
			raw: caps[0].to_string(),
			text,
		})
	}

	fn br(&self, source: &str) -> Option<Token> {
		let caps = captures(&rules().br, source)?;
		Some(Token::Br {
			raw: caps[0].to_string(),
		})
	}

	fn del(&mut self, source: &str) -> Option<Token> {
		let caps = captures(&rules().strict_del, source)?;
		let text = group(&caps, 2)?.to_string();
		let mut children = Vec::new();
		self.inline_tokens(&text, &mut children);
		Some(Token::Del {
			raw: caps[0].to_string(),
			text,
			tokens: children,
		})
	}

	fn autolink(&self, source: &str) -> Option<Token> {
		let caps = captures(&rules().autolink, source)?;
		let text = group(&caps, 1)?.to_string();
		let href = if group(&caps, 2).is_some() {
			format!("mailto:{text}")
		} else {
			text.clone()
		};
		Some(Token::Link {
			raw: caps[0].to_string(),
			href,
			title: None,
			tokens: vec![Token::Text {
				raw: text.clone(),
				text: text.clone(),
				tokens: Vec::new(),
			}],
			text,
		})
	}

	fn base_url(&self, source: &str) -> Option<Token> {
		let caps = captures(&rules().url, source)?;
		let mut raw = caps[0].to_string();
		let text;
		let href;
		if group(&caps, 2).is_some() {
			text = raw.clone();
			href = format!("mailto:{raw}");
		} else {
			loop {
				let previous = raw.clone();
				raw = rules()
					.backpedal
					.find(&raw)
					.ok()
					.flatten()
					.map(|found| found.as_str().to_string())
					.unwrap_or_default();
				if previous == raw {
					break;
				}
			}
			text = raw.clone();
			href = if group(&caps, 1) == Some("www.") {
				format!("http://{raw}")
			} else {
				raw.clone()
			};
		}
		Some(Token::Link {
			raw,
			href,
			title: None,
			tokens: vec![Token::Text {
				raw: text.clone(),
				text: text.clone(),
				tokens: Vec::new(),
			}],
			text,
		})
	}

	fn url(&self, source: &str) -> Option<Token> {
		let token = self.base_url(source)?;
		let raw = token.raw().to_string();
		match raw.char_indices().find(|(_, ch)| is_cjk_punctuation(*ch)) {
			Some((index, _)) => self.base_url(&raw[..index]),
			None => Some(token),
		}
	}

	fn inline_text(&self, source: &str) -> Option<Token> {
		let caps = captures(&rules().inline_text, source)?;
		let raw = caps[0].to_string();
		Some(Token::Text {
			text: raw.clone(),
			raw,
			tokens: Vec::new(),
		})
	}

	fn link_in_text(&self, source: &str) -> bool {
		if !source.contains('[') {
			return false;
		}
		let link = &rules().link;
		for found in rules().block_skip.find_iter(source).flatten() {
			let start = found.start();
			if link.is_match(found.as_str()).unwrap_or(false) && start > 0 && !source[..start].ends_with('!') {
				return true;
			}
		}
		for found in rules().reflink_search.find_iter(source).flatten() {
			let text = found.as_str();
			if text.starts_with('!') {
				continue;
			}
			let Some(open) = text.rfind('[') else { continue };
			let key = &text[open + 1..text.len().saturating_sub(1)];
			if !self.links.contains_key(key) {
				continue;
			}
			let inner_chars = chars_of(text);
			if open > 1 {
				let inner: String = inner_chars[1..open - 1].iter().collect();
				if self.link_in_text(&inner) {
					continue;
				}
			}
			return true;
		}
		false
	}

	fn mask_reflinks(&self, source: &str) -> String {
		let re = &rules().reflink_search;
		let mut out = String::new();
		let mut cursor = 0;
		for found in re.find_iter(source).flatten() {
			if found.start() < cursor {
				continue;
			}
			out.push_str(&source[cursor..found.start()]);
			let text = found.as_str();
			let text_chars = chars_of(text);
			let open = text_chars.iter().rposition(|ch| *ch == '[').unwrap_or(0);
			let key: String = text_chars[open + 1..text_chars.len().saturating_sub(1)]
				.iter()
				.collect();
			if !self.links.contains_key(&key) {
				out.push_str(text);
			} else if open > 1 && text_chars[0] != '!' {
				let inner: String = text_chars[1..open - 1].iter().collect();
				if self.link_in_text(&inner) {
					out.push('[');
					out.push_str(&self.mask_reflinks(&inner));
					out.push_str("][");
					out.push_str(&"a".repeat(text_chars.len().saturating_sub(open + 2)));
					out.push(']');
				} else {
					out.push('[');
					out.push_str(&"a".repeat(text_chars.len().saturating_sub(2)));
					out.push(']');
				}
			} else {
				out.push('[');
				out.push_str(&"a".repeat(text_chars.len().saturating_sub(2)));
				out.push(']');
			}
			cursor = found.end();
		}
		out.push_str(&source[cursor..]);
		out
	}

	fn inline_tokens(&mut self, source: &str, out: &mut Vec<Token>) {
		let mut masked = source.to_string();
		if !self.links.is_empty() && masked.contains('[') {
			masked = self.mask_reflinks(&masked);
		}
		masked = replace_any_punctuation(&masked);
		masked = replace_block_skip(&rules().block_skip, &masked);
		let mut src = source.to_string();
		let mut prev = String::new();
		let mut after_text = false;
		let mut minimum = usize::MAX;
		while !src.is_empty() {
			if src.len() < minimum {
				minimum = src.len();
			} else {
				break;
			}
			if !after_text {
				prev.clear();
			}
			after_text = false;
			if let Some(token) = self.latex_inline(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.escape(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.tag(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.link(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.reflink(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				if matches!(token, Token::Text { .. }) && matches!(out.last(), Some(Token::Text { .. })) {
					let last = out.last_mut().expect("checked");
					let raw = format!("{}{}", last.raw(), token.raw());
					let text = format!("{}{}", last.text().unwrap_or(""), token.text().unwrap_or(""));
					last.set_raw(raw);
					if let Token::Text { text: value, .. } = last {
						*value = text;
					}
				} else {
					out.push(token);
				}
				continue;
			}
			let offset = source.len() - src.len();
			let token = self.em_strong(&src, &masked[offset.min(masked.len())..], &prev);
			if let Some(token) = token {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.codespan(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.br(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.del(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if let Some(token) = self.autolink(&src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				out.push(token);
				continue;
			}
			if !self.in_link {
				if let Some(token) = self.url(&src) {
					let consumed = token.raw().len();
					src = src[consumed.min(src.len())..].to_string();
					out.push(token);
					continue;
				}
			}
			let mut text_src = src.clone();
			let tail = char_slice_from(&src, 1);
			if let Some(start) = self.inline_latex_start(tail) {
				text_src = src.chars().take(start + 1).collect();
			}
			if let Some(token) = self.inline_text(&text_src) {
				let consumed = token.raw().len();
				src = src[consumed.min(src.len())..].to_string();
				let raw = token.raw().to_string();
				if !raw.ends_with('_') {
					prev = raw.chars().last().map(|ch| ch.to_string()).unwrap_or_default();
				}
				after_text = true;
				if matches!(out.last(), Some(Token::Text { .. })) {
					let last = out.last_mut().expect("checked");
					let raw = format!("{}{}", last.raw(), token.raw());
					if let Token::Text { text, .. } = last {
						text.push_str(token.text().unwrap_or(""));
					}
					last.set_raw(raw);
				} else {
					out.push(token);
				}
				continue;
			}
			break;
		}
	}
}

enum DelimiterBalance {
	None,
	Closed(usize),
	Unclosed,
}

fn delimiter_balance(source: &str, open: char, close: char) -> DelimiterBalance {
	if !source.contains(close) {
		return DelimiterBalance::None;
	}
	let mut depth = 0isize;
	let chars: Vec<char> = source.chars().collect();
	let mut index = 0;
	while index < chars.len() {
		match chars[index] {
			'\\' => index += 2,
			ch if ch == open => {
				depth += 1;
				index += 1;
			}
			ch if ch == close => {
				depth -= 1;
				if depth < 0 {
					return DelimiterBalance::Closed(index);
				}
				index += 1;
			}
			_ => index += 1,
		}
	}
	if depth > 0 {
		DelimiterBalance::Unclosed
	} else {
		DelimiterBalance::None
	}
}

fn same_delimiter(ch: char, opened: &str) -> bool {
	opened.chars().next() == Some(ch)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lexes_full_attached_changelog() {
		let source = include_str!("../../coding-agent/CHANGELOG.md");
		let lexed = lex(source);
		assert!(!lexed.tokens.is_empty());
	}
}
