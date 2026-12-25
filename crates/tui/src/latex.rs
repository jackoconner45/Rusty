#![allow(dead_code, clippy::all)]
//! Port of `packages/tui/src/latex.ts`: renders a basic LaTeX math expression as terminal-friendly
//! Unicode text, including stacked fractions, operator limits, scripts, cases and matrices for
//! display math.

use unicode_general_category::{GeneralCategory, get_general_category};

use crate::utils::visible_width;

const SYMBOLS: &[(&str, &str)] = &[
	("alpha", "α"),
	("beta", "β"),
	("gamma", "γ"),
	("delta", "δ"),
	("epsilon", "ϵ"),
	("varepsilon", "ε"),
	("zeta", "ζ"),
	("eta", "η"),
	("theta", "θ"),
	("vartheta", "ϑ"),
	("iota", "ι"),
	("kappa", "κ"),
	("varkappa", "ϰ"),
	("lambda", "λ"),
	("mu", "μ"),
	("nu", "ν"),
	("xi", "ξ"),
	("pi", "π"),
	("varpi", "ϖ"),
	("rho", "ρ"),
	("varrho", "ϱ"),
	("sigma", "σ"),
	("varsigma", "ς"),
	("tau", "τ"),
	("upsilon", "υ"),
	("phi", "ϕ"),
	("varphi", "φ"),
	("chi", "χ"),
	("psi", "ψ"),
	("omega", "ω"),
	("Gamma", "Γ"),
	("Delta", "Δ"),
	("Theta", "Θ"),
	("Lambda", "Λ"),
	("Xi", "Ξ"),
	("Pi", "Π"),
	("Sigma", "Σ"),
	("Upsilon", "Υ"),
	("Phi", "Φ"),
	("Psi", "Ψ"),
	("Omega", "Ω"),
	("pm", "±"),
	("mp", "∓"),
	("times", "×"),
	("div", "÷"),
	("cdot", "·"),
	("ast", "∗"),
	("star", "⋆"),
	("circ", "∘"),
	("bullet", "•"),
	("oplus", "⊕"),
	("ominus", "⊖"),
	("otimes", "⊗"),
	("oslash", "⊘"),
	("odot", "⊙"),
	("bigcirc", "○"),
	("dagger", "†"),
	("ddagger", "‡"),
	("amalg", "⨿"),
	("uplus", "⊎"),
	("sqcap", "⊓"),
	("sqcup", "⊔"),
	("bowtie", "⋈"),
	("Join", "⋈"),
	("ltimes", "⋉"),
	("rtimes", "⋊"),
	("leftouterjoin", "⟕"),
	("rightouterjoin", "⟖"),
	("fullouterjoin", "⟗"),
	("triangleleft", "◁"),
	("triangleright", "▷"),
	("wr", "≀"),
	("cap", "∩"),
	("cup", "∪"),
	("bigcap", "⋂"),
	("bigcup", "⋃"),
	("bigwedge", "⋀"),
	("bigvee", "⋁"),
	("bigsqcup", "⨆"),
	("biguplus", "⨄"),
	("bigoplus", "⨁"),
	("bigotimes", "⨂"),
	("bigodot", "⨀"),
	("setminus", "∖"),
	("in", "∈"),
	("notin", "∉"),
	("ni", "∋"),
	("subset", "⊂"),
	("supset", "⊃"),
	("subseteq", "⊆"),
	("supseteq", "⊇"),
	("sqsubset", "⊏"),
	("sqsupset", "⊐"),
	("sqsubseteq", "⊑"),
	("sqsupseteq", "⊒"),
	("prec", "≺"),
	("preceq", "≼"),
	("succ", "≻"),
	("succeq", "≽"),
	("ll", "≪"),
	("gg", "≫"),
	("le", "≤"),
	("leq", "≤"),
	("leqslant", "≤"),
	("ge", "≥"),
	("geq", "≥"),
	("geqslant", "≥"),
	("ne", "≠"),
	("neq", "≠"),
	("equiv", "≡"),
	("approx", "≈"),
	("sim", "∼"),
	("simeq", "≃"),
	("cong", "≅"),
	("asymp", "≍"),
	("doteq", "≐"),
	("propto", "∝"),
	("parallel", "∥"),
	("perp", "⊥"),
	("mid", "∣"),
	("vdash", "⊢"),
	("dashv", "⊣"),
	("models", "⊨"),
	("Vdash", "⊩"),
	("Vvdash", "⊪"),
	("nvdash", "⊬"),
	("nvDash", "⊭"),
	("forall", "∀"),
	("exists", "∃"),
	("nexists", "∄"),
	("neg", "¬"),
	("land", "∧"),
	("wedge", "∧"),
	("lor", "∨"),
	("vee", "∨"),
	("to", "→"),
	("rightarrow", "→"),
	("longrightarrow", "→"),
	("leftarrow", "←"),
	("longleftarrow", "←"),
	("gets", "←"),
	("leftrightarrow", "↔"),
	("longleftrightarrow", "↔"),
	("hookleftarrow", "↩"),
	("hookrightarrow", "↪"),
	("twoheadleftarrow", "↞"),
	("twoheadrightarrow", "↠"),
	("leftharpoonup", "↼"),
	("leftharpoondown", "↽"),
	("rightharpoonup", "⇀"),
	("rightharpoondown", "⇁"),
	("rightleftharpoons", "⇌"),
	("leftrightharpoons", "⇋"),
	("nearrow", "↗"),
	("searrow", "↘"),
	("swarrow", "↙"),
	("nwarrow", "↖"),
	("rightsquigarrow", "⇝"),
	("leadsto", "⇝"),
	("Rightarrow", "⇒"),
	("Longrightarrow", "⇒"),
	("Leftarrow", "⇐"),
	("Longleftarrow", "⇐"),
	("Leftrightarrow", "⇔"),
	("Longleftrightarrow", "⇔"),
	("implies", "⇒"),
	("iff", "⇔"),
	("mapsto", "↦"),
	("longmapsto", "↦"),
	("uparrow", "↑"),
	("downarrow", "↓"),
	("partial", "∂"),
	("nabla", "∇"),
	("int", "∫"),
	("iint", "∬"),
	("iiint", "∭"),
	("oint", "∮"),
	("sum", "∑"),
	("prod", "∏"),
	("coprod", "∐"),
	("infty", "∞"),
	("emptyset", "∅"),
	("varnothing", "∅"),
	("angle", "∠"),
	("therefore", "∴"),
	("because", "∵"),
	("aleph", "ℵ"),
	("beth", "ℶ"),
	("gimel", "ℷ"),
	("daleth", "ℸ"),
	("top", "⊤"),
	("bot", "⊥"),
	("triangle", "△"),
	("square", "□"),
	("lozenge", "◊"),
	("checkmark", "✓"),
	("complement", "∁"),
	("wp", "℘"),
	("prime", "′"),
	("ldots", "…"),
	("dots", "…"),
	("cdots", "⋯"),
	("vdots", "⋮"),
	("ddots", "⋱"),
	("ell", "ℓ"),
	("hbar", "ℏ"),
	("Im", "ℑ"),
	("Re", "ℜ"),
	("langle", "⟨"),
	("rangle", "⟩"),
	("vert", "|"),
	("lvert", "|"),
	("rvert", "|"),
	("Vert", "‖"),
	("lVert", "‖"),
	("rVert", "‖"),
	("lbrace", "{"),
	("rbrace", "}"),
	("backslash", "\\"),
	("lfloor", "⌊"),
	("rfloor", "⌋"),
	("lceil", "⌈"),
	("rceil", "⌉"),
	("colon", ":"),
];

const NAMED_OPERATORS: &[&str] = &[
	"arccos", "arcsin", "arctan", "arg", "cos", "cosh", "cot", "coth", "csc", "deg", "det", "dim", "exp", "gcd", "hom",
	"inf", "ker", "lg", "lim", "liminf", "limsup", "ln", "log", "max", "min", "Pr", "sec", "sin", "sinh", "sup", "tan",
	"tanh",
];

const LIMIT_OPERATORS: &[&str] = &[
	"argmax", "argmin", "inf", "injlim", "lim", "liminf", "limsup", "max", "min", "projlim", "sup",
];

const DISPLAY_LIMIT_SYMBOLS: &[&str] = &[
	"bigcap",
	"bigcup",
	"bigodot",
	"bigoplus",
	"bigotimes",
	"bigsqcup",
	"biguplus",
	"bigvee",
	"bigwedge",
	"coprod",
	"int",
	"iint",
	"iiint",
	"oint",
	"prod",
	"sum",
];

const RELATION_COMMANDS: &[&str] = &[
	"Leftarrow",
	"Leftrightarrow",
	"Longleftarrow",
	"Longleftrightarrow",
	"Longrightarrow",
	"Rightarrow",
	"Join",
	"Vdash",
	"Vvdash",
	"approx",
	"asymp",
	"bowtie",
	"cong",
	"dashv",
	"fullouterjoin",
	"doteq",
	"downarrow",
	"equiv",
	"ge",
	"geq",
	"geqslant",
	"gets",
	"gg",
	"hookleftarrow",
	"hookrightarrow",
	"iff",
	"implies",
	"in",
	"leadsto",
	"le",
	"leftarrow",
	"leftharpoondown",
	"leftharpoonup",
	"leftrightarrow",
	"leftrightharpoons",
	"leftouterjoin",
	"leq",
	"leqslant",
	"ll",
	"longleftarrow",
	"longleftrightarrow",
	"longmapsto",
	"longrightarrow",
	"ltimes",
	"mapsto",
	"mid",
	"models",
	"ne",
	"nearrow",
	"neq",
	"ni",
	"notin",
	"nvdash",
	"nvDash",
	"nwarrow",
	"parallel",
	"perp",
	"prec",
	"preceq",
	"propto",
	"rightharpoondown",
	"rightharpoonup",
	"rightleftharpoons",
	"rightouterjoin",
	"rightarrow",
	"rightsquigarrow",
	"rtimes",
	"searrow",
	"sim",
	"simeq",
	"sqsubset",
	"sqsubseteq",
	"sqsupset",
	"sqsupseteq",
	"subset",
	"subseteq",
	"succ",
	"succeq",
	"supset",
	"supseteq",
	"swarrow",
	"to",
	"triangleleft",
	"triangleright",
	"twoheadleftarrow",
	"twoheadrightarrow",
	"uparrow",
	"vdash",
];

const NEGATED_SYMBOLS: &[(&str, &str)] = &[
	("<", "≮"),
	(">", "≯"),
	("=", "≠"),
	("∈", "∉"),
	("∋", "∌"),
	("∣", "∤"),
	("∥", "∦"),
	("∼", "≁"),
	("≃", "≄"),
	("≅", "≇"),
	("≈", "≉"),
	("≡", "≢"),
	("≤", "≰"),
	("≥", "≱"),
	("≺", "⊀"),
	("≻", "⊁"),
	("⊂", "⊄"),
	("⊃", "⊅"),
	("⊆", "⊈"),
	("⊇", "⊉"),
	("⊢", "⊬"),
	("⊨", "⊭"),
	("↔", "↮"),
	("←", "↚"),
	("→", "↛"),
	("⇒", "⇏"),
	("⇐", "⇍"),
	("⇔", "⇎"),
	("≼", "⋠"),
	("≽", "⋡"),
];

const BLACKBOARD: &[(&str, &str)] = &[
	("C", "ℂ"),
	("H", "ℍ"),
	("N", "ℕ"),
	("P", "ℙ"),
	("Q", "ℚ"),
	("R", "ℝ"),
	("Z", "ℤ"),
];

const SUPERSCRIPTS: &[(&str, &str)] = &[
	("0", "⁰"),
	("1", "¹"),
	("2", "²"),
	("3", "³"),
	("4", "⁴"),
	("5", "⁵"),
	("6", "⁶"),
	("7", "⁷"),
	("8", "⁸"),
	("9", "⁹"),
	("+", "⁺"),
	("-", "⁻"),
	("=", "⁼"),
	("(", "⁽"),
	(")", "⁾"),
	("a", "ᵃ"),
	("b", "ᵇ"),
	("c", "ᶜ"),
	("d", "ᵈ"),
	("e", "ᵉ"),
	("f", "ᶠ"),
	("g", "ᵍ"),
	("h", "ʰ"),
	("i", "ⁱ"),
	("j", "ʲ"),
	("k", "ᵏ"),
	("l", "ˡ"),
	("m", "ᵐ"),
	("n", "ⁿ"),
	("o", "ᵒ"),
	("p", "ᵖ"),
	("r", "ʳ"),
	("s", "ˢ"),
	("t", "ᵗ"),
	("u", "ᵘ"),
	("v", "ᵛ"),
	("w", "ʷ"),
	("x", "ˣ"),
	("y", "ʸ"),
	("z", "ᶻ"),
];

const SUBSCRIPTS: &[(&str, &str)] = &[
	("0", "₀"),
	("1", "₁"),
	("2", "₂"),
	("3", "₃"),
	("4", "₄"),
	("5", "₅"),
	("6", "₆"),
	("7", "₇"),
	("8", "₈"),
	("9", "₉"),
	("+", "₊"),
	("-", "₋"),
	("=", "₌"),
	("(", "₍"),
	(")", "₎"),
	("a", "ₐ"),
	("e", "ₑ"),
	("h", "ₕ"),
	("i", "ᵢ"),
	("j", "ⱼ"),
	("k", "ₖ"),
	("l", "ₗ"),
	("m", "ₘ"),
	("n", "ₙ"),
	("o", "ₒ"),
	("p", "ₚ"),
	("r", "ᵣ"),
	("s", "ₛ"),
	("t", "ₜ"),
	("u", "ᵤ"),
	("v", "ᵥ"),
	("x", "ₓ"),
];

const SPACING_COMMANDS: &[&str] = &[
	",",
	":",
	";",
	" ",
	">",
	"enspace",
	"enskip",
	"medspace",
	"quad",
	"qquad",
	"thickspace",
	"thinspace",
];
const NEGATIVE_SPACING_COMMANDS: &[&str] = &["!", "negmedspace", "negthickspace", "negthinspace"];
const NEGATIVE_SPACE: char = '\u{0000}';
const FONT_SWITCH_COMMANDS: &[&str] = &["bf", "cal", "it", "rm", "sf", "sl", "tt"];
const IGNORED_COMMANDS: &[&str] = &[
	"displaystyle",
	"limits",
	"nolimits",
	"scriptstyle",
	"scriptscriptstyle",
	"textstyle",
];
const SIZE_COMMANDS: &[&str] = &[
	"big", "Big", "bigg", "Bigg", "bigl", "Bigl", "biggl", "Biggl", "bigr", "Bigr", "biggr", "Biggr",
];
const PLAIN_WRAPPERS: &[&str] = &[
	"emph",
	"mathcal",
	"mathbf",
	"mathfrak",
	"mathit",
	"mathrm",
	"mathnormal",
	"mathscr",
	"mathsf",
	"mathtt",
	"mathup",
	"mbox",
	"overbrace",
	"pmb",
	"smash",
	"substack",
	"text",
	"textbf",
	"textit",
	"textmd",
	"textnormal",
	"textrm",
	"textsc",
	"textsf",
	"textsl",
	"texttt",
	"textup",
	"underbrace",
	"bm",
	"boldsymbol",
];
const ACCENTS: &[(&str, &str)] = &[
	("acute", "\u{0301}"),
	("bar", "\u{0305}"),
	("breve", "\u{0306}"),
	("check", "\u{030c}"),
	("ddot", "\u{0308}"),
	("dot", "\u{0307}"),
	("grave", "\u{0300}"),
	("hat", "\u{0302}"),
	("mathring", "\u{030a}"),
	("overleftarrow", "\u{20d6}"),
	("overleftrightarrow", "\u{20e1}"),
	("overline", "\u{0305}"),
	("overrightarrow", "\u{20d7}"),
	("tilde", "\u{0303}"),
	("underline", "\u{0332}"),
	("vec", "\u{20d7}"),
	("widehat", "\u{0302}"),
	("widetilde", "\u{0303}"),
];

fn lookup<'a>(table: &'a [(&'a str, &'a str)], key: &str) -> Option<&'a str> {
	table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

fn contains(table: &[&str], key: &str) -> bool {
	table.iter().any(|entry| *entry == key)
}

fn is_letter(c: char) -> bool {
	matches!(
		get_general_category(c),
		GeneralCategory::UppercaseLetter
			| GeneralCategory::LowercaseLetter
			| GeneralCategory::TitlecaseLetter
			| GeneralCategory::ModifierLetter
			| GeneralCategory::OtherLetter
	)
}

fn is_number(c: char) -> bool {
	matches!(
		get_general_category(c),
		GeneralCategory::DecimalNumber | GeneralCategory::LetterNumber | GeneralCategory::OtherNumber
	)
}

fn is_letter_or_number(c: char) -> bool {
	is_letter(c) || is_number(c)
}

fn is_letter_or_number_or_dot(c: char) -> bool {
	is_letter_or_number(c) || c == '.'
}

fn replace_characters(value: &str, replacements: &[(&str, &str)]) -> Option<String> {
	let mut result = String::new();
	for character in value.chars() {
		let key = character.to_string();
		result.push_str(lookup(replacements, &key)?);
	}
	Some(result)
}

fn normalize_script_value(value: &str) -> String {
	let mut result = String::new();
	let mut pending_space = false;
	for character in value.trim().chars() {
		if character == '=' || character == '+' || character == '-' {
			while result.ends_with(' ') {
				result.pop();
			}
			result.push(character);
			pending_space = true;
			continue;
		}
		if pending_space {
			pending_space = false;
			if character.is_whitespace() {
				continue;
			}
		}
		result.push(character);
	}
	result.trim_end().to_string()
}

fn format_unicode_script(value: &str, superscript: bool) -> Option<String> {
	let table = if superscript { SUPERSCRIPTS } else { SUBSCRIPTS };
	replace_characters(&normalize_script_value(value), table)
}

fn format_script(value: &str, superscript: bool) -> String {
	let normalized = normalize_script_value(value);
	if let Some(unicode) = format_unicode_script(&normalized, superscript) {
		return unicode;
	}
	let prefix = if superscript { "^" } else { "_" };
	let characters: Vec<char> = normalized.chars().collect();
	if characters.len() == 1 || (!superscript && characters.iter().all(|c| c.is_ascii_alphabetic())) {
		return format!("{}{}", prefix, normalized);
	}
	format!("{}({})", prefix, normalized)
}

fn format_fraction(numerator: &str, denominator: &str) -> String {
	let numerator = numerator.trim();
	let denominator = denominator.trim();
	let simple_numerator = !numerator.is_empty() && numerator.chars().all(is_letter_or_number_or_dot);
	let simple_denominator = (!denominator.is_empty() && denominator.chars().all(|c| is_number(c) || c == '.'))
		|| denominator.chars().count() == 1;
	format!(
		"{}/{}",
		if simple_numerator {
			numerator.to_string()
		} else {
			format!("({})", numerator)
		},
		if simple_denominator {
			denominator.to_string()
		} else {
			format!("({})", denominator)
		}
	)
}

fn format_root(value: &str, symbol: &str) -> String {
	let value = value.trim();
	if !value.is_empty() && value.chars().all(is_letter_or_number_or_dot) {
		format!("{}{}", symbol, value)
	} else {
		format!("{}({})", symbol, value)
	}
}

const NAMED_OPERATOR_START: char = '\u{f0004}';
const NAMED_OPERATOR_END: char = '\u{f0005}';

fn normalize_output(value: &str) -> String {
	let characters: Vec<char> = value.chars().collect();
	let mut spaced = String::with_capacity(value.len());
	let mut index = 0usize;
	while index < characters.len() {
		let character = characters[index];
		if character == NAMED_OPERATOR_START {
			if let Some(previous) = spaced.chars().next_back()
				&& (is_letter_or_number(previous) || matches!(previous, ')' | ']' | '}' | LAYOUT_MARKER_END))
			{
				spaced.push(' ');
			}
			index += 1;
			continue;
		}
		if character == NAMED_OPERATOR_END {
			if let Some(&next) = characters.get(index + 1)
				&& (is_letter_or_number(next) || next == '√' || next == LAYOUT_MARKER_START)
			{
				spaced.push(' ');
			}
			index += 1;
			continue;
		}
		spaced.push(character);
		index += 1;
	}

	let lines: Vec<String> = spaced.split('\n').map(collapse_spaces).collect();
	let count = lines.len();
	let kept: Vec<String> = lines
		.into_iter()
		.enumerate()
		.filter(|(index, line)| !line.is_empty() || (*index > 0 && *index < count - 1))
		.map(|(_, line)| line)
		.collect();
	kept.join("\n").trim().to_string()
}

fn collapse_spaces(line: &str) -> String {
	let mut result = String::with_capacity(line.len());
	let mut in_space = false;
	for character in line.chars() {
		if character == ' ' || character == '\t' {
			if !in_space {
				result.push(' ');
				in_space = true;
			}
		} else {
			result.push(character);
			in_space = false;
		}
	}
	result.trim().to_string()
}

#[derive(Debug, Clone)]
enum LayoutNode {
	Fraction {
		numerator: String,
		denominator: String,
	},
	Operator {
		operator: String,
		lower: Option<String>,
		upper: Option<String>,
	},
	Script {
		lower: Option<String>,
		upper: Option<String>,
	},
	Matrix {
		lines: Vec<String>,
		baseline: usize,
	},
}

#[derive(Debug, Clone)]
struct Layout {
	lines: Vec<String>,
	width: usize,
	baseline: usize,
}

const LAYOUT_MARKER_START: char = '\u{f0000}';
const LAYOUT_MARKER_END: char = '\u{f0001}';
const PROTECTED_SPACE: char = '\u{f0002}';

fn pad_layout_line(line: &str, width: usize, centered: bool) -> String {
	let padding = width.saturating_sub(visible_width(line));
	let left = if centered { padding / 2 } else { 0 };
	format!("{}{}{}", " ".repeat(left), line, " ".repeat(padding - left))
}

fn join_layouts(layouts: &[Layout]) -> Layout {
	if layouts.is_empty() {
		return Layout {
			lines: vec![String::new()],
			width: 0,
			baseline: 0,
		};
	}
	let baseline = layouts.iter().map(|layout| layout.baseline).max().unwrap_or(0);
	let below = layouts
		.iter()
		.map(|layout| layout.lines.len().saturating_sub(layout.baseline + 1))
		.max()
		.unwrap_or(0);
	let mut lines: Vec<String> = Vec::new();
	for row in 0..=baseline + below {
		let mut line = String::new();
		for layout in layouts {
			let source_row = row as isize - baseline as isize + layout.baseline as isize;
			if source_row >= 0 && (source_row as usize) < layout.lines.len() {
				line.push_str(&pad_layout_line(
					layout.lines.get(source_row as usize).map(String::as_str).unwrap_or(""),
					layout.width,
					false,
				));
			} else {
				line.push_str(&" ".repeat(layout.width));
			}
		}
		lines.push(line.trim_end().to_string());
	}
	Layout {
		lines,
		width: layouts.iter().map(|layout| layout.width).sum(),
		baseline,
	}
}

/// All layout markers in `line`, as (character index, marker length, node index).
fn layout_markers(line: &[char]) -> Vec<(usize, usize, usize)> {
	let mut markers = Vec::new();
	let mut index = 0usize;
	while index < line.len() {
		if line[index] == LAYOUT_MARKER_START {
			let mut cursor = index + 1;
			let mut digits = String::new();
			while cursor < line.len() && line[cursor].is_ascii_digit() {
				digits.push(line[cursor]);
				cursor += 1;
			}
			if !digits.is_empty() && cursor < line.len() && line[cursor] == LAYOUT_MARKER_END {
				if let Ok(node) = digits.parse::<usize>() {
					markers.push((index, cursor + 1 - index, node));
				}
				index = cursor + 1;
				continue;
			}
		}
		index += 1;
	}
	markers
}

fn trailing_layout_marker(value: &str) -> Option<usize> {
	let characters: Vec<char> = value.chars().collect();
	let start = characters.iter().rposition(|c| *c == LAYOUT_MARKER_START)?;
	let digits: String = characters[start + 1..characters.len().saturating_sub(1)]
		.iter()
		.collect();
	if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) && characters.last() == Some(&LAYOUT_MARKER_END)
	{
		digits.parse::<usize>().ok()
	} else {
		None
	}
}

fn render_layout(source: &str, nodes: &[LayoutNode]) -> Layout {
	let mut rendered_lines: Vec<String> = Vec::new();
	let mut first_baseline = 0usize;
	for source_line in source.split('\n') {
		let characters: Vec<char> = source_line.chars().collect();
		let markers = layout_markers(&characters);
		let mut layouts: Vec<Layout> = Vec::new();
		let mut position = 0usize;
		let mut previous_node: Option<&LayoutNode> = None;
		for (index, length, node_index) in markers {
			let node = match nodes.get(node_index) {
				Some(node) => node,
				None => continue,
			};
			if index > position {
				let sliced: String = characters[position..index].iter().collect();
				let trimmed = if previous_node.is_some() {
					sliced.trim_start()
				} else {
					sliced.as_str()
				}
				.trim_end();
				let preserve_leading_space =
					matches!(previous_node, Some(LayoutNode::Matrix { .. })) && sliced.starts_with(char::is_whitespace);
				let preserve_trailing_space =
					matches!(node, LayoutNode::Matrix { .. }) && sliced.ends_with(char::is_whitespace);
				let text = if !trimmed.is_empty() {
					format!(
						"{}{}{}",
						if preserve_leading_space { " " } else { "" },
						trimmed,
						if preserve_trailing_space { " " } else { "" }
					)
				} else if preserve_leading_space || preserve_trailing_space {
					" ".to_string()
				} else {
					String::new()
				};
				layouts.push(Layout {
					width: visible_width(&text),
					lines: vec![text],
					baseline: 0,
				});
			}
			match node {
				LayoutNode::Fraction { numerator, denominator } => {
					let numerator = render_layout(numerator, nodes);
					let denominator = render_layout(denominator, nodes);
					let content_width = numerator.width.max(denominator.width).max(1);
					let width = content_width + 2;
					let mut lines: Vec<String> = numerator
						.lines
						.iter()
						.map(|line| pad_layout_line(line, width, true))
						.collect();
					lines.push(format!(" {} ", "─".repeat(content_width)));
					lines.extend(denominator.lines.iter().map(|line| pad_layout_line(line, width, true)));
					layouts.push(Layout {
						lines,
						width,
						baseline: numerator.lines.len(),
					});
				}
				LayoutNode::Operator { operator, lower, upper } => {
					let content_width = visible_width(operator)
						.max(lower.as_deref().map(visible_width).unwrap_or(0))
						.max(upper.as_deref().map(visible_width).unwrap_or(0));
					let mut lines: Vec<String> = Vec::new();
					if let Some(upper) = upper {
						lines.push(format!("{} ", pad_layout_line(upper, content_width, true)));
					}
					lines.push(format!("{} ", pad_layout_line(operator, content_width, true)));
					if let Some(lower) = lower {
						lines.push(format!("{} ", pad_layout_line(lower, content_width, true)));
					}
					layouts.push(Layout {
						lines,
						width: content_width + 1,
						baseline: if upper.is_none() { 0 } else { 1 },
					});
				}
				LayoutNode::Script { lower, upper } => {
					let upper_layout = upper.as_deref().map(|upper| render_layout(upper, nodes));
					let lower_layout = lower.as_deref().map(|lower| render_layout(lower, nodes));
					let width = upper_layout
						.as_ref()
						.map(|layout| layout.width)
						.unwrap_or(0)
						.max(lower_layout.as_ref().map(|layout| layout.width).unwrap_or(0));
					let mut lines: Vec<String> = Vec::new();
					if let Some(upper_layout) = &upper_layout {
						lines.extend(
							upper_layout
								.lines
								.iter()
								.map(|line| pad_layout_line(line, width, false)),
						);
					}
					lines.push(" ".repeat(width));
					if let Some(lower_layout) = &lower_layout {
						lines.extend(
							lower_layout
								.lines
								.iter()
								.map(|line| pad_layout_line(line, width, false)),
						);
					}
					layouts.push(Layout {
						lines,
						width,
						baseline: upper_layout.as_ref().map(|layout| layout.lines.len()).unwrap_or(0),
					});
				}
				LayoutNode::Matrix { lines, baseline } => {
					let width = lines.iter().map(|line| visible_width(line)).max().unwrap_or(0);
					layouts.push(Layout {
						lines: lines.iter().map(|line| pad_layout_line(line, width, false)).collect(),
						width,
						baseline: *baseline,
					});
				}
			}
			position = index + length;
			previous_node = Some(node);
		}
		if position < characters.len() {
			let sliced: String = characters[position..].iter().collect();
			let trimmed = if previous_node.is_some() {
				sliced.trim_start()
			} else {
				sliced.as_str()
			};
			let text = if matches!(previous_node, Some(LayoutNode::Matrix { .. }))
				&& sliced.starts_with(char::is_whitespace)
			{
				format!(" {}", trimmed)
			} else {
				trimmed.to_string()
			};
			layouts.push(Layout {
				width: visible_width(&text),
				lines: vec![text],
				baseline: 0,
			});
		}
		let line_layout = join_layouts(&layouts);
		if rendered_lines.is_empty() {
			first_baseline = line_layout.baseline;
		}
		rendered_lines.extend(line_layout.lines);
	}
	Layout {
		width: rendered_lines.iter().map(|line| visible_width(line)).max().unwrap_or(0),
		lines: rendered_lines,
		baseline: first_baseline,
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptKind {
	Sub,
	Sup,
}

struct LatexParser<'a> {
	source: Vec<char>,
	layout_nodes: &'a mut Vec<LayoutNode>,
	display: bool,
	position: usize,
	supported: bool,
	stack_fractions: bool,
	script_depth: usize,
}

impl<'a> LatexParser<'a> {
	fn new(source: &str, layout_nodes: &'a mut Vec<LayoutNode>, display: bool) -> Self {
		Self {
			source: source.chars().collect(),
			layout_nodes,
			display,
			position: 0,
			supported: true,
			stack_fractions: true,
			script_depth: 0,
		}
	}

	fn render(&mut self) -> Option<String> {
		let rendered = self.parse_sequence(None);
		if !self.supported || self.position != self.source.len() {
			return None;
		}
		Some(normalize_output(&rendered))
	}

	fn char_at(&self, position: usize) -> Option<char> {
		self.source.get(position).copied()
	}

	fn push_layout(&mut self, node: LayoutNode) -> String {
		self.layout_nodes.push(node);
		let index = self.layout_nodes.len() - 1;
		format!("{}{}{}", LAYOUT_MARKER_START, index, LAYOUT_MARKER_END)
	}

	fn parse_sequence(&mut self, end_character: Option<char>) -> String {
		let mut result = String::new();
		while self.position < self.source.len() {
			let character = self.source[self.position];
			if let Some(end) = end_character
				&& character == end
			{
				self.position += 1;
				return result;
			}

			if character == '}' {
				self.supported = false;
				return result;
			}

			if character == '{' {
				self.position += 1;
				result.push_str(&self.parse_sequence(Some('}')));
				continue;
			}

			if character == '\\' {
				let command = self.parse_command();
				if command == NEGATIVE_SPACE.to_string() {
					result = result.trim_end().to_string();
					if result.ends_with(NAMED_OPERATOR_END) {
						result.truncate(result.len() - NAMED_OPERATOR_END.len_utf8());
					}
				} else {
					result.push_str(&command);
				}
				continue;
			}

			if character == '^' || character == '_' {
				self.position += 1;
				result = result.trim_end().to_string();
				let script = self.parse_scripts(character);
				if result.ends_with(NAMED_OPERATOR_END) {
					result.truncate(result.len() - NAMED_OPERATOR_END.len_utf8());
					result.push_str(&script);
					result.push(NAMED_OPERATOR_END);
				} else {
					result.push_str(&script);
				}
				continue;
			}

			if character.is_whitespace() {
				result.push_str(&self.parse_whitespace());
				continue;
			}

			if character == '=' || character == '<' || character == '>' {
				result = format!("{} {} ", result.trim_end(), character);
				self.position += 1;
				continue;
			}

			if character == '&' {
				self.position += 1;
				continue;
			}

			if character == '~' {
				self.position += 1;
				result.push(' ');
				continue;
			}

			if character == '.'
				&& let Some(node_index) = trailing_layout_marker(&result)
				&& let Some(LayoutNode::Matrix { lines, .. }) = self.layout_nodes.get_mut(node_index)
				&& let Some(last_line) = lines.last_mut()
			{
				last_line.push(character);
				self.position += 1;
				continue;
			}

			result.push(character);
			self.position += 1;
		}

		if end_character.is_some() {
			self.supported = false;
		}
		result
	}

	fn parse_scripts(&mut self, initial_marker: char) -> String {
		let mut sub: Option<String> = None;
		let mut sup: Option<String> = None;
		let mut order: Vec<ScriptKind> = Vec::new();

		let (kind, value) = self.parse_script_marker(initial_marker);
		match kind {
			ScriptKind::Sub => sub = Some(value),
			ScriptKind::Sup => sup = Some(value),
		}
		order.push(kind);

		let mut next_position = self.position;
		while next_position < self.source.len() && self.source[next_position].is_whitespace() {
			next_position += 1;
		}
		if let Some(next_marker) = self.char_at(next_position)
			&& (next_marker == '^' || next_marker == '_')
			&& next_marker != initial_marker
		{
			self.position = next_position + 1;
			let (kind, value) = self.parse_script_marker(next_marker);
			match kind {
				ScriptKind::Sub => sub = Some(value),
				ScriptKind::Sup => sup = Some(value),
			}
			order.push(kind);
		}

		let sub_unicode = sub.as_deref().and_then(|value| format_unicode_script(value, false));
		let sup_unicode = sup.as_deref().and_then(|value| format_unicode_script(value, true));

		let can_use_layout = ![sub.as_deref(), sup.as_deref()].iter().any(|value| {
			value.is_some_and(|value| {
				value.contains('/')
					|| (!value.contains(LAYOUT_MARKER_START)
						&& value.chars().count() > 1
						&& !value.chars().any(|c| c.is_ascii_uppercase() || c == '*' || c == '∗'))
			})
		});
		let needs_layout = self.display
			&& can_use_layout
			&& (self.script_depth > 0
				|| (sub.is_some() && sub_unicode.is_none())
				|| (sup.is_some() && sup_unicode.is_none()));
		if !needs_layout {
			let mut result = String::new();
			for kind in order {
				match kind {
					ScriptKind::Sub => result.push_str(
						sub_unicode
							.clone()
							.unwrap_or_else(|| format_script(sub.as_deref().unwrap_or(""), false))
							.as_str(),
					),
					ScriptKind::Sup => result.push_str(
						sup_unicode
							.clone()
							.unwrap_or_else(|| format_script(sup.as_deref().unwrap_or(""), true))
							.as_str(),
					),
				}
			}
			return result;
		}

		self.push_layout(LayoutNode::Script {
			lower: sub.as_deref().map(normalize_output),
			upper: sup.as_deref().map(normalize_output),
		})
	}

	fn parse_script_marker(&mut self, marker: char) -> (ScriptKind, String) {
		let kind = if marker == '_' {
			ScriptKind::Sub
		} else {
			ScriptKind::Sup
		};
		self.script_depth += 1;
		let value = self.parse_required_argument(false);
		self.script_depth -= 1;
		(kind, value)
	}

	fn parse_whitespace(&mut self) -> String {
		while self.position < self.source.len() && self.source[self.position].is_whitespace() {
			self.position += 1;
		}
		" ".to_string()
	}

	fn parse_command(&mut self) -> String {
		self.position += 1;
		if self.position >= self.source.len() {
			self.supported = false;
			return String::new();
		}

		let command: String;
		let first = self.source[self.position];
		if first == '\n' || first == '\r' {
			self.position += 1;
			if first == '\r' && self.char_at(self.position) == Some('\n') {
				self.position += 1;
			}
			return " ".to_string();
		}
		if first.is_ascii_alphabetic() {
			let start = self.position;
			while self.position < self.source.len() && self.source[self.position].is_ascii_alphabetic() {
				self.position += 1;
			}
			command = self.source[start..self.position].iter().collect();
		} else {
			command = first.to_string();
			self.position += 1;
		}

		if command == "\\" {
			return "\n".to_string();
		}
		if contains(SPACING_COMMANDS, &command) {
			return " ".to_string();
		}
		if contains(NEGATIVE_SPACING_COMMANDS, &command) {
			return NEGATIVE_SPACE.to_string();
		}
		if contains(FONT_SWITCH_COMMANDS, &command) {
			while self.position < self.source.len() && self.source[self.position].is_whitespace() {
				self.position += 1;
			}
			return String::new();
		}
		if contains(IGNORED_COMMANDS, &command) {
			return String::new();
		}
		if matches!(command.as_str(), "{" | "}" | "$" | "%" | "#" | "_" | "&") {
			return command;
		}
		if command == "|" {
			return "‖".to_string();
		}
		if command == "not" {
			let value = self.parse_required_argument(false).trim().to_string();
			if let Some(negated) = lookup(NEGATED_SYMBOLS, &value) {
				return format!(" {} ", negated);
			}
			let characters: Vec<char> = value.chars().collect();
			if characters.is_empty() {
				self.supported = false;
				return String::new();
			}
			let first = characters[0];
			let rest: String = characters[1..].iter().collect();
			return format!(" {}\u{0338}{} ", first, rest);
		}
		if contains(LIMIT_OPERATORS, &command) {
			return self.parse_operator(&command, false, true, true);
		}

		if let Some(symbol) = lookup(SYMBOLS, &command) {
			if contains(DISPLAY_LIMIT_SYMBOLS, &command) {
				return self.parse_operator(symbol, true, true, false);
			}
			return if command == "cdot" || command == "times" || contains(RELATION_COMMANDS, &command) {
				format!(" {} ", symbol)
			} else {
				symbol.to_string()
			};
		}
		if contains(NAMED_OPERATORS, &command) {
			return format!("{}{}{}", NAMED_OPERATOR_START, command, NAMED_OPERATOR_END);
		}
		if contains(SIZE_COMMANDS, &command) {
			return String::new();
		}
		if command == "left" || command == "middle" || command == "right" {
			if self.char_at(self.position) == Some('.') {
				self.position += 1;
			}
			return String::new();
		}
		if command == "frac" || command == "dfrac" || command == "tfrac" {
			let should_stack = self.display && self.stack_fractions && command != "tfrac";
			let numerator = self.parse_required_argument(!should_stack);
			let denominator = self.parse_required_argument(!should_stack);
			if should_stack {
				return self.push_layout(LayoutNode::Fraction {
					numerator: normalize_output(&numerator),
					denominator: normalize_output(&denominator),
				});
			}
			return format_fraction(&numerator, &denominator);
		}
		if command == "sqrt" {
			let degree = self.parse_optional_argument().map(|value| value.trim().to_string());
			let value = self.parse_required_argument(true);
			return match degree.as_deref() {
				None | Some("2") => format_root(&value, "√"),
				Some("3") => format_root(&value, "∛"),
				Some("4") => format_root(&value, "∜"),
				Some(degree) => format!("{}{}", format_script(degree, true), format_root(&value, "√")),
			};
		}
		if command == "boxed" || command == "fbox" {
			let value = self.parse_required_argument(true);
			return format!("[{}]", value.trim());
		}
		if command == "binom" || command == "dbinom" || command == "tbinom" {
			let numerator = self.parse_required_argument(true);
			let denominator = self.parse_required_argument(true);
			return format!("({} choose {})", numerator, denominator);
		}
		if let Some(accent) = lookup(ACCENTS, &command) {
			let value = self.parse_required_argument(true);
			let characters: Vec<char> = value.chars().collect();
			return if characters.len() == 1 {
				format!("{}{}", value, accent)
			} else {
				format!("{}({})", command, value)
			};
		}
		if command == "mathbb" {
			let value = self.parse_required_argument(true);
			let mut mapped = String::new();
			for character in value.chars() {
				match lookup(BLACKBOARD, &character.to_string()) {
					Some(replacement) => mapped.push_str(replacement),
					None => mapped.push(character),
				}
			}
			return mapped;
		}
		if command == "operatorname" {
			let starred = self.char_at(self.position) == Some('*');
			if starred {
				self.position += 1;
			}
			let operator = normalize_output(&self.parse_required_argument(true)).trim().to_string();
			return self.parse_operator(&operator, false, starred, true);
		}
		if command == "mod" || command == "bmod" {
			return " mod ".to_string();
		}
		if command == "pmod" || command == "pod" {
			let value = self.parse_required_argument(true).trim().to_string();
			return if command == "pmod" {
				format!(" (mod {})", value)
			} else {
				format!(" ({})", value)
			};
		}
		if command == "overset" || command == "stackrel" {
			let upper = self.parse_required_argument(true);
			let value = self.parse_required_argument(true).trim().to_string();
			return format!("{}{}", value, format_script(&upper, true));
		}
		if command == "underset" {
			let lower = self.parse_required_argument(true);
			let value = self.parse_required_argument(true).trim().to_string();
			return format!("{}{}", value, format_script(&lower, false));
		}
		if contains(PLAIN_WRAPPERS, &command) {
			let value = self.parse_required_argument(true);
			return if command.starts_with("text") || command == "mbox" {
				value
			} else {
				value.trim().to_string()
			};
		}
		if command == "begin" {
			return self.parse_environment();
		}
		if command == "end" {
			self.supported = false;
			return String::new();
		}

		self.supported = false;
		format!("\\{}", command)
	}

	fn parse_operator(
		&mut self,
		operator: &str,
		inline_lower_script: bool,
		display_limits: bool,
		spaced: bool,
	) -> String {
		let mut use_display_limits = display_limits;
		let mut modifier_position = self.position;
		while modifier_position < self.source.len() && matches!(self.source[modifier_position], ' ' | '\t') {
			modifier_position += 1;
		}
		if let Some(modifier) = self.match_limits_modifier(modifier_position) {
			use_display_limits = modifier.0;
			self.position = modifier.1;
		}

		let mut lower: Option<String> = None;
		let mut upper: Option<String> = None;
		loop {
			let mut script_position = self.position;
			while script_position < self.source.len() && matches!(self.source[script_position], ' ' | '\t') {
				script_position += 1;
			}
			let kind = match self.char_at(script_position) {
				Some('_') => '_',
				Some('^') => '^',
				_ => break,
			};
			self.position = script_position + 1;
			let value = normalize_output(&self.parse_required_argument(false)).replace(' ', "");
			if kind == '_' {
				if lower.is_some() {
					self.supported = false;
				}
				lower = Some(value);
			} else {
				if upper.is_some() {
					self.supported = false;
				}
				upper = Some(value);
			}
		}

		if self.display && use_display_limits && (lower.is_some() || upper.is_some()) {
			return self.push_layout(LayoutNode::Operator {
				operator: operator.to_string(),
				lower,
				upper,
			});
		}

		let mut rendered = operator.to_string();
		if let Some(lower) = &lower {
			rendered.push_str(&if inline_lower_script {
				format_script(lower, false)
			} else {
				format!("[{}]", lower)
			});
		}
		if let Some(upper) = &upper {
			rendered.push_str(&format_script(upper, true));
		}
		if spaced { format!(" {} ", rendered) } else { rendered }
	}

	/// Matches `\\(limits|nolimits)(?![A-Za-z])` at `position`, returning (useLimits, end).
	fn match_limits_modifier(&self, position: usize) -> Option<(bool, usize)> {
		let rest: String = self.source[position.min(self.source.len())..].iter().collect();
		for (name, use_limits) in [("\\limits", true), ("\\nolimits", false)] {
			if let Some(after) = rest.strip_prefix(name) {
				let blocked = after.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
				if !blocked {
					return Some((use_limits, position + name.chars().count()));
				}
			}
		}
		None
	}

	fn parse_required_argument(&mut self, stack_fractions: bool) -> String {
		let previous_stack_fractions = self.stack_fractions;
		self.stack_fractions = previous_stack_fractions && stack_fractions;
		let value = self.parse_required_argument_value();
		self.stack_fractions = previous_stack_fractions;
		value
	}

	fn parse_required_argument_value(&mut self) -> String {
		while self.position < self.source.len() && self.source[self.position].is_whitespace() {
			self.position += 1;
		}
		if self.position >= self.source.len() {
			self.supported = false;
			return String::new();
		}
		if self.source[self.position] == '{' {
			self.position += 1;
			return self.parse_sequence(Some('}'));
		}
		if self.source[self.position] == '\\' {
			return self.parse_command();
		}
		let value = self.source[self.position];
		self.position += 1;
		value.to_string()
	}

	fn parse_optional_argument(&mut self) -> Option<String> {
		while self.position < self.source.len() && matches!(self.source[self.position], ' ' | '\t') {
			self.position += 1;
		}
		if self.char_at(self.position) != Some('[') {
			return None;
		}
		let mut end = self.position + 1;
		while end < self.source.len() && self.source[end] != ']' {
			end += 1;
		}
		if end >= self.source.len() {
			self.supported = false;
			return None;
		}
		let value: String = self.source[self.position + 1..end].iter().collect();
		self.position = end + 1;
		Some(self.render_nested(&value, true))
	}

	fn read_raw_group(&mut self) -> Option<String> {
		while self.position < self.source.len() && matches!(self.source[self.position], ' ' | '\t') {
			self.position += 1;
		}
		if self.char_at(self.position) != Some('{') {
			self.supported = false;
			return None;
		}

		self.position += 1;
		let start = self.position;
		let mut depth = 1i32;
		while self.position < self.source.len() {
			let character = self.source[self.position];
			if character == '\\' {
				self.position += 2;
				continue;
			}
			if character == '{' {
				depth += 1;
			}
			if character == '}' {
				depth -= 1;
			}
			if depth == 0 {
				let value: String = self.source[start..self.position].iter().collect();
				self.position += 1;
				return Some(value);
			}
			self.position += 1;
		}
		self.supported = false;
		None
	}

	fn split_environment_rows(body: &str) -> Vec<String> {
		let characters: Vec<char> = body.chars().collect();
		let mut rows = Vec::new();
		let mut current = String::new();
		let mut index = 0usize;
		while index < characters.len() {
			if characters[index] == '\\' && characters.get(index + 1) == Some(&'\\') {
				index += 2;
				if characters.get(index) == Some(&'[') {
					let mut close = index + 1;
					let mut valid = true;
					while close < characters.len() && characters[close] != ']' {
						if characters[close] == '\n' {
							valid = false;
							break;
						}
						close += 1;
					}
					if valid && close < characters.len() {
						index = close + 1;
					}
				}
				rows.push(std::mem::take(&mut current));
				continue;
			}
			current.push(characters[index]);
			index += 1;
		}
		rows.push(current);
		rows
	}

	fn parse_environment(&mut self) -> String {
		let environment = match self.read_raw_group() {
			Some(environment) => environment,
			None => return String::new(),
		};
		let end_marker = format!("\\end{{{}}}", environment);
		let rest: String = self.source[self.position..].iter().collect();
		let end = match rest.find(&end_marker) {
			Some(offset) => self.position + rest[..offset].chars().count(),
			None => {
				self.supported = false;
				return String::new();
			}
		};
		let body: String = self.source[self.position..end].iter().collect();
		self.position = end + end_marker.chars().count();

		if environment == "equation" || environment == "equation*" || environment == "displaymath" {
			return self.render_nested(&body, true).trim().to_string();
		}

		if matches!(
			environment.as_str(),
			"aligned"
				| "align" | "align*"
				| "alignedat"
				| "alignat" | "alignat*"
				| "gather" | "gathered"
				| "multline" | "multline*"
				| "split"
		) {
			let aligned_at = matches!(environment.as_str(), "alignedat" | "alignat" | "alignat*");
			let aligned_body = if aligned_at {
				strip_leading_braced_group(&body)
			} else {
				body.clone()
			};
			return Self::split_environment_rows(&aligned_body)
				.iter()
				.map(|row| {
					let cells: Vec<&str> = row.split('&').collect();
					let source = if aligned_at {
						let groups = cells.len().div_ceil(2);
						(0..groups)
							.map(|index| {
								let start = index * 2;
								let end = (start + 2).min(cells.len());
								cells[start..end].concat()
							})
							.collect::<Vec<String>>()
							.join(" ")
					} else {
						cells.concat()
					};
					self.render_nested(&source, true).trim().to_string()
				})
				.filter(|line| !line.is_empty())
				.collect::<Vec<String>>()
				.join("\n");
		}

		if environment == "cases" || environment == "cases*" {
			return self.render_cases(&body);
		}

		if matches!(
			environment.as_str(),
			"array" | "matrix" | "smallmatrix" | "pmatrix" | "bmatrix" | "Bmatrix" | "vmatrix" | "Vmatrix"
		) {
			let matrix_body = if environment == "array" {
				strip_leading_braced_group(&body)
			} else {
				body.clone()
			};
			return self.render_matrix(&environment, &matrix_body);
		}

		self.supported = false;
		body
	}

	fn render_cases(&mut self, body: &str) -> String {
		let rows: Vec<Vec<String>> = Self::split_environment_rows(body)
			.iter()
			.map(|row| {
				row.split('&')
					.map(|cell| self.render_nested(cell, false).trim().to_string())
					.collect::<Vec<String>>()
			})
			.filter(|row| row.iter().any(|cell| !cell.is_empty()))
			.collect();
		let value_width = rows
			.iter()
			.map(|row| visible_width(&strip_trailing_comma(row.first().map(String::as_str).unwrap_or(""))))
			.max()
			.unwrap_or(0);
		let contents: Vec<String> = rows
			.iter()
			.map(|row| {
				let value = strip_trailing_comma(row.first().map(String::as_str).unwrap_or(""));
				let condition = row.get(1).map(String::as_str).unwrap_or("");
				if condition.is_empty() {
					return value;
				}
				let condition_prefix = if starts_with_case_condition(condition) {
					" "
				} else {
					" if "
				};
				format!(
					"{}{}{}{}",
					value,
					PROTECTED_SPACE
						.to_string()
						.repeat(value_width.saturating_sub(visible_width(&value))),
					condition_prefix,
					condition
				)
			})
			.collect();
		if contents.len() <= 1 {
			return contents
				.first()
				.map(|content| format!("⎧ {}", content))
				.unwrap_or_default();
		}

		let middle = contents.len() / 2;
		let mut visual_rows: Vec<Option<String>> = contents.iter().cloned().map(Some).collect();
		if contents.len() % 2 == 0 {
			visual_rows.insert(middle, None);
		}
		let lines: Vec<String> = visual_rows
			.iter()
			.enumerate()
			.map(|(index, content)| {
				let delimiter = if index == 0 {
					"⎧"
				} else if index == visual_rows.len() - 1 {
					"⎩"
				} else {
					"⎨"
				};
				match content {
					Some(content) => format!("{} {}", delimiter, content),
					None => delimiter.to_string(),
				}
			})
			.collect();
		self.push_layout(LayoutNode::Matrix {
			lines,
			baseline: middle,
		})
	}

	fn render_matrix(&mut self, environment: &str, body: &str) -> String {
		let matrix: Vec<Vec<String>> = Self::split_environment_rows(body)
			.iter()
			.map(|row| {
				row.split('&')
					.map(|cell| self.render_nested(cell, false).trim().to_string())
					.collect::<Vec<String>>()
			})
			.filter(|row| row.iter().any(|cell| !cell.is_empty()))
			.collect();
		let column_count = matrix.iter().map(Vec::len).max().unwrap_or(0);
		let column_widths: Vec<usize> = (0..column_count)
			.map(|column| {
				matrix
					.iter()
					.map(|row| visible_width(row.get(column).map(String::as_str).unwrap_or("")))
					.max()
					.unwrap_or(0)
			})
			.collect();
		let rows: Vec<String> = matrix
			.iter()
			.map(|row| {
				(0..column_count)
					.map(|column| {
						let cell = row.get(column).map(String::as_str).unwrap_or("");
						format!(
							"{}{}",
							cell,
							PROTECTED_SPACE.to_string().repeat(
								column_widths
									.get(column)
									.copied()
									.unwrap_or(0)
									.saturating_sub(visible_width(cell))
							)
						)
					})
					.collect::<Vec<String>>()
					.join(" │ ")
			})
			.collect();

		let lines: Vec<String>;
		if matches!(environment, "array" | "matrix" | "smallmatrix") {
			lines = rows;
		} else {
			let delimiter: Option<[&str; 6]> = match environment {
				"pmatrix" => Some(["⎛", "⎞", "⎜", "⎟", "⎝", "⎠"]),
				"bmatrix" => Some(["⎡", "⎤", "⎢", "⎥", "⎣", "⎦"]),
				"Bmatrix" => Some(["⎧", "⎫", "⎨", "⎬", "⎩", "⎭"]),
				"vmatrix" => Some(["│", "│", "│", "│", "│", "│"]),
				"Vmatrix" => Some(["║", "║", "║", "║", "║", "║"]),
				_ => None,
			};
			let delimiter = match delimiter {
				Some(delimiter) => delimiter,
				None => {
					self.supported = false;
					return rows.join("\n");
				}
			};
			lines = rows
				.iter()
				.enumerate()
				.map(|(index, row)| {
					let left = if index == 0 {
						delimiter[0]
					} else if index == rows.len() - 1 {
						delimiter[4]
					} else {
						delimiter[2]
					};
					let right = if index == 0 {
						delimiter[1]
					} else if index == rows.len() - 1 {
						delimiter[5]
					} else {
						delimiter[3]
					};
					format!("{} {} {}", left, row, right)
				})
				.collect();
		}

		if lines.len() <= 1 {
			return lines.first().cloned().unwrap_or_default();
		}
		self.push_layout(LayoutNode::Matrix { lines, baseline: 0 })
	}

	fn render_nested(&mut self, source: &str, stack_fractions: bool) -> String {
		let display = self.display && stack_fractions;
		let mut nested = LatexParser::new(source, self.layout_nodes, display);
		let rendered = nested.render();
		match rendered {
			Some(rendered) => rendered,
			None => {
				self.supported = false;
				source.to_string()
			}
		}
	}
}

fn strip_leading_braced_group(body: &str) -> String {
	let trimmed = body.trim_start();
	if let Some(rest) = trimmed.strip_prefix('{')
		&& let Some(close) = rest.find('}')
	{
		return rest[close + 1..].trim_start().to_string();
	}
	body.to_string()
}

fn strip_trailing_comma(value: &str) -> String {
	let mut result = value;
	while let Some(stripped) = result.strip_suffix(',') {
		result = stripped.trim_end_matches(char::is_whitespace);
	}
	result.to_string()
}

fn starts_with_case_condition(condition: &str) -> bool {
	let lower = condition.to_ascii_lowercase();
	["if", "when", "for", "otherwise"].iter().any(|keyword| {
		lower.starts_with(keyword)
			&& lower[keyword.len()..]
				.chars()
				.next()
				.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
	})
}

/// Options for [`render_latex`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderLatexOptions {
	/// Stack fractions and operator limits vertically for display math (default: false).
	pub display: bool,
}

/// Render a basic LaTeX math expression as terminal-friendly Unicode text.
/// Returns `None` when the expression contains unsupported or malformed syntax.
pub fn render_latex(source: &str) -> Option<String> {
	render_latex_with_options(source, RenderLatexOptions::default())
}

/// Render a LaTeX expression with explicit options.
pub fn render_latex_with_options(source: &str, options: RenderLatexOptions) -> Option<String> {
	let mut layout_nodes: Vec<LayoutNode> = Vec::new();
	let rendered = {
		let mut parser = LatexParser::new(source, &mut layout_nodes, options.display);
		parser.render()?
	};
	if layout_nodes.is_empty() {
		return Some(rendered.replace(PROTECTED_SPACE, " "));
	}
	let lines = render_layout(&rendered, &layout_nodes).lines;
	let indentation = lines
		.iter()
		.filter(|line| !line.trim().is_empty())
		.map(|line| line.len() - line.trim_start().len())
		.min()
		.unwrap_or(usize::MAX);
	Some(
		lines
			.iter()
			.map(|line| line.get(indentation..).unwrap_or("").trim_end())
			.collect::<Vec<&str>>()
			.join("\n")
			.trim_end()
			.replace(PROTECTED_SPACE, " "),
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn r(source: &str) -> Option<String> {
		render_latex(source)
	}

	fn rd(source: &str) -> Option<String> {
		render_latex_with_options(source, RenderLatexOptions { display: true })
	}

	fn cases(cases: &[(&str, &str)]) {
		for (source, expected) in cases {
			assert_eq!(r(source).as_deref(), Some(*expected), "source: {:?}", source);
		}
	}

	#[test]
	fn renders_jacobian_session_expressions() {
		cases(&[
			(r"\mathbb{C}^3 \to \mathbb{C}^3", "ℂ³ → ℂ³"),
			(
				r"\{3x+2y,\; 27x^2-4z-1,\; x(x-1)(x+1)\} \quad\Rightarrow\quad x \in \{0, \pm 1\},",
				"{3x+2y, 27x²-4z-1, x(x-1)(x+1)} ⇒ x ∈ {0, ± 1},",
			),
			(r"F_1 = -\frac{1}{4x^2}.", "F₁ = -1/(4x²)."),
			("-2", "-2"),
			("(1,-3/2,13/2)", "(1,-3/2,13/2)"),
			(
				r"\{(0,0,-1/4), (1,-3/2,13/2), (-1,3/2,13/2)\}",
				"{(0,0,-1/4), (1,-3/2,13/2), (-1,3/2,13/2)}",
			),
			(r"\{y - p(x),\; q(x)\}", "{y - p(x), q(x)}"),
			(r"\deg q = 3", "deg q = 3"),
			(
				r"[\mathbb{C}(x,y,z):\mathbb{C}(F_1,F_2,F_3)] = 3",
				"[ℂ(x,y,z):ℂ(F₁,F₂,F₃)] = 3",
			),
			("G = u^2 z + y^2(4+3xy)", "G = u² z + y²(4+3xy)"),
			("F_2 = F_3 = 0", "F₂ = F₃ = 0"),
			(r"\mathbb{C}^*", "ℂ^*"),
			(
				r"s \mapsto (s,\, -\tfrac{3}{2s},\, \tfrac{13}{2s^2})",
				"s ↦ (s, -3/(2s), 13/(2s²))",
			),
			(r"p_\pm", "p_±"),
			(r"s \to \infty", "s → ∞"),
			(
				r"\mathrm{diag}(-1/2,1,1),\quad F_{\rm intrinsic}(\lambda)",
				"diag(-1/2,1,1), F_intrinsic(λ)",
			),
		]);
	}

	#[test]
	fn renders_satellite_session_expressions() {
		cases(&[
			(
				r"E \approx \frac{0.1\ \text{lux}}{100\ \text{lm/W}} = 0.001\ \text{W/m}^2",
				"E ≈ (0.1 lux)/(100 lm/W) = 0.001 W/m²",
			),
			(
				r"\boxed{1\ \text{milliwatt per square metre}}",
				"[1 milliwatt per square metre]",
			),
			(r"5\ \text{km}^2 = 5{,}000{,}000\ \text{m}^2", "5 km² = 5,000,000 m²"),
			(
				"P_{\\text{light}} = 0.001 \\times 5{,}000{,}000\n= \\boxed{5{,}000\\ \\text{W}}",
				"P_light = 0.001 × 5,000,000 = [5,000 W]",
			),
			(
				r"1\ \text{kW} \times \frac{1}{3600}\ \text{hour}
= \boxed{0.28\ \text{Wh}}",
				"1 kW × 1/3600 hour = [0.28 Wh]",
			),
		]);
	}

	#[test]
	fn renders_aligned_and_matrix_sessions() {
		cases(&[
			(
				r"\det\!\left(\frac{\partial(F_1,F_2,F_3)}{\partial(x,y,z)}\right)=-2.",
				"det((∂(F₁,F₂,F₃))/(∂(x,y,z))) = -2.",
			),
			(
				"\\begin{aligned}\nF(0,0,-\\tfrac14)&=(-\\tfrac14,0,0),\\\\\nF(1,-\\tfrac32,\\tfrac{13}2)&=(-\\tfrac14,0,0),\\\\\nF(-1,\\tfrac32,\\tfrac{13}2)&=(-\\tfrac14,0,0).\n\\end{aligned}",
				"F(0,0,-1/4) = (-1/4,0,0),\nF(1,-3/2,13/2) = (-1/4,0,0),\nF(-1,3/2,13/2) = (-1/4,0,0).",
			),
			("F=(F_1,F_2,F_3)", "F = (F₁,F₂,F₃)"),
			(r"f_1^{\text{ut}}, f_2^{\text{ut}}", "f₁ᵘᵗ, f₂ᵘᵗ"),
			(r"\mathbb{C}^n \to \mathbb{C}^n", "ℂⁿ → ℂⁿ"),
		]);
		assert_eq!(r(r"J = 1").as_deref(), Some("J = 1"));
		assert_eq!(
			r(r"\begin{pmatrix}
\frac{\partial f_1}{\partial x} & \frac{\partial f_1}{\partial y} & \frac{\partial f_1}{\partial z} \\
\frac{\partial f_2}{\partial x} & \frac{\partial f_2}{\partial y} & \frac{\partial f_2}{\partial z} \\
\frac{\partial f_3}{\partial x} & \frac{\partial f_3}{\partial y} & \frac{\partial f_3}{\partial z}
\end{pmatrix}")
			.as_deref(),
			Some(
				"⎛ (∂ f₁)/(∂ x) │ (∂ f₁)/(∂ y) │ (∂ f₁)/(∂ z) ⎞\n⎜ (∂ f₂)/(∂ x) │ (∂ f₂)/(∂ y) │ (∂ f₂)/(∂ z) ⎟\n⎝ (∂ f₃)/(∂ x) │ (∂ f₃)/(∂ y) │ (∂ f₃)/(∂ z) ⎠"
			)
		);
	}

	#[test]
	fn renders_extended_formulas() {
		cases(&[
			(r"e^{i\pi}+1=0", "e^(iπ)+1 = 0"),
			(r"x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}", "x = (-b±√(b²-4ac))/(2a)"),
			(
				r"\int_0^\infty e^{-x^2}\,dx=\frac{\sqrt{\pi}}{2}",
				"∫₀^∞ e^(-x²) dx = (√π)/2",
			),
			(r"e^{i\theta}=\cos\theta+i\sin\theta", "e^(iθ) = cos θ+i sin θ"),
			(
				r"\sum_{n=1}^{\infty}\frac{1}{n^2}=\frac{\pi^2}{6}",
				"∑ₙ₌₁^∞1/(n²) = π²/6",
			),
			(r"\lim_{x\to 0}\frac{\sin x}{x}=1", "lim[x→0] (sin x)/x = 1"),
			(
				r"\lim_{n\to\infty}
\left(1+\frac{1}{n}\right)^n=e",
				"lim[n→∞] (1+1/n)ⁿ = e",
			),
			(
				r"\int_0^1 \frac{x^2}{1+x^3}\,dx
=\frac{1}{3}\ln 2",
				"∫₀¹ x²/(1+x³) dx = 1/3 ln 2",
			),
			(
				r"\sum_{k=1}^{n}\frac{k}{k+1}
=n+1-H_{n+1}",
				"∑ₖ₌₁ⁿk/(k+1) = n+1-Hₙ₊₁",
			),
			(
				r"\frac{
  1+\displaystyle\frac{1}{1+\frac{1}{x}}
}{
  1-\displaystyle\frac{1}{1-\frac{1}{x}}
}",
				"(1+1/(1+1/x))/(1-1/(1-1/x))",
			),
		]);
	}

	#[test]
	fn renders_common_symbols_roots_and_accents() {
		assert_eq!(
			r(r"\sum_{i=0}^n \alpha_i + \int_0^\infty e^{-x^2}\,dx = \sqrt{\pi}").as_deref(),
			Some("∑ᵢ₌₀ⁿ αᵢ + ∫₀^∞ e^(-x²) dx = √π")
		);
		assert_eq!(
			r(r"\binom{n}{k}+\vec{x}+\hat{y}+\overline{AB}").as_deref(),
			Some("(n choose k)+x⃗+ŷ+overline(AB)")
		);
		assert_eq!(
			r(r"\epsilon+\varepsilon+\varsigma+\varkappa+\oplus+\otimes+\therefore+\because").as_deref(),
			Some("ϵ+ε+ς+ϰ+⊕+⊗+∴+∵")
		);
		assert_eq!(r(r"A\not\subseteq B,\quad x\not\in X").as_deref(), Some("A ⊈ B, x ∉ X"));
		assert_eq!(
			r(r"\lvert{x}\rvert+\lVert{v}\rVert+\left.\frac{dy}{dx}\right|_{x=0}").as_deref(),
			Some("|x|+‖v‖+dy/(dx)|ₓ₌₀")
		);
		assert_eq!(
			r(r"\left\lbrace x \middle| x>0 \right\rbrace").as_deref(),
			Some("{ x | x > 0 }")
		);
		assert_eq!(
			r(r"\operatorname*{arg\,max}_{x\in X} f(x)").as_deref(),
			Some("arg max[x∈X] f(x)")
		);
		assert_eq!(
			r(r"a\bmod n,\quad a\equiv b\pmod n").as_deref(),
			Some("a mod n, a ≡ b (mod n)")
		);
		assert_eq!(
			r(r"\overset{!}{=}+\underset{n}{x}+\stackrel{def}{=}").as_deref(),
			Some("=^!+xₙ+=ᵈᵉᶠ")
		);
	}

	#[test]
	fn renders_indexed_roots_and_wrappers() {
		assert_eq!(
			r(r"\sqrt[2]{x}+\sqrt[3]{x}+\sqrt[4]{x}+\sqrt[n]{x}+\sqrt[k]{x+1}").as_deref(),
			Some("√x+∛x+∜x+ⁿ√x+ᵏ√(x+1)")
		);
		assert_eq!(
			r(r"\acute{x}+\grave{y}+\widehat{xyz}+\overrightarrow{AB}").as_deref(),
			Some("x́+ỳ+widehat(xyz)+overrightarrow(AB)")
		);
		assert_eq!(
			r(r"\textnormal{hello}+\mbox{world}+\boldsymbol{x}+{\rm roman}+{\bf bold}+{\it italic}+{\sf sans}+{\tt mono}+{\cal calligraphic}+{\sl slanted}").as_deref(),
			Some("hello+world+x+roman+bold+italic+sans+mono+calligraphic+slanted")
		);
	}

	#[test]
	fn renders_display_environments_and_matrices() {
		assert_eq!(
			r(r"\begin{equation}\begin{split}a&=b\\&=c\end{split}\end{equation}").as_deref(),
			Some("a = b\n= c")
		);
		assert_eq!(
			r(r"\begin{alignedat}{2}a&=b&\quad c&=d\\e&=f&g&=h\end{alignedat}").as_deref(),
			Some("a = b c = d\ne = f g = h")
		);
		assert_eq!(
			r(r"f(x)=\begin{cases}a & x<0 \\ b & \text{if }x=0 \\ c & \text{otherwise}\end{cases}").as_deref(),
			Some("       ⎧ a if x < 0\nf(x) = ⎨ b if x = 0\n       ⎩ c otherwise")
		);
		assert_eq!(
			r(r"\begin{pmatrix}1&200\\3000&4\end{pmatrix}").as_deref(),
			Some("⎛ 1    │ 200 ⎞\n⎝ 3000 │ 4   ⎠")
		);
		assert_eq!(
			r(r"f(x) = \begin{cases} x^{2} & x \geq 0 \\ -x & x < 0 \end{cases}").as_deref(),
			Some("       ⎧ x² if x ≥ 0\nf(x) = ⎨\n       ⎩ -x if x < 0")
		);
	}

	#[test]
	fn normalizes_relation_and_operator_spacing() {
		for source in ["x=y", "x =y", "x=\ny", "x\n=\ny"] {
			assert_eq!(r(source).as_deref(), Some("x = y"), "source: {:?}", source);
		}
		assert_eq!(r("x_{i=0}").as_deref(), Some("xᵢ₌₀"));
		assert_eq!(r(r"x\neq0").as_deref(), Some("x ≠ 0"));
		assert_eq!(r(r"A\to B").as_deref(), Some("A → B"));
		assert_eq!(r(r"\pi\cdot\frac{1}{\pi}").as_deref(), Some("π · 1/π"));
		assert_eq!(r(r"\sin\theta").as_deref(), Some("sin θ"));
		assert_eq!(r(r"\sin^2 x").as_deref(), Some("sin² x"));
		assert_eq!(r(r"-\sin\theta").as_deref(), Some("-sin θ"));
		assert_eq!(r(r"i\sin\theta").as_deref(), Some("i sin θ"));
		assert_eq!(r(r"\det(A)").as_deref(), Some("det(A)"));
		assert_eq!(r("a\\\r\nb").as_deref(), Some("a b"));
	}

	#[test]
	fn stacks_limits_and_fractions_in_display_mode() {
		assert_eq!(rd(r"\sum_{i=0}^n x_i").as_deref(), Some(" n\n ∑  xᵢ\ni=0"));
		assert_eq!(rd(r"\min_{x\in X} f(x)").as_deref(), Some("min f(x)\nx∈X"));
		assert_eq!(
			rd(r"\operatorname*{arg\,max}_{x\in X} f(x)").as_deref(),
			Some("arg max f(x)\n  x∈X")
		);
		assert_eq!(rd(r"\int\nolimits_0^1 f(x)\,dx").as_deref(), Some("∫₀¹ f(x) dx"));
		assert_eq!(rd(r"\int\limits_0^1 f(x)\,dx").as_deref(), Some("1\n∫ f(x) dx\n0"));
		assert_eq!(
			rd(r"x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}").as_deref(),
			Some("    -b±√(b²-4ac)\nx = ────────────\n         2a")
		);
		assert_eq!(rd(r"\frac{x^2+1}{x-1}").as_deref(), Some("x²+1\n────\nx-1"));
		assert_eq!(rd("\\frac{1}\n{2}").as_deref(), Some("1\n─\n2"));
	}

	#[test]
	fn keeps_nested_display_fractions_linear() {
		assert_eq!(
			rd(r"\frac{\frac{x^2+1}{x-1}-\frac{2x}{x+1}}{\frac{x}{x^2-1}}").as_deref(),
			Some("(x²+1)/(x-1)-2x/(x+1)\n─────────────────────\n      x/(x²-1)")
		);
		assert_eq!(
			rd(r"\lim_{x\to 0}\frac{\frac{\sin x}{x}-1}{\frac{e^x-1}{x}-1}=0").as_deref(),
			Some("     (sin x)/x-1\nlim  ─────────── = 0\nx→0  (eˣ-1)/x-1")
		);
		assert_eq!(rd(r"e^{\frac{1}{2}}+\tfrac{1}{2}").as_deref(), Some("e^(1/2)+1/2"));
	}

	#[test]
	fn returns_none_for_unsupported_or_malformed_input() {
		assert_eq!(r(r"x + \unknown{y}"), None);
		for source in [r"\frac{1}{x", "x}", r"\begin{matrix}1 & 2"] {
			assert_eq!(r(source), None, "source: {:?}", source);
		}
		// The reference implementation returns "x" for a trailing row break, although
		// latex.test.ts lists it among the malformed inputs; match the implementation.
		assert_eq!(r("x\\\\").as_deref(), Some("x"));
	}
}

#[cfg(test)]
mod oracle_tests {
	use super::{RenderLatexOptions, render_latex_with_options};

	#[test]
	fn matches_reference_oracle() {
		let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/latex_cases.json");
		let raw = std::fs::read_to_string(path).expect("latex fixture");
		let cases: Vec<serde_json::Value> = serde_json::from_str(&raw).expect("fixture json");
		let mut failures = Vec::new();
		for case in cases {
			let source = case["source"].as_str().unwrap_or("");
			for (key, display) in [("plain", false), ("display", true)] {
				let expected = case[key].as_str();
				let actual = render_latex_with_options(source, RenderLatexOptions { display });
				if actual.as_deref() != expected {
					failures.push(format!("{source:?} ({key}): expected {expected:?}, got {actual:?}"));
				}
			}
		}
		if !failures.is_empty() {
			panic!("{} latex mismatches\n{}", failures.len(), failures.join("\n"));
		}
	}
}
