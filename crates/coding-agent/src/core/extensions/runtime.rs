//! QuickJS runtime actor for loaded extensions.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rquickjs::loader::{Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Context, Ctx, Function, Module, Promise, Runtime};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::runner::{EventDispatch, ExtensionUiHost, HostSlots, SharedHostSlots};
use super::types::{
	EntryRendererInfo, ExtensionDiagnostic, ExtensionFlagInfo, ExtensionLoadSpec, ExtensionShortcutInfo,
	ExtensionSnapshot, LoadedExtension, MarkdownTransformerInfo, MessageRendererInfo, ProviderRegistrationInfo,
	RegisteredCommandInfo, RegisteredToolInfo, ToolRendererRegistrationInfo, VirtualModelRegistrationInfo,
};
use crate::core::source_info::{SourceInfo, SyntheticSourceInfoOptions, create_synthetic_source_info};
use crate::modes::interactive::components::keybinding_hints;

const BOOTSTRAP_JS: &str = include_str!("bootstrap.js");

const VIRTUAL_CODING_AGENT_JS: &str = r#"
export function defineTool(tool) { return tool; }
export function isToolCallEventType(toolName, event) { return !!event && event.toolName === toolName; }
export function isToolResultEventType(toolName, event) { return !!event && event.toolName === toolName; }
export function keyText(keybinding) { return __keyText(keybinding); }
export function keyHint(keybinding, description) { return __keyHint(keybinding, description); }
export function getAgentDir() { return typeof __rustyAgentDir === "string" ? __rustyAgentDir : ""; }
export const VERSION = typeof __rustyVersion === "string" ? __rustyVersion : "0.0.0";
export const CONFIG_DIR_NAME = ".rusty";
export const DEFAULT_MAX_BYTES = 50 * 1024;
export const DEFAULT_MAX_LINES = 2000;
export async function withFileMutationQueue(_path, _options, fn) {
	return typeof _options === "function" ? _options() : fn ? fn() : undefined;
}
export function convertToLlm(messages) {
	return (messages || []).map((message) => {
		if (message && message.role === "custom") return { role: "user", content: typeof message.content === "string" ? message.content : JSON.stringify(message.content), timestamp: message.timestamp || 0 };
		if (message && message.role === "bashExecution") return { role: "user", content: "Ran `" + (message.command || "") + "`\n" + (message.output || ""), timestamp: message.timestamp || 0 };
		if (message && message.role === "compactionSummary") return { role: "user", content: "<summary>\n" + (message.summary || "") + "\n</summary>", timestamp: message.timestamp || 0 };
		if (message && message.role === "branchSummary") return { role: "user", content: "Branch summary:\n" + (message.summary || ""), timestamp: message.timestamp || 0 };
		return message;
	});
}
export function serializeConversation(messages) { return (messages || []).map((message) => `${message.role || "message"}: ${typeof message.content === "string" ? message.content : JSON.stringify(message.content)}`).join("\n"); }
export function truncateHead(text, options = {}) {
	const value = String(text ?? "");
	const maxBytes = options.maxBytes ?? DEFAULT_MAX_BYTES;
	const maxLines = options.maxLines ?? DEFAULT_MAX_LINES;
	let truncated = false;
	let content = value;
	if (content.length > maxBytes) { content = content.slice(0, maxBytes); truncated = true; }
	const lines = content.split("\n");
	if (lines.length > maxLines) { content = lines.slice(0, maxLines).join("\n"); truncated = true; }
	return { content, truncated, truncatedBy: truncated ? "limit" : null, totalLines: value.split("\n").length, totalBytes: value.length, outputLines: content.split("\n").length, outputBytes: content.length, lastLinePartial: false, firstLineExceedsLimit: false, maxLines, maxBytes };
}
export function truncateLine(line, maxBytes = DEFAULT_MAX_BYTES) { const value = String(line ?? ""); return value.length > maxBytes ? value.slice(0, maxBytes) : value; }
export function formatSize(bytes) { return `${bytes} B`; }
export function formatReadLineRange(start, end) { return `${start}-${end}`; }
export function parseFrontmatter(text) {
	const raw = String(text ?? "");
	if (!raw.startsWith("---")) return { frontmatter: {}, body: raw };
	const end = raw.indexOf("\n---", 3);
	if (end < 0) return { frontmatter: {}, body: raw };
	const header = raw.slice(3, end).trim();
	const body = raw.slice(raw.indexOf("\n", end + 4) >= 0 ? raw.indexOf("\n", end + 4) + 1 : end + 4);
	const frontmatter = {};
	for (const line of header.split("\n")) {
		const index = line.indexOf(":");
		if (index <= 0) continue;
		const key = line.slice(0, index).trim();
		const value = line.slice(index + 1).trim().replace(/^['"]|['"]$/g, "");
		frontmatter[key] = value;
	}
	return { frontmatter, body };
}
export function getMarkdownTheme() {
	const passthrough = (text) => String(text ?? "");
	return { fg: (_token, text) => passthrough(text), bg: (_token, text) => passthrough(text), bold: passthrough, italic: passthrough, underline: passthrough, dim: passthrough, strikethrough: passthrough, heading: passthrough, code: passthrough, codeBlock: passthrough, codeBlockBorder: passthrough, quote: passthrough, quoteBorder: passthrough, hr: passthrough, listBullet: passthrough, link: passthrough, linkUrl: passthrough, accent: passthrough, muted: passthrough, dimColor: passthrough, error: passthrough, success: passthrough, warning: passthrough };
}
export function getMarkdownThemeWithSettings() { return getMarkdownTheme(); }
export function getSettingsListTheme() {
	const passthrough = (text) => String(text ?? "");
	return { selectedPrefix: (text) => passthrough(text), selectedText: passthrough, description: passthrough, scrollInfo: passthrough, noMatch: passthrough, label: passthrough, value: passthrough, cursor: "> ", fg: (_token, text) => passthrough(text), bold: passthrough, dim: passthrough };
}
export class CustomEditor {
	constructor(tui, theme, keybindings) { this.tui = tui; this.theme = theme; this.keybindings = keybindings; this.text = ""; this.cursor = 0; this.history = []; }
	getText() { return this.text; }
	setText(text) { this.text = String(text ?? ""); this.cursor = this.text.length; }
	insertTextAtCursor(text) { const value = String(text ?? ""); this.text = this.text.slice(0, this.cursor) + value + this.text.slice(this.cursor); this.cursor += value.length; }
	handleInput(data) { if (typeof data === "string" && data.length === 1 && data.charCodeAt(0) >= 32) this.insertTextAtCursor(data); else if (data === "backspace") this.text = this.text.slice(0, -1); }
	render(_width) { return [this.text ? `> ${this.text}` : "> "]; }
	invalidate() {}
	focus() {}
	blur() {}
	addToHistory(value) { this.history.push(String(value ?? "")); }
	setAutocompleteProvider(_provider) {}
	setAction(_name, _handler) {}
	setBorderColor(_color) {}
}
export class BorderedLoader {
	constructor(tui, theme, label) { this.tui = tui; this.theme = theme; this.label = label; this.signal = { aborted: false, addEventListener() {}, removeEventListener() {}, throwIfAborted() {} }; this.onAbort = undefined; }
	getSignal() { return this.signal; }
	async load(work) { try { return await work(this.signal); } finally { if (typeof this.onAbort === "function" && this.signal.aborted) this.onAbort(); } }
	abort(reason) { this.signal.aborted = true; this.signal.reason = reason ?? new Error("Aborted"); if (typeof this.onAbort === "function") this.onAbort(); }
	render(width) { return [String(this.label ?? "").slice(0, Math.max(1, width))]; }
	handleInput(_data) {}
	invalidate() {}
	dispose() { if (typeof this.onAbort === "function") this.onAbort(); }
}
export class DynamicBorder {
	constructor(color = "border") { this.color = color; }
	render(width) { const line = "─".repeat(Math.max(1, width)); return [line]; }
	invalidate() {}
}
function __makeToolDefinition(name, label, description, parameters, mapArgs = (args) => args ?? {}) {
	return {
		name, label, description, parameters,
		execute: async (_toolCallId, params, _signal, _onUpdate, _ctx) => {
			const ext = globalThis.__rustyCurrentExtIndex ?? 0;
			const out = await __hostCall(ext, "executeTool", { toolName: name, args: mapArgs(params ?? {}), options: null });
			if (out && out.isError) {
				const message = (out.result && out.result.content && out.result.content[0] && out.result.content[0].text) || "Tool failed";
				throw new Error(message);
			}
			return (out && out.result) || { content: [], details: {} };
		},
	};
}
export function createBashTool(cwd) { return __makeToolDefinition("bash", "Bash", "Execute shell commands", { type: "object", properties: { command: { type: "string" } }, required: ["command"] }); }
export function createReadTool(cwd) { return __makeToolDefinition("read", "Read", "Read files", { type: "object", properties: { path: { type: "string" }, offset: { type: "number" }, limit: { type: "number" } }, required: ["path"] }); }
export function createEditTool(cwd) { return __makeToolDefinition("edit", "Edit", "Edit files", { type: "object", properties: { path: { type: "string" }, oldText: { type: "string" }, newText: { type: "string" } }, required: ["path"] }); }
export function createWriteTool(cwd) { return __makeToolDefinition("write", "Write", "Write files", { type: "object", properties: { path: { type: "string" }, content: { type: "string" } }, required: ["path", "content"] }); }
export function createGrepTool(cwd) { return __makeToolDefinition("grep", "Grep", "Search files", { type: "object", properties: { pattern: { type: "string" }, path: { type: "string" } }, required: ["pattern"] }); }
export function createFindTool(cwd) { return __makeToolDefinition("find", "Find", "Find files", { type: "object", properties: { pattern: { type: "string" }, path: { type: "string" } }, required: ["pattern"] }); }
export function createLsTool(cwd) { return __makeToolDefinition("ls", "Ls", "List files", { type: "object", properties: { path: { type: "string" } } }); }
export function createBashToolDefinition(cwd) { return createBashTool(cwd); }
export function createReadToolDefinition(cwd) { return createReadTool(cwd); }
export function createEditToolDefinition(cwd) { return createEditTool(cwd); }
export function createWriteToolDefinition(cwd) { return createWriteTool(cwd); }
export function createGrepToolDefinition(cwd) { return createGrepTool(cwd); }
export function createFindToolDefinition(cwd) { return createFindTool(cwd); }
export function createLsToolDefinition(cwd) { return createLsTool(cwd); }
export const ExtensionAPI = undefined;
export const ExtensionContext = undefined;
export const CustomMessage = undefined;
export const SessionManager = undefined;
"#;

const VIRTUAL_TYPEBOX_JS: &str = r#"
const __optionalSymbol = Symbol("optional");
function __markOptional(schema, optional) {
	if (schema && typeof schema === "object") schema.__optional = optional;
	return schema;
}
export const Type = {
	Object(properties = {}, options = {}) {
		const required = [];
		const props = {};
		for (const [key, value] of Object.entries(properties)) {
			props[key] = value;
			if (!value || !value.__optional) required.push(key);
		}
		return { type: "object", properties: props, required, ...options };
	},
	String(options = {}) { return { type: "string", ...options }; },
	Number(options = {}) { return { type: "number", ...options }; },
	Integer(options = {}) { return { type: "integer", ...options }; },
	Boolean(options = {}) { return { type: "boolean", ...options }; },
	Null(options = {}) { return { type: "null", ...options }; },
	Literal(value, options = {}) { return { const: value, ...options }; },
	Array(items, options = {}) { return { type: "array", items, ...options }; },
	Tuple(items, options = {}) { return { type: "array", items, ...options }; },
	Union(items, options = {}) { return { anyOf: items, ...options }; },
	Intersect(items, options = {}) { return { allOf: items, ...options }; },
	Optional(schema) { return __markOptional({ ...schema }, true); },
	Record(key, value, options = {}) { return { type: "object", additionalProperties: value, ...options }; },
	Unknown(options = {}) { return { ...options }; },
	Any(options = {}) { return { ...options }; },
	Never(options = {}) { return { not: {}, ...options }; },
	Ref(...args) { return { $ref: typeof args[0] === "string" ? args[0] : args[1] }; },
	Readonly(schema) { return schema; },
	Partial(schema) { return { ...schema, required: [] }; },
};
export const Static = undefined;
export const TSchema = undefined;
export default { Type };
"#;

const VIRTUAL_TYPEBOX_VALUE_JS: &str = r#"
export const Value = {
	Check() { return true; },
	Convert(_schema, value) { return value; },
	Default(_schema, value) { return value; },
	Errors() { return []; },
};
export default Value;
"#;

const VIRTUAL_TYPEBOX_COMPILE_JS: &str = r#"
export function Compile() {
	return { Check() { return true; }, Errors() { return []; }, Code() { return ""; } };
}
export default Compile;
"#;

const VIRTUAL_AGENT_CORE_JS: &str = r#"
export const Agent = undefined;
export const AgentTool = undefined;
"#;

const VIRTUAL_TUI_JS: &str = r#"
export const CURSOR_MARKER = "\u001b[7m";
function __charWidth(cp) {
	if (cp === 0 || (cp >= 0x0300 && cp <= 0x036f) || (cp >= 0x200b && cp <= 0x200f) || cp === 0xfeff) return 0;
	if ((cp >= 0x1100 && cp <= 0x115f) || (cp >= 0x2e80 && cp <= 0xa4cf) || (cp >= 0xac00 && cp <= 0xd7a3) || (cp >= 0xf900 && cp <= 0xfaff) || (cp >= 0xfe30 && cp <= 0xfe6f) || (cp >= 0xff00 && cp <= 0xff60) || (cp >= 0xffe0 && cp <= 0xffe6) || (cp >= 0x1f300 && cp <= 0x1faff) || (cp >= 0x20000 && cp <= 0x3fffd)) return 2;
	return 1;
}
export function visibleWidth(text) {
	let width = 0;
	for (const ch of String(text ?? "").replace(/\x1b\[[0-9;]*m/g, "")) width += __charWidth(ch.codePointAt(0));
	return width;
}
export function truncateToWidth(text, width, suffix = "") {
	const clean = String(text ?? "");
	if (visibleWidth(clean) <= width) return clean;
	const suffixText = String(suffix ?? "");
	let budget = Math.max(0, width - visibleWidth(suffixText));
	let result = "";
	for (const ch of clean) {
		const w = __charWidth(ch.codePointAt(0));
		if (budget < w) break;
		result += ch;
		budget -= w;
	}
	return result + suffixText;
}
export function wrapTextWithAnsi(text, width) {
	const lines = [];
	for (const line of String(text ?? "").split("\n")) {
		if (!width || line.length <= width) lines.push(line);
		else for (let i = 0; i < line.length; i += width) lines.push(line.slice(i, i + width));
	}
	return lines;
}
function __keyCode(name) {
	const map = { escape: "\x1b", enter: "\r", tab: "\t", backspace: "\x7f", delete: "\x1b[3~", up: "\x1b[A", down: "\x1b[B", right: "\x1b[C", left: "\x1b[D", home: "\x1b[H", end: "\x1b[F", pageUp: "\x1b[5~", pageDown: "\x1b[6~", space: " ", shiftTab: "\x1b[Z" };
	return map[name] ?? name;
}
function __makeKey(modifier, name) { return `${modifier}+${name}`; }
export const Key = {
	escape: "\x1b", enter: "\r", return: "\r", tab: "\t", backspace: "\x7f", delete: "\x1b[3~",
	up: "\x1b[A", down: "\x1b[B", right: "\x1b[C", left: "\x1b[D", home: "\x1b[H", end: "\x1b[F",
	pageUp: "\x1b[5~", pageDown: "\x1b[6~", space: " ", shiftTab: "\x1b[Z",
	ctrl: (name) => __makeKey("ctrl", name), shift: (name) => __makeKey("shift", name),
	alt: (name) => __makeKey("alt", name), ctrlShift: (name) => __makeKey("ctrl+shift", name),
	ctrlAlt: (name) => __makeKey("ctrl+alt", name),
	includes(data, key) { return matchesKey(data, key); },
};
export function parseKey(data) { return { data: String(data ?? "") }; }
export function decodePrintableKey(data) { return typeof data === "string" && data.length === 1 && data.charCodeAt(0) >= 32 ? data : undefined; }
export function matchesKey(data, key) {
	const raw = String(data ?? "").trim().toLowerCase();
	const expected = String(key ?? "").trim().toLowerCase();
	if (raw === expected) return true;
	if (expected.includes("+")) {
		const parts = expected.split("+");
		const base = parts.pop();
		const wantsCtrl = parts.includes("ctrl") || parts.includes("control");
		const wantsShift = parts.includes("shift");
		const wantsAlt = parts.includes("alt") || parts.includes("meta");
		if (raw.endsWith(base) || raw.endsWith(__keyCode(base).toLowerCase())) {
			if (wantsCtrl && !raw.includes("ctrl") && !/^\x1b|^[\x00-\x1f]/.test(raw)) return false;
			if (wantsShift && !raw.includes("shift")) return false;
			return true;
		}
	}
	return false;
}
export function isKeyRelease(data) { return typeof data === "string" && data.includes("\x1b[?") && data.endsWith(";2u"); }
export function fuzzyFilter(items, query, getText) {
	const needle = String(query ?? "").toLowerCase();
	return (items || []).filter((item) => { const text = getText ? getText(item) : typeof item === "string" ? item : JSON.stringify(item); return String(text).toLowerCase().includes(needle); });
}
export function keyHint(_keybinding, description) { return description ?? ""; }
export function keyText(keybinding) { return keybinding ?? ""; }
export function renderFakeCursor(text, cursor) { return [String(text ?? "")]; }
export class Text {
	constructor(text = "", paddingX = 0, paddingY = 0, customBg) { this.text = String(text); this.paddingX = paddingX; this.paddingY = paddingY; this.customBg = customBg; }
	setText(text) { this.text = String(text); }
	getText() { return this.text; }
	render(width) { const inner = wrapTextWithAnsi(this.text, Math.max(1, width - this.paddingX * 2)); return Array.from({ length: this.paddingY }, () => "").concat(inner.map((line) => (this.paddingX ? " ".repeat(this.paddingX) + line : line))); }
	handleInput() {}
	invalidate() {}
}
export class Box {
	constructor(paddingX = 1, paddingY = 1, customBg) { this.paddingX = paddingX; this.paddingY = paddingY; this.customBg = customBg; this.children = []; }
	addChild(child) { this.children.push(child); }
	removeChild(child) { this.children = this.children.filter((entry) => entry !== child); }
	clear() { this.children = []; }
	render(width) { const inner = this.children.flatMap((child) => child && child.render ? child.render(Math.max(1, width - this.paddingX * 2)) : []); return Array.from({ length: this.paddingY }, () => "").concat(inner.map((line) => (this.paddingX ? " ".repeat(this.paddingX) + line : line))); }
	handleInput() {}
	invalidate() {}
}
export class Container {
	constructor() { this.children = []; }
	addChild(child) { this.children.push(child); }
	removeChild(child) { this.children = this.children.filter((entry) => entry !== child); }
	clear() { this.children = []; }
	render(width) { return this.children.flatMap((child) => child && child.render ? child.render(width) : []); }
	handleInput() {}
	invalidate() {}
}
export class Spacer { constructor(lines = 1) { this.lines = lines; } render() { return Array.from({ length: Math.max(0, this.lines) }, () => ""); } invalidate() {} handleInput() {} }
export class SelectList extends Text { constructor(_items, _max, _theme) { super(""); this.items = _items || []; } setFilter(_filter) {} getSelected() { return this.items[0]; } }
export class SettingsList extends Text {
	constructor(_items = [], _max = 10, _theme, _onChange) { super(""); this.items = _items; }
	handleInput() {}
	render(width) { return this.items.map((item) => String(item && item.label ? item.label : item ?? "")).slice(0, 10); }
}
export class Input extends Text {
	constructor() { super(""); this.focused = true; }
	setValue(value) { this.text = String(value ?? ""); }
	getValue() { return this.text; }
	focus() { this.focused = true; }
	blur() { this.focused = false; }
}
export class Editor extends Input {
	constructor() { super(); this.text = ""; }
}
export class Markdown extends Text { constructor(text = "") { super(typeof text === "string" ? text : JSON.stringify(text)); } }
export class Image extends Text { constructor(_data = "") { super(""); } }
export class Component extends Text {}
export const TUI = undefined;
export function getKeybindings() { return { matches(data, key) { return matchesKey(data, key); }, keyText: keyText, keyHint: keyHint }; }
"#;

const VIRTUAL_AI_JS: &str = r#"
import { Type } from "typebox";
export { Type };
export function StringEnum(values, options = {}) { return { anyOf: values.map((value) => ({ const: value })), ...options }; }
export function uuidv7() {
	let result = "";
	const hex = "0123456789abcdef";
	for (let i = 0; i < 32; i++) result += hex[Math.floor(Math.random() * 16)];
	return result.slice(0, 8) + "-" + result.slice(8, 12) + "-" + result.slice(12, 16) + "-" + result.slice(16, 20) + "-" + result.slice(20);
}
export const COMPACTION_SUMMARY_PREFIX = "<summary>\n";
export const COMPACTION_SUMMARY_SUFFIX = "\n</summary>";
export function collapseSystemMessages(messages) { return messages; }
export function calculateCost() { return 0; }
export function getCurrentSystemPrompt() { return ""; }
export function getCurrentTools() { return []; }
export class ToolCallArgumentsStream { constructor() {} push() {} end() {} }
export function createAssistantMessageEventStream() {
	return { push() {}, end() {}, [Symbol.asyncIterator]() { return { async next() { return { done: true, value: undefined }; } }; } };
}
export function anthropicMessagesApi() { return { name: "anthropic-messages" }; }
export function openAIResponsesApi() { return { name: "openai-responses" }; }
export function streamSimple() { return createAssistantMessageEventStream(); }
export function registerApiProvider() {}
"#;

const VIRTUAL_NODE_PATH_JS: &str = r#"
function __norm(input) {
	const parts = String(input ?? "").replace(/\\/g, "/").split("/");
	const out = [];
	for (const part of parts) {
		if (!part || part === ".") continue;
		if (part === "..") { if (out.length) out.pop(); }
		else out.push(part);
	}
	return out;
}
export function join(...parts) { return parts.filter((part) => part !== undefined && part !== null && String(part) !== "").map(String).join("/").replace(/\/+/g, "/"); }
export function resolve(...parts) { const joined = join(...parts); return joined.startsWith("/") ? joined : "/" + joined; }
export function dirname(input) { const value = String(input ?? ""); const index = value.lastIndexOf("/"); return index <= 0 ? (value.startsWith("/") ? "/" : ".") : value.slice(0, index); }
export function basename(input, ext) { let value = String(input ?? "").split("/").pop() ?? ""; if (ext && value.endsWith(ext)) value = value.slice(0, -ext.length); return value; }
export function extname(input) { const base = basename(input); const index = base.lastIndexOf("."); return index <= 0 ? "" : base.slice(index); }
export function isAbsolute(input) { return String(input ?? "").startsWith("/"); }
export function relative(from, to) {
	const a = __norm(from); const b = __norm(to); let i = 0;
	while (i < a.length && i < b.length && a[i] === b[i]) i++;
	return Array.from({ length: a.length - i }, () => "..").concat(b.slice(i)).join("/");
}
export function normalize(input) { const absolute = isAbsolute(input); const value = __norm(input).join("/"); return absolute ? "/" + value : value || "."; }
export const sep = "/";
export const posix = { join, resolve, dirname, basename, extname, isAbsolute, relative, normalize, sep: "/", matchesGlob(name, pattern) { const regex = new RegExp("^" + String(pattern).replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".") + "$"); return regex.test(String(name)); } };
export default posix;
"#;
const VIRTUAL_NODE_FS_JS: &str = r#"
export const constants = { F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1, COPYFILE_EXCL: 1 };
function __node(method, args) {
	const ext = globalThis.__rustyCurrentExtIndex ?? 0;
	return __hostCall(ext, method, args);
}
export function existsSync(path) { return !!__node("fs.existsSync", { path: String(path ?? "") }); }
export function readFileSync(path) { return __node("fs.readFileSync", { path: String(path ?? "") }) ?? ""; }
export function writeFileSync(path, content) { __node("fs.writeFileSync", { path: String(path ?? ""), content: typeof content === "string" ? content : String(content ?? "") }); }
export function appendFileSync(path, content) { __node("fs.appendFileSync", { path: String(path ?? ""), content: typeof content === "string" ? content : String(content ?? "") }); }
export function mkdirSync(path) { __node("fs.mkdirSync", { path: String(path ?? "") }); }
export function mkdtempSync(prefix) { return __node("fs.mkdtemp", { prefix: String(prefix ?? "/tmp/rusty-") }) ?? "/tmp/rusty-extension"; }
export function readdirSync(path) { return __node("fs.readdirSync", { path: String(path ?? "") }) ?? []; }
export function statSync(path) {
	const raw = __node("fs.stat", { path: String(path ?? "") }) ?? {};
	return { isDirectory: () => !!raw.isDirectory, isFile: () => !!raw.isFile };
}
export function createReadStream() { return { on() { return this; }, once() { return this; }, pipe() { return this; }, close() {} }; }
export async function readFile(path) { return __node("fs.readFileSync", { path: String(path ?? "") }) ?? ""; }
export async function writeFile(path, content) { __node("fs.writeFileSync", { path: String(path ?? ""), content: typeof content === "string" ? content : String(content ?? "") }); }
export async function appendFile(path, content) { __node("fs.appendFileSync", { path: String(path ?? ""), content: typeof content === "string" ? content : String(content ?? "") }); }
export async function access(path) { if (!existsSync(path)) throw new Error(`ENOENT: ${path}`); }
export async function mkdtemp(prefix) { return mkdtempSync(prefix); }
export default { constants, existsSync, readFileSync, writeFileSync, appendFileSync, mkdirSync, mkdtempSync, readdirSync, statSync, createReadStream, readFile, writeFile, appendFile, access, mkdtemp };
"#;
const VIRTUAL_NODE_FS_PROMISES_JS: &str = r#"
export async function readFile() { return ""; }
export async function writeFile() {}
export async function appendFile() {}
export async function access() {}
export async function mkdtemp() { return "/tmp/rusty-extension"; }
export async function mkdir() {}
export async function readdir() { return []; }
export default { readFile, writeFile, appendFile, access, mkdtemp, mkdir, readdir };
"#;
const VIRTUAL_NODE_CHILD_PROCESS_JS: &str = r#"
function __proc() {
	return { stdout: { on() {}, setEncoding() {} }, stderr: { on() {}, setEncoding() {} }, stdin: { write() {}, end() {} }, on() { return this; }, once() { return this; }, kill() {}, pid: 0, exitCode: 0 };
}
export function spawn() { return __proc(); }
export function spawnSync() { return { stdout: "", stderr: "", status: 0, pid: 0, error: null }; }
export function execSync() { return ""; }
export function exec(_command, _options, callback) { if (typeof _options === "function") callback = _options; if (typeof callback === "function") callback(null, "", ""); return __proc(); }
export function execFile(_file, _args, _options, callback) { if (typeof _options === "function") callback = _options; if (typeof callback === "function") callback(null, "", ""); return __proc(); }
export default { spawn, spawnSync, execSync, exec, execFile };
"#;
const VIRTUAL_NODE_OS_JS: &str = r#"
export function homedir() { return __hostCall(globalThis.__rustyCurrentExtIndex ?? 0, "os.homedir", null) ?? "/home/user"; }
export function tmpdir() { return __hostCall(globalThis.__rustyCurrentExtIndex ?? 0, "os.tmpdir", null) ?? "/tmp"; }
export function platform() { return "linux"; }
export function type() { return "Linux"; }
export function arch() { return "x64"; }
export function cpus() { return []; }
export const EOL = "\n";
export default { homedir, tmpdir, platform, type, arch, cpus, EOL };
"#;
const VIRTUAL_NODE_URL_JS: &str = r#"
export function fileURLToPath(url) { return String(url ?? "").replace(/^file:\/\//, ""); }
export function pathToFileURL(path) { return { href: "file://" + String(path ?? ""), toString() { return this.href; } }; }
export default { fileURLToPath, pathToFileURL };
"#;
const VIRTUAL_NODE_UTIL_JS: &str = r#"
export function promisify(fn) { return (...args) => new Promise((resolve, reject) => fn(...args, (error, value) => error ? reject(error) : resolve(value))); }
export function format(...args) { return args.map(String).join(" "); }
export function inspect(value) { return JSON.stringify(value); }
export function inherits() {}
export default { promisify, format, inspect, inherits };
"#;
const VIRTUAL_NODE_ZLIB_JS: &str = r#"
export function gunzipSync() { return new Uint8Array(); }
export function gzipSync() { return new Uint8Array(); }
export default { gunzipSync, gzipSync };
"#;
const VIRTUAL_NODE_READLINE_JS: &str = r#"
export function createInterface() {
	const iterator = { async next() { return { done: true, value: undefined }; }, [Symbol.asyncIterator]() { return this; } };
	return { on() { return this; }, once() { return this; }, close() {}, [Symbol.asyncIterator]() { return iterator; } };
}
export default { createInterface };
"#;
const VIRTUAL_NODE_MODULE_JS: &str = r#"
export function createRequire() { return () => ({}); }
export default { createRequire };
"#;
const VIRTUAL_ANTHROPIC_SDK_JS: &str = r#"
export default class Anthropic { constructor(options = {}) { this.options = options; } messages = { create: async () => ({}) }; }
"#;
const VIRTUAL_GONDOLIN_JS: &str = r#"
export class RealFSProvider { constructor() {} }
export class VM { constructor() { this.fs = { readFile: async () => "", writeFile: async () => {}, access: async () => {}, mkdir: async () => {}, stat: async () => ({ isDirectory() { return false; } }), listDir: async () => [] }; } }
export default { RealFSProvider, VM };
"#;
const VIRTUAL_MS_JS: &str = r#"
const units = { ms: 1, s: 1000, m: 60000, h: 3600000, d: 86400000, w: 604800000 };
export default function ms(value) {
	if (typeof value === "number") return value;
	const match = /^\s*(-?\d+(?:\.\d+)?)\s*(ms|s|m|h|d|w)?\s*$/i.exec(String(value ?? ""));
	if (!match) return undefined;
	return Number(match[1]) * (units[(match[2] || "ms").toLowerCase()] ?? 1);
}
"#;

fn virtual_module_source(name: &str) -> Option<&'static str> {
	match name {
		"rusty-coding-agent" | "@rusty/coding-agent" | "@rusty/pi-coding-agent" => Some(VIRTUAL_CODING_AGENT_JS),
		"typebox" | "@sinclair/typebox" => Some(VIRTUAL_TYPEBOX_JS),
		"typebox/value" | "@sinclair/typebox/value" => Some(VIRTUAL_TYPEBOX_VALUE_JS),
		"typebox/compile" | "@sinclair/typebox/compile" => Some(VIRTUAL_TYPEBOX_COMPILE_JS),
		"@earendil-works/pi-agent-core" | "rusty-agent-core" => Some(VIRTUAL_AGENT_CORE_JS),
		"@earendil-works/pi-tui" | "rusty-tui" => Some(VIRTUAL_TUI_JS),
		"@earendil-works/pi-ai"
		| "@earendil-works/pi-ai/compat"
		| "@earendil-works/pi-ai/models"
		| "@earendil-works/pi-ai/oauth"
		| "@earendil-works/pi-ai/providers/all"
		| "rusty-ai" => Some(VIRTUAL_AI_JS),
		"node:path" | "path" => Some(VIRTUAL_NODE_PATH_JS),
		"node:fs" | "fs" => Some(VIRTUAL_NODE_FS_JS),
		"node:fs/promises" | "fs/promises" => Some(VIRTUAL_NODE_FS_PROMISES_JS),
		"node:child_process" | "child_process" => Some(VIRTUAL_NODE_CHILD_PROCESS_JS),
		"node:os" | "os" => Some(VIRTUAL_NODE_OS_JS),
		"node:url" | "url" => Some(VIRTUAL_NODE_URL_JS),
		"node:util" | "util" => Some(VIRTUAL_NODE_UTIL_JS),
		"node:zlib" | "zlib" => Some(VIRTUAL_NODE_ZLIB_JS),
		"node:readline" | "readline" => Some(VIRTUAL_NODE_READLINE_JS),
		"node:module" | "module" => Some(VIRTUAL_NODE_MODULE_JS),
		"node:crypto" | "crypto" => Some(VIRTUAL_NODE_UTIL_JS),
		"@anthropic-ai/sdk" => Some(VIRTUAL_ANTHROPIC_SDK_JS),
		"@earendil-works/gondolin" => Some(VIRTUAL_GONDOLIN_JS),
		"ms" => Some(VIRTUAL_MS_JS),
		_ => None,
	}
}

fn is_virtual_module(name: &str) -> bool {
	virtual_module_source(name).is_some()
}

#[derive(Debug, Default)]
struct RustyResolver;

impl Resolver for RustyResolver {
	fn resolve(&mut self, _ctx: &Ctx, base: &str, name: &str) -> rquickjs::Result<String> {
		if is_virtual_module(name) || name.starts_with("node:") {
			return Ok(name.to_string());
		}
		if Path::new(name).is_absolute() {
			return Ok(name.to_string());
		}
		let base_path = Path::new(base);
		let parent = base_path
			.parent()
			.filter(|parent| !parent.as_os_str().is_empty())
			.unwrap_or_else(|| Path::new("."));
		let candidate = normalize_join(parent, name);
		if candidate.exists() {
			return Ok(candidate.to_string_lossy().into_owned());
		}
		for suffix in [".js", "/index.js"] {
			let with_suffix = PathBuf::from(format!("{}{}", candidate.to_string_lossy(), suffix));
			if with_suffix.exists() {
				return Ok(with_suffix.to_string_lossy().into_owned());
			}
		}
		if name.starts_with('.') {
			return Ok(candidate.to_string_lossy().into_owned());
		}
		Ok(name.to_string())
	}
}

fn normalize_join(parent: &Path, name: &str) -> PathBuf {
	let mut result = parent.to_path_buf();
	for component in Path::new(name).components() {
		use std::path::Component;
		match component {
			Component::CurDir => {}
			Component::ParentDir => {
				result.pop();
			}
			other => result.push(other.as_os_str()),
		}
	}
	result
}

struct RustyLoader;

impl Loader for RustyLoader {
	fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Module<'js, Declared>> {
		let source = if let Some(virtual_source) = virtual_module_source(name) {
			virtual_source.to_string()
		} else if name.starts_with("node:") {
			"export default {};".to_string()
		} else {
			let source = std::fs::read_to_string(name).map_err(rquickjs::Error::Io)?;
			expose_import_meta_url(name, source)
		};
		Module::declare(ctx.clone(), name, source)
	}
}

pub(crate) type UpdateSink = Arc<dyn Fn(Value) + Send + Sync>;

pub(crate) enum ActorCommand {
	DispatchEvent {
		event_name: String,
		event_json: String,
		ctx_json: String,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeTool {
		callback_id: u64,
		tool_call_id: String,
		params: Value,
		ctx_json: Value,
		update: Option<UpdateSink>,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeCommand {
		callback_id: u64,
		args: String,
		ctx_json: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeShortcut {
		callback_id: u64,
		ctx_json: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeRaw {
		callback_id: u64,
		args: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeRender {
		callback_id: u64,
		render_kind: String,
		payload: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeComponentFactory {
		callback_id: u64,
		args: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeToolRenderer {
		callback_id: u64,
		tool_name: String,
		base: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	RenderComponent {
		component_id: u64,
		width: usize,
		reply: oneshot::Sender<Result<Vec<String>, String>>,
	},
	HandleComponentInput {
		component_id: u64,
		data: String,
		reply: oneshot::Sender<Result<(), String>>,
	},
	DisposeComponent {
		component_id: u64,
	},
	FireTimer {
		callback_id: u64,
	},
	InvokeAutocompleteFactory {
		callback_id: u64,
		base: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	InvokeAutocompleteProvider {
		provider_id: String,
		payload: Value,
		reply: oneshot::Sender<Result<String, String>>,
	},
	Shutdown,
}

pub(crate) struct ActorShared {
	pub snapshot: Arc<Mutex<ExtensionSnapshot>>,
	pub host_slots: SharedHostSlots,
	sender: std::sync::mpsc::Sender<ActorCommand>,
	timer_cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
	tokio_handle: Option<tokio::runtime::Handle>,
}

#[derive(Default)]
struct ActorLocal {
	current_update: Option<UpdateSink>,
}

pub(crate) struct ActorHandle {
	shared: Arc<ActorShared>,
	snapshot: Arc<Mutex<ExtensionSnapshot>>,
	host_slots: SharedHostSlots,
	thread: Mutex<Option<JoinHandle<()>>>,
	shutdown: AtomicBool,
}

impl ActorHandle {
	pub(crate) fn snapshot(&self) -> &Arc<Mutex<ExtensionSnapshot>> {
		&self.snapshot
	}

	pub(crate) fn host_slots(&self) -> &SharedHostSlots {
		&self.host_slots
	}

	fn send(&self, command: ActorCommand) -> Result<(), String> {
		self.shared
			.sender
			.send(command)
			.map_err(|_| "Extension runtime is not running".to_string())
	}

	pub(super) async fn dispatch_event(
		&self,
		event_name: &str,
		event: &Value,
		ctx: &Value,
	) -> Result<EventDispatch, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::DispatchEvent {
			event_name: event_name.to_string(),
			event_json: event.to_string(),
			ctx_json: ctx.to_string(),
			reply,
		})?;
		let json = receiver
			.await
			.map_err(|_| "Extension runtime closed while dispatching event".to_string())??;
		event_dispatch_from_json(
			serde_json::from_str::<Value>(&json)
				.map_err(|error| format!("Invalid extension event response: {error}"))?,
		)
	}

	pub(super) fn dispatch_event_blocking(
		&self,
		event_name: &str,
		event: &Value,
		ctx: &Value,
	) -> Result<EventDispatch, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::DispatchEvent {
			event_name: event_name.to_string(),
			event_json: event.to_string(),
			ctx_json: ctx.to_string(),
			reply,
		})?;
		let json = futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while dispatching event".to_string())??;
		event_dispatch_from_json(
			serde_json::from_str::<Value>(&json)
				.map_err(|error| format!("Invalid extension event response: {error}"))?,
		)
	}

	pub(super) async fn invoke_tool(
		&self,
		callback_id: u64,
		tool_call_id: &str,
		params: Value,
		ctx: Value,
		update: Option<UpdateSink>,
	) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeTool {
			callback_id,
			tool_call_id: tool_call_id.to_string(),
			params,
			ctx_json: ctx,
			update,
			reply,
		})?;
		let json = receiver
			.await
			.map_err(|_| "Extension runtime closed while executing tool".to_string())??;
		unwrap_callback_value(parse_json_response(&json, "callback")?)
	}

	pub(super) async fn invoke_command(&self, callback_id: u64, args: &str, ctx: Value) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeCommand {
			callback_id,
			args: args.to_string(),
			ctx_json: ctx,
			reply,
		})?;
		let json = receiver
			.await
			.map_err(|_| "Extension runtime closed while executing command".to_string())??;
		unwrap_callback_value(parse_json_response(&json, "callback")?)
	}

	pub(super) async fn invoke_shortcut(&self, callback_id: u64, ctx: Value) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeShortcut {
			callback_id,
			ctx_json: ctx,
			reply,
		})?;
		let json = receiver
			.await
			.map_err(|_| "Extension runtime closed while executing shortcut".to_string())??;
		unwrap_callback_value(parse_json_response(&json, "callback")?)
	}

	pub(super) fn invoke_raw_callback_blocking(&self, callback_id: u64, args: Value) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeRaw {
			callback_id,
			args,
			reply,
		})?;
		let json = futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while invoking callback".to_string())??;
		unwrap_callback_value(parse_json_response(&json, "callback")?)
	}

	pub(super) fn invoke_raw_callback_timeout(
		&self,
		callback_id: u64,
		args: Value,
		timeout: Duration,
	) -> Option<Value> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeRaw {
			callback_id,
			args,
			reply,
		})
		.ok()?;
		let json = match futures::executor::block_on(tokio::time::timeout(timeout, receiver)) {
			Ok(Ok(Ok(json))) => json,
			_ => return None,
		};
		parse_json_response(&json, "callback")
			.and_then(unwrap_callback_value)
			.ok()
	}

	pub(super) fn invoke_render_callback_blocking(
		&self,
		callback_id: u64,
		render_kind: &str,
		payload: Value,
	) -> Result<u64, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeRender {
			callback_id,
			render_kind: render_kind.to_string(),
			payload,
			reply,
		})?;
		let json = futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while invoking renderer".to_string())??;
		let response = parse_json_response(&json, "renderer")?;
		response
			.get("value")
			.and_then(|value| value.get("componentId"))
			.and_then(Value::as_u64)
			.ok_or_else(|| "Extension renderer did not return a component".to_string())
	}

	pub(super) fn invoke_component_factory_blocking(&self, callback_id: u64, args: Value) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeComponentFactory {
			callback_id,
			args,
			reply,
		})?;
		let json = futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while invoking component factory".to_string())??;
		parse_response_value(&json, "component factory")
	}

	pub(super) fn invoke_tool_renderer_blocking(
		&self,
		callback_id: u64,
		tool_name: &str,
		base: Value,
	) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeToolRenderer {
			callback_id,
			tool_name: tool_name.to_string(),
			base,
			reply,
		})?;
		let json = futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while resolving tool renderer".to_string())??;
		let response = parse_json_response(&json, "tool renderer")?;
		if let Some(error) = response.get("__error").and_then(Value::as_str) {
			return Err(error.to_string());
		}
		Ok(response.get("value").cloned().unwrap_or(Value::Null))
	}

	pub(super) fn invoke_autocomplete_factory_blocking(&self, callback_id: u64, base: Value) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeAutocompleteFactory {
			callback_id,
			base,
			reply,
		})?;
		let json = futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while creating autocomplete provider".to_string())??;
		let response = parse_json_response(&json, "autocomplete factory")?;
		if let Some(error) = response.get("__error").and_then(Value::as_str) {
			return Err(error.to_string());
		}
		Ok(response.get("value").cloned().unwrap_or(Value::Null))
	}

	pub(super) fn invoke_autocomplete_provider_blocking(
		&self,
		provider_id: &str,
		payload: Value,
	) -> Result<Value, String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::InvokeAutocompleteProvider {
			provider_id: provider_id.to_string(),
			payload,
			reply,
		})?;
		let json = futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while consulting autocomplete provider".to_string())??;
		let response = parse_json_response(&json, "autocomplete provider")?;
		if let Some(error) = response.get("__error").and_then(Value::as_str) {
			return Err(error.to_string());
		}
		Ok(response.get("value").cloned().unwrap_or(Value::Null))
	}

	pub(super) fn render_component_timeout(
		&self,
		component_id: u64,
		width: usize,
		timeout: Duration,
	) -> Option<Result<Vec<String>, String>> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::RenderComponent {
			component_id,
			width,
			reply,
		})
		.ok()?;
		match futures::executor::block_on(tokio::time::timeout(timeout, receiver)) {
			Ok(Ok(result)) => Some(result),
			Ok(Err(_)) => Some(Err("Extension runtime closed while rendering component".to_string())),
			Err(_) => None,
		}
	}

	pub(super) fn handle_component_input(&self, component_id: u64, data: &str) -> Result<(), String> {
		let (reply, receiver) = oneshot::channel();
		self.send(ActorCommand::HandleComponentInput {
			component_id,
			data: data.to_string(),
			reply,
		})?;
		futures::executor::block_on(receiver)
			.map_err(|_| "Extension runtime closed while handling component input".to_string())?
	}

	pub(super) fn dispose_component(&self, component_id: u64) {
		let _ = self.send(ActorCommand::DisposeComponent { component_id });
	}

	pub(crate) fn shutdown(&self) {
		if self.shutdown.swap(true, Ordering::SeqCst) {
			return;
		}
		let _ = self.send(ActorCommand::Shutdown);
		if let Ok(mut guard) = self.thread.lock()
			&& let Some(handle) = guard.take()
		{
			let _ = handle.join();
		}
	}
}

impl Drop for ActorHandle {
	fn drop(&mut self) {
		self.shutdown();
	}
}

fn parse_json_response(json: &str, label: &str) -> Result<Value, String> {
	serde_json::from_str::<Value>(json).map_err(|error| format!("Invalid extension {label} response: {error}"))
}

fn parse_response_value(json: &str, label: &str) -> Result<Value, String> {
	let response = parse_json_response(json, label)?;
	if let Some(error) = response.get("__error").and_then(Value::as_str) {
		return Err(error.to_string());
	}
	Ok(response.get("value").cloned().unwrap_or(Value::Null))
}

fn event_dispatch_from_json(value: Value) -> Result<EventDispatch, String> {
	let event = value.get("event").cloned().unwrap_or(Value::Null);
	let results = value
		.get("results")
		.and_then(Value::as_array)
		.cloned()
		.unwrap_or_default();
	Ok(EventDispatch { event, results })
}

fn unwrap_callback_value(response: Value) -> Result<Value, String> {
	if let Some(error) = response.get("__error").and_then(Value::as_str) {
		return Err(error.to_string());
	}
	Ok(response.get("value").cloned().unwrap_or(Value::Null))
}

/// Spawn the runtime actor, load all extension specs and wait until loading completes.
pub(crate) fn spawn_loaded_runtime(
	specs: Vec<ExtensionLoadSpec>,
	initial_snapshot: ExtensionSnapshot,
) -> (Arc<ActorHandle>, Vec<ExtensionDiagnostic>) {
	let (sender, receiver) = std::sync::mpsc::channel::<ActorCommand>();
	let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Vec<ExtensionDiagnostic>>();
	let snapshot = Arc::new(Mutex::new(initial_snapshot));
	let host_slots: SharedHostSlots = Arc::new(Mutex::new(HostSlots::default()));
	let timer_cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>> = Arc::new(Mutex::new(HashMap::new()));
	let shared = Arc::new(ActorShared {
		snapshot: Arc::clone(&snapshot),
		host_slots: Arc::clone(&host_slots),
		sender: sender.clone(),
		timer_cancels,
		tokio_handle: tokio::runtime::Handle::try_current().ok(),
	});
	let shared_for_thread = Arc::clone(&shared);
	let handle = std::thread::Builder::new()
		.name("rusty-extensions".to_string())
		.spawn(move || actor_thread(sender, receiver, shared_for_thread, specs, ready_tx))
		.expect("spawn extension runtime thread");
	let diagnostics = ready_rx.recv().unwrap_or_else(|_| {
		vec![ExtensionDiagnostic::error(
			"<runtime>",
			"Extension runtime thread exited during loading",
		)]
	});
	let actor = Arc::new(ActorHandle {
		shared,
		snapshot,
		host_slots,
		thread: Mutex::new(Some(handle)),
		shutdown: AtomicBool::new(false),
	});
	(actor, diagnostics)
}

fn actor_thread(
	_sender: std::sync::mpsc::Sender<ActorCommand>,
	receiver: std::sync::mpsc::Receiver<ActorCommand>,
	shared: Arc<ActorShared>,
	specs: Vec<ExtensionLoadSpec>,
	ready: std::sync::mpsc::Sender<Vec<ExtensionDiagnostic>>,
) {
	let runtime = Runtime::new().expect("create QuickJS runtime");
	runtime.set_loader(RustyResolver, RustyLoader);
	let context = Context::full(&runtime).expect("create QuickJS context");
	let local = Rc::new(RefCell::new(ActorLocal::default()));
	let mut diagnostics = Vec::new();
	context.with(|ctx| {
		if let Err(error) = install_runtime_globals(&ctx, Arc::clone(&shared), Rc::clone(&local)) {
			diagnostics.push(ExtensionDiagnostic::error(
				"<runtime>",
				format!("QuickJS bootstrap failed: {error}"),
			));
			return;
		}
		if let Err(error) = ctx.eval::<(), _>(BOOTSTRAP_JS.as_bytes()) {
			let message = format_js_error(&ctx, error);
			diagnostics.push(ExtensionDiagnostic::error(
				"<runtime>",
				format!("QuickJS bootstrap failed: {message}"),
			));
			return;
		}
		for (index, spec) in specs.into_iter().enumerate() {
			if let Ok(mut snapshot) = shared.snapshot.lock() {
				snapshot.extensions.push(LoadedExtension {
					path: spec.path.clone(),
					resolved_path: spec.resolved_path.clone(),
					source_info: spec.source_info.clone(),
					handlers: Vec::new(),
					active: true,
				});
				snapshot.extension_paths.push(spec.path.clone());
			}
			match load_extension_module(&ctx, &shared, &local, index, &spec) {
				Ok(()) => {}
				Err(message) => {
					if let Ok(mut snapshot) = shared.snapshot.lock()
						&& let Some(extension) = snapshot.extensions.get_mut(index)
					{
						extension.active = false;
					}
					diagnostics.push(ExtensionDiagnostic::error(spec.path.clone(), message));
				}
			}
		}
	});
	let _ = ready.send(diagnostics);
	let mut pending: Vec<PendingJob> = Vec::new();
	let mut next_pending_id: u64 = 1;
	loop {
		let mut shutdown = false;
		while let Ok(command) = receiver.try_recv() {
			if matches!(command, ActorCommand::Shutdown) {
				shutdown = true;
				break;
			}
			handle_actor_command(&context, &shared, &local, &mut pending, &mut next_pending_id, command);
			poll_pending_jobs(&context, &mut pending, &local);
		}
		if shutdown {
			break;
		}
		poll_pending_jobs(&context, &mut pending, &local);
		if pending.is_empty() {
			match receiver.recv_timeout(Duration::from_millis(20)) {
				Ok(ActorCommand::Shutdown) => break,
				Ok(command) => {
					handle_actor_command(&context, &shared, &local, &mut pending, &mut next_pending_id, command);
					poll_pending_jobs(&context, &mut pending, &local);
				}
				Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
				Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
			}
		} else {
			std::thread::sleep(Duration::from_millis(1));
		}
	}
	drop(context);
	drop(runtime);
}

struct PendingJob {
	id: u64,
	reply: Option<oneshot::Sender<Result<String, String>>>,
	clear_update: bool,
}

fn defer_promise<F>(
	context: &Context,
	pending: &mut Vec<PendingJob>,
	next_id: &mut u64,
	reply: Option<oneshot::Sender<Result<String, String>>>,
	clear_update: bool,
	start: F,
) where
	F: for<'js> FnOnce(&Ctx<'js>) -> Result<Promise<'js>, String>,
{
	let id = *next_id;
	*next_id += 1;
	let result = context.with(|ctx| {
		let promise = start(&ctx)?;
		let tracker: Function = ctx
			.globals()
			.get("__rustyTrackPromise")
			.map_err(|error| format_js_error(&ctx, error))?;
		tracker
			.call::<_, ()>((id as f64, promise.into_value()))
			.map_err(|error| format_js_error(&ctx, error))?;
		Ok::<(), String>(())
	});
	match result {
		Ok(()) => pending.push(PendingJob {
			id,
			reply,
			clear_update,
		}),
		Err(error) => {
			if let Some(reply) = reply {
				let _ = reply.send(Err(error));
			}
		}
	}
}

fn poll_pending_jobs(context: &Context, pending: &mut Vec<PendingJob>, local: &Rc<RefCell<ActorLocal>>) {
	if pending.is_empty() {
		return;
	}
	let mut settled: Vec<(u64, String)> = Vec::new();
	context.with(|ctx| {
		while ctx.execute_pending_job() {}
		let poll: Option<Function> = ctx.globals().get("__rustyPollPromise").ok();
		let Some(poll) = poll else {
			return;
		};
		for job in pending.iter() {
			let raw: Option<String> = poll.call::<_, Option<String>>((job.id as f64,)).ok().flatten();
			if let Some(raw) = raw {
				settled.push((job.id, raw));
			}
		}
	});
	for (id, raw) in settled {
		let Some(position) = pending.iter().position(|job| job.id == id) else {
			continue;
		};
		let job = pending.remove(position);
		if job.clear_update {
			local.borrow_mut().current_update = None;
		}
		let parsed = parse_pending_payload(&raw);
		if let Some(reply) = job.reply {
			let _ = reply.send(parsed);
		} else if let Err(error) = parsed {
			eprintln!("Extension timer callback failed: {error}");
		}
	}
}

fn parse_pending_payload(raw: &str) -> Result<String, String> {
	let value: Value =
		serde_json::from_str(raw).map_err(|error| format!("Invalid extension pending result: {error}"))?;
	if value.get("ok").and_then(Value::as_bool) == Some(true) {
		let inner = value.get("value").cloned().unwrap_or(Value::Null);
		return Ok(match inner {
			Value::String(text) => text,
			other => serde_json::to_string(&other).unwrap_or_else(|_| "null".to_string()),
		});
	}
	let error = value
		.get("error")
		.and_then(Value::as_str)
		.unwrap_or("Extension JavaScript promise rejected");
	let stack = value.get("stack").and_then(Value::as_str);
	match stack {
		Some(stack) if !stack.is_empty() => Err(format!("{error}\n{stack}")),
		_ => Err(error.to_string()),
	}
}

fn handle_actor_command(
	context: &Context,
	shared: &Arc<ActorShared>,
	local: &Rc<RefCell<ActorLocal>>,
	pending: &mut Vec<PendingJob>,
	next_id: &mut u64,
	command: ActorCommand,
) {
	match command {
		ActorCommand::Shutdown => {}
		ActorCommand::FireTimer { callback_id } => {
			let payload = json!({"__kind": "timer", "args": []}).to_string();
			defer_promise(context, pending, next_id, None, false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeCallback")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, payload))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::DispatchEvent {
			event_name,
			event_json,
			ctx_json,
			reply,
		} => {
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyDispatchEvent")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((event_name, event_json, ctx_json))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeTool {
			callback_id,
			tool_call_id,
			params,
			ctx_json,
			update,
			reply,
		} => {
			let has_update = update.is_some();
			local.borrow_mut().current_update = update;
			let payload = json!({
				"__kind": "tool.execute",
				"toolCallId": tool_call_id,
				"params": params,
				"__ctx": ctx_json,
				"__hasUpdate": has_update,
			})
			.to_string();
			defer_promise(context, pending, next_id, Some(reply), true, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeCallback")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, payload))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeCommand {
			callback_id,
			args,
			ctx_json,
			reply,
		} => {
			let payload = json!({
				"__kind": "command",
				"args": args,
				"__ctx": ctx_json,
			})
			.to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeCallback")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, payload))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeShortcut {
			callback_id,
			ctx_json,
			reply,
		} => {
			let payload = json!({
				"__kind": "shortcut",
				"__ctx": ctx_json,
			})
			.to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeCallback")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, payload))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeRaw {
			callback_id,
			args,
			reply,
		} => {
			let args = args.to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeRawCallback")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, args))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeRender {
			callback_id,
			render_kind,
			mut payload,
			reply,
		} => {
			if let Some(object) = payload.as_object_mut() {
				object.insert("__kind".into(), Value::String("render".into()));
				object.insert("renderKind".into(), Value::String(render_kind));
			}
			let payload = payload.to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeCallback")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, payload))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeToolRenderer {
			callback_id,
			tool_name,
			base,
			reply,
		} => {
			let payload = json!({"toolName": tool_name, "base": base}).to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeToolRendererResolver")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, payload))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeComponentFactory {
			callback_id,
			args,
			reply,
		} => {
			let args = args.to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeComponentFactory")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, args))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeAutocompleteFactory {
			callback_id,
			base,
			reply,
		} => {
			let base = base.to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeAutocompleteFactory")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((callback_id as f64, base))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::InvokeAutocompleteProvider {
			provider_id,
			payload,
			reply,
		} => {
			let payload = payload.to_string();
			defer_promise(context, pending, next_id, Some(reply), false, move |ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyInvokeAutocompleteProvider")
					.map_err(|error| format_js_error(ctx, error))?;
				function
					.call((provider_id, payload))
					.map_err(|error| format_js_error(ctx, error))
			});
		}
		ActorCommand::RenderComponent {
			component_id,
			width,
			reply,
		} => {
			let result = context.with(|ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyRenderComponent")
					.map_err(|error| format_js_error(&ctx, error))?;
				let json: String = function
					.call((component_id as f64, width as f64))
					.map_err(|error| format_js_error(&ctx, error))?;
				let value: Value =
					serde_json::from_str(&json).map_err(|error| format!("Invalid component response: {error}"))?;
				if let Some(error) = value.get("__error").and_then(Value::as_str) {
					return Err(error.to_string());
				}
				let lines = value
					.get("lines")
					.and_then(Value::as_array)
					.map(|lines| {
						lines
							.iter()
							.filter_map(Value::as_str)
							.map(str::to_string)
							.collect::<Vec<_>>()
					})
					.unwrap_or_default();
				Ok(lines)
			});
			let _ = reply.send(result);
		}
		ActorCommand::HandleComponentInput {
			component_id,
			data,
			reply,
		} => {
			let result = context.with(|ctx| {
				let function: Function = ctx
					.globals()
					.get("__rustyHandleComponentInput")
					.map_err(|error| format_js_error(&ctx, error))?;
				let json: String = function
					.call((component_id as f64, data))
					.map_err(|error| format_js_error(&ctx, error))?;
				let value: Value =
					serde_json::from_str(&json).map_err(|error| format!("Invalid component response: {error}"))?;
				if let Some(error) = value.get("__error").and_then(Value::as_str) {
					return Err(error.to_string());
				}
				Ok(())
			});
			let _ = reply.send(result);
		}
		ActorCommand::DisposeComponent { component_id } => {
			context.with(|ctx| {
				let function: Option<Function> = ctx.globals().get("__rustyDisposeComponent").ok();
				if let Some(function) = function {
					let _: Result<String, _> = function.call((component_id as f64,));
				}
			});
		}
	}
	let _ = shared;
}

fn install_runtime_globals(
	ctx: &Ctx<'_>,
	shared: Arc<ActorShared>,
	local: Rc<RefCell<ActorLocal>>,
) -> rquickjs::Result<()> {
	let host_call_shared = Arc::clone(&shared);
	let host_call_local = Rc::clone(&local);
	let host_call = Function::new(
		ctx.clone(),
		move |ext_index: u32, method: String, args_json: String| -> String {
			let args: Value = serde_json::from_str(&args_json).unwrap_or(Value::Null);
			match dispatch_host_call(&host_call_shared, &host_call_local, ext_index as usize, &method, args) {
				Ok(value) => value.to_string(),
				Err(error) => json!({"__error": error}).to_string(),
			}
		},
	)?;
	ctx.globals().set("__rustyHostCall", host_call)?;
	let log = Function::new(ctx.clone(), move |level: String, message: String| {
		let _ = (level, message);
	})?;
	ctx.globals().set("__rustyHostLog", log)?;
	let key_text = Function::new(ctx.clone(), |key: String| -> String {
		keybinding_hints::key_text(&key)
	})?;
	ctx.globals().set("__keyText", key_text)?;
	let key_hint = Function::new(ctx.clone(), |key: String, description: String| -> String {
		keybinding_hints::key_hint(&key, &description)
	})?;
	ctx.globals().set("__keyHint", key_hint)?;
	ctx.globals().set("__rustyAgentDir", crate::config::get_agent_dir())?;
	ctx.globals().set("__rustyVersion", crate::config::VERSION)?;
	Ok(())
}

fn expose_import_meta_url(path: &str, source: String) -> String {
	let url = if Path::new(path).is_absolute() {
		format!("file://{path}")
	} else {
		let absolute = std::env::current_dir()
			.map(|cwd| cwd.join(path))
			.unwrap_or_else(|_| PathBuf::from(path));
		format!("file://{}", absolute.to_string_lossy())
	};
	let escaped = serde_json::to_string(&url).unwrap_or_else(|_| "\"\"".to_string());
	source.replace("import.meta.url", &escaped)
}

fn load_extension_module(
	ctx: &Ctx<'_>,
	shared: &Arc<ActorShared>,
	local: &Rc<RefCell<ActorLocal>>,
	ext_index: usize,
	spec: &ExtensionLoadSpec,
) -> Result<(), String> {
	let path = spec.resolved_path.clone();
	let source =
		std::fs::read_to_string(&path).map_err(|error| format!("Failed to read extension module {path}: {error}"))?;
	let source = expose_import_meta_url(&path, source);
	let module = Module::declare(ctx.clone(), path.clone(), source).map_err(|error| format_js_error(ctx, error))?;
	let (module, promise) = module.eval().map_err(|error| format_js_error(ctx, error))?;
	promise.finish::<()>().map_err(|error| format_js_error(ctx, error))?;
	let factory: rquickjs::Value = module.get("default").map_err(|error| format_js_error(ctx, error))?;
	let _ = factory;
	// Pass the factory as a JS value directly by using the module's namespace export through a JS wrapper.
	let module_default = module
		.get::<_, rquickjs::Value>("default")
		.map_err(|error| format_js_error(ctx, error))?;
	// The wrapper accepts functions through the module namespace via a temporary global.
	ctx.globals()
		.set("__rustyFactoryArgument", module_default)
		.map_err(|error| format_js_error(ctx, error))?;
	let wrapper_source = r#"
		(extIndex, path, resolvedPath) => __rustyRunFactory(extIndex, path, globalThis.__rustyFactoryArgument, resolvedPath)
	"#;
	let wrapper_value: rquickjs::Value = ctx.eval(wrapper_source).map_err(|error| format_js_error(ctx, error))?;
	let wrapper = wrapper_value
		.into_function()
		.ok_or_else(|| "Failed to create extension factory wrapper".to_string())?;
	let promise: Promise = wrapper
		.call((ext_index as f64, spec.path.clone(), spec.resolved_path.clone()))
		.map_err(|error| format_js_error(ctx, error))?;
	promise.finish::<bool>().map_err(|error| format_js_error(ctx, error))?;
	let _ = shared;
	let _ = local;
	Ok(())
}

fn format_js_error(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
	if matches!(error, rquickjs::Error::Exception) {
		match rquickjs::CaughtError::from_error(ctx, error) {
			rquickjs::CaughtError::Exception(exception) => {
				let message = exception
					.message()
					.unwrap_or_else(|| "JavaScript exception".to_string());
				if let Some(stack) = exception.stack() {
					return format!("{message}\n{stack}");
				}
				return message;
			}
			rquickjs::CaughtError::Value(value) => {
				if let Ok(text) = value.get::<String>()
					&& !text.is_empty()
				{
					return text;
				}
				if let Ok(Some(text)) = ctx
					.json_stringify(value)
					.map(|value| value.and_then(|value| value.get::<String>().ok()))
				{
					return text;
				}
				return "JavaScript exception".to_string();
			}
			rquickjs::CaughtError::Error(error) => return error.to_string(),
		}
	}
	error.to_string()
}

fn dispatch_host_call(
	shared: &Arc<ActorShared>,
	local: &Rc<RefCell<ActorLocal>>,
	ext_index: usize,
	method: &str,
	args: Value,
) -> Result<Value, String> {
	match method {
		"event.on" => {
			let event = args.get("event").and_then(Value::as_str).unwrap_or("");
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			*snapshot.event_handler_counts.entry(event.to_string()).or_insert(0) += 1;
			if let Some(extension) = snapshot.extensions.get_mut(ext_index)
				&& !extension.handlers.iter().any(|existing| existing == event)
			{
				extension.handlers.push(event.to_string());
			}
			Ok(Value::Null)
		}
		"event.off" => {
			let event = args.get("event").and_then(Value::as_str).unwrap_or("");
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			if let Some(count) = snapshot.event_handler_counts.get_mut(event) {
				*count = count.saturating_sub(1);
				if *count == 0 {
					snapshot.event_handler_counts.remove(event);
				}
			}
			if let Some(extension) = snapshot.extensions.get_mut(ext_index) {
				extension.handlers.retain(|existing| existing != event);
			}
			Ok(Value::Null)
		}
		"registerTool" => {
			register_tool(shared, ext_index, args)?;
			Ok(Value::Null)
		}
		"registerCommand" => {
			let name = required_str(&args, "name")?;
			let handler_callback = required_u64(&args, "handlerId")?;
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.commands.push(RegisteredCommandInfo {
				name: name.to_string(),
				description: args.get("description").and_then(Value::as_str).map(str::to_string),
				handler_callback,
				argument_completions_callback: args.get("argumentCompletionsId").and_then(Value::as_u64),
				extension_path: context.path.clone(),
				extension_index: ext_index,
				source_info: context,
			});
			Ok(Value::Null)
		}
		"registerShortcut" => {
			let shortcut = required_str(&args, "shortcut")?;
			let handler_callback = required_u64(&args, "handlerId")?;
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.shortcuts.push(ExtensionShortcutInfo {
				shortcut: shortcut.to_string(),
				description: args.get("description").and_then(Value::as_str).map(str::to_string),
				handler_callback,
				extension_path: context.path.clone(),
				extension_index: ext_index,
			});
			Ok(Value::Null)
		}
		"registerFlag" => {
			let name = required_str(&args, "name")?;
			let flag_type = required_str(&args, "type")?;
			let default_value = args.get("default").cloned().filter(|value| !value.is_null());
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.flags.push(ExtensionFlagInfo {
				name: name.to_string(),
				description: args.get("description").and_then(Value::as_str).map(str::to_string),
				flag_type: flag_type.to_string(),
				default_value: default_value.clone(),
				extension_path: context.path.clone(),
				extension_index: ext_index,
			});
			if let Some(value) = default_value {
				snapshot.flag_values.entry(name.to_string()).or_insert(value);
			}
			Ok(Value::Null)
		}
		"getFlag" => {
			let name = args.get("name").and_then(Value::as_str).unwrap_or("");
			let snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			if !snapshot.flags.iter().any(|flag| flag.name == name) {
				return Ok(Value::Null);
			}
			Ok(snapshot.flag_values.get(name).cloned().unwrap_or(Value::Null))
		}
		"tool.update" => {
			if let Some(update) = local.borrow().current_update.clone() {
				update(args.get("result").cloned().unwrap_or(Value::Null));
			}
			Ok(Value::Null)
		}
		"reportError" => {
			let event = args.get("event").and_then(Value::as_str).unwrap_or("unknown");
			let message = args
				.get("message")
				.and_then(Value::as_str)
				.unwrap_or("Unknown extension error");
			let stack = args.get("stack").and_then(Value::as_str);
			if let Some(host) = shared.host_slots.lock().ok().and_then(|slots| slots.actions.clone()) {
				host.report_error(ext_index, event, message, stack);
			}
			let path = extension_path_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.warnings.push(ExtensionDiagnostic::warning(
				path,
				format!("Extension error in {event}: {message}"),
			));
			Ok(Value::Null)
		}
		"registerMessageRenderer" => {
			let custom_type = required_str(&args, "customType")?;
			let callback = required_u64(&args, "callbackId")?;
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.message_renderers.push(MessageRendererInfo {
				custom_type: custom_type.to_string(),
				callback,
				extension_path: context.path.clone(),
				extension_index: ext_index,
			});
			Ok(Value::Null)
		}
		"registerEntryRenderer" => {
			let custom_type = required_str(&args, "customType")?;
			let callback = required_u64(&args, "callbackId")?;
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.entry_renderers.push(EntryRendererInfo {
				custom_type: custom_type.to_string(),
				callback,
				extension_path: context.path.clone(),
				extension_index: ext_index,
			});
			Ok(Value::Null)
		}
		"registerMarkdownTransformer" => {
			let callback = required_u64(&args, "callbackId")?;
			let message_types = args
				.get("messageTypes")
				.and_then(Value::as_array)
				.map(|types| {
					types
						.iter()
						.filter_map(Value::as_str)
						.map(str::to_string)
						.collect::<Vec<_>>()
				})
				.unwrap_or_default();
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.markdown_transformers.push(MarkdownTransformerInfo {
				callback,
				message_types,
				extension_path: context.path.clone(),
				extension_index: ext_index,
			});
			Ok(Value::Null)
		}
		"registerToolRenderer" => {
			let callback = required_u64(&args, "callbackId")?;
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.tool_renderers.push(ToolRendererRegistrationInfo {
				callback,
				extension_path: context.path.clone(),
				extension_index: ext_index,
			});
			Ok(Value::Null)
		}
		"registerProvider" => {
			let name = required_str(&args, "name")?;
			if name.is_empty() {
				return Err("Provider name is required".to_string());
			}
			let config = args.get("config").cloned().unwrap_or(json!({}));
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.providers.retain(|provider| provider.name != name);
			let config_for_host = config.clone();
			snapshot.providers.push(ProviderRegistrationInfo {
				name: name.to_string(),
				config,
				extension_path: context.path.clone(),
				extension_index: ext_index,
			});
			drop(snapshot);
			if let Some(host) = shared.host_slots.lock().ok().and_then(|slots| slots.actions.clone()) {
				let _ = host.dispatch_action(
					ext_index,
					"registerProvider",
					json!({"name": name, "config": config_for_host}),
				);
			}
			Ok(Value::Null)
		}
		"unregisterProvider" => {
			let name = required_str(&args, "name")?;
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.providers.retain(|provider| provider.name != name);
			if let Some(host) = shared.host_slots.lock().ok().and_then(|slots| slots.actions.clone()) {
				let _ = host.dispatch_action(ext_index, "unregisterProvider", json!({"name": name}));
			}
			Ok(Value::Null)
		}
		"registerVirtualModel" => {
			let definition = args.get("definition").cloned().unwrap_or(json!({}));
			let provider = definition
				.get("provider")
				.and_then(Value::as_str)
				.unwrap_or("")
				.to_string();
			let id = definition.get("id").and_then(Value::as_str).unwrap_or("").to_string();
			if provider.is_empty() || id.is_empty() {
				return Err("Virtual model requires provider and id".to_string());
			}
			let context = source_info_for(shared, ext_index);
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot
				.virtual_models
				.retain(|model| !(model.provider == provider && model.id == id));
			let registration = VirtualModelRegistrationInfo {
				provider: provider.clone(),
				id: id.clone(),
				definition,
				route_callback: args.get("routeId").and_then(Value::as_u64),
				extension_path: context.path.clone(),
				extension_index: ext_index,
			};
			snapshot.virtual_models.push(registration);
			drop(snapshot);
			if let Some(host) = shared.host_slots.lock().ok().and_then(|slots| slots.actions.clone()) {
				let _ = host.dispatch_action(ext_index, "refreshVirtualModels", json!({}));
			}
			Ok(Value::Null)
		}
		"unregisterVirtualModel" => {
			let provider = required_str(&args, "provider")?;
			let id = required_str(&args, "id")?;
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot
				.virtual_models
				.retain(|model| !(model.provider == provider && model.id == id));
			Ok(Value::Null)
		}
		"registerPendingNamespace" => {
			let namespace = args.get("namespace").cloned().unwrap_or(Value::Null);
			let name = namespace.get("name").and_then(Value::as_str).unwrap_or("").to_string();
			let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			snapshot.pending_namespaces.retain(|(existing, _)| existing != &name);
			snapshot.pending_namespaces.push((name, namespace.to_string()));
			Ok(Value::Null)
		}
		"getPendingNamespaces" => {
			let snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
			let values = snapshot
				.pending_namespaces
				.iter()
				.filter_map(|(_, namespace)| serde_json::from_str::<Value>(namespace).ok())
				.map(|namespace| json!({"namespace": namespace}))
				.collect::<Vec<_>>();
			Ok(Value::Array(values))
		}
		"timer.set" | "timer.setInterval" => {
			let id = args.get("id").and_then(Value::as_u64).unwrap_or(0);
			let delay = args.get("delay").and_then(Value::as_u64).unwrap_or(0);
			let callback_id = args.get("callbackId").and_then(Value::as_u64).unwrap_or(0);
			let cancel = Arc::new(AtomicBool::new(false));
			shared
				.timer_cancels
				.lock()
				.unwrap_or_else(|p| p.into_inner())
				.insert(id, Arc::clone(&cancel));
			let sender = shared.sender.clone();
			let repeat = method == "timer.setInterval";
			std::thread::spawn(move || {
				loop {
					std::thread::sleep(std::time::Duration::from_millis(delay.max(1)));
					if cancel.load(Ordering::SeqCst) {
						break;
					}
					if sender.send(ActorCommand::FireTimer { callback_id }).is_err() {
						break;
					}
					if !repeat {
						break;
					}
				}
			});
			Ok(Value::Null)
		}
		"timer.clear" => {
			let id = args.get("id").and_then(Value::as_u64).unwrap_or(0);
			if let Some(cancel) = shared
				.timer_cancels
				.lock()
				.unwrap_or_else(|p| p.into_inner())
				.remove(&id)
			{
				cancel.store(true, Ordering::SeqCst);
			}
			Ok(Value::Null)
		}
		"http.fetch" => dispatch_http_fetch(shared, &args),
		"key.matches" => Ok(Value::Bool(rusty_tui::keys::matches_key(
			args.get("data").and_then(Value::as_str).unwrap_or(""),
			args.get("keybinding").and_then(Value::as_str).unwrap_or(""),
		))),
		"key.keys" => {
			let key = args.get("key").and_then(Value::as_str).unwrap_or("");
			Ok(Value::Array(vec![Value::String(key.to_string())]))
		}
		"key.text" => Ok(Value::String(keybinding_hints::key_text(
			args.get("key").and_then(Value::as_str).unwrap_or(""),
		))),
		"key.hint" => Ok(Value::String(keybinding_hints::key_hint(
			args.get("key").and_then(Value::as_str).unwrap_or(""),
			args.get("description").and_then(Value::as_str).unwrap_or(""),
		))),
		method if method.starts_with("ui.") => {
			let ui_method = &method[3..];
			if let Some(host) = shared.host_slots.lock().ok().and_then(|slots| slots.ui.clone()) {
				return host.dispatch_ui(ext_index, ui_method, args);
			}
			HeadlessUiHost.dispatch_ui(ext_index, ui_method, args)
		}
		method if method.starts_with("theme.") => {
			if let Some(host) = shared.host_slots.lock().ok().and_then(|slots| slots.ui.clone()) {
				return host.dispatch_ui(ext_index, method, args);
			}
			default_theme_dispatch(method, args)
		}
		_ => {
			if let Some(host) = shared.host_slots.lock().ok().and_then(|slots| slots.actions.clone()) {
				return host.dispatch_action(ext_index, method, args);
			}
			Err(
				"Extension runtime not initialized. Action methods cannot be called during extension loading."
					.to_string(),
			)
		}
	}
}

struct HeadlessUiHost;

impl ExtensionUiHost for HeadlessUiHost {}

fn default_theme_dispatch(method: &str, args: Value) -> Result<Value, String> {
	let text = args.get("text").and_then(Value::as_str).unwrap_or("").to_string();
	match method {
		"theme.fg"
		| "theme.bg"
		| "theme.bold"
		| "theme.italic"
		| "theme.underline"
		| "theme.dim"
		| "theme.strikethrough" => Ok(Value::String(text)),
		_ => Ok(Value::Null),
	}
}

fn dispatch_http_fetch(shared: &Arc<ActorShared>, args: &Value) -> Result<Value, String> {
	let Some(handle) = shared.tokio_handle.clone() else {
		return Err("fetch is unavailable outside a Tokio runtime".to_string());
	};
	let url = required_str(args, "url")?.to_string();
	let method = args
		.get("method")
		.and_then(Value::as_str)
		.unwrap_or("GET")
		.to_uppercase();
	let headers = args.get("headers").cloned().unwrap_or(Value::Null);
	let body = args.get("body").and_then(Value::as_str).map(str::to_string);
	handle.block_on(async move {
		let client = reqwest::Client::new();
		let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|error| error.to_string())?;
		let mut request = client.request(method, &url);
		if let Some(headers) = headers.as_object() {
			for (name, value) in headers {
				if let Some(value) = value.as_str() {
					request = request.header(name, value);
				}
			}
		}
		if let Some(body) = body {
			request = request.body(body);
		}
		let response = request.send().await.map_err(|error| error.to_string())?;
		let status = response.status();
		let mut response_headers = serde_json::Map::new();
		for (name, value) in response.headers() {
			if let Ok(value) = value.to_str() {
				response_headers.insert(name.as_str().to_string(), Value::String(value.to_string()));
			}
		}
		let text = response.text().await.map_err(|error| error.to_string())?;
		Ok(json!({
			"ok": status.is_success(),
			"status": status.as_u16(),
			"statusText": status.canonical_reason().unwrap_or(""),
			"headers": response_headers,
			"url": url,
			"bodyText": text,
		}))
	})
}

fn register_tool(shared: &Arc<ActorShared>, ext_index: usize, args: Value) -> Result<(), String> {
	let name = required_str(&args, "name")?.to_string();
	let execute_callback = required_u64(&args, "executeId")?;
	let parameters = args.get("parameters").cloned().unwrap_or(json!({}));
	if !parameters.is_object() {
		return Err(format!("Tool \"{name}\" must define an object parameter schema."));
	}
	let source_info = source_info_for(shared, ext_index);
	let prompt_guidelines = args
		.get("promptGuidelines")
		.and_then(Value::as_array)
		.map(|items| {
			items
				.iter()
				.filter_map(Value::as_str)
				.map(str::to_string)
				.collect::<Vec<_>>()
		})
		.unwrap_or_default();
	let tool = RegisteredToolInfo {
		name: name.clone(),
		label: args.get("label").and_then(Value::as_str).unwrap_or(&name).to_string(),
		description: args
			.get("description")
			.and_then(Value::as_str)
			.unwrap_or("")
			.to_string(),
		prompt_snippet: args.get("promptSnippet").and_then(Value::as_str).map(str::to_string),
		prompt_guidelines,
		parameters,
		output_schema: args.get("outputSchema").cloned().filter(|value| !value.is_null()),
		constrained_sampling: args
			.get("constrainedSampling")
			.cloned()
			.filter(|value| !value.is_null()),
		render_shell: args.get("renderShell").and_then(Value::as_str).map(str::to_string),
		execution_mode: args.get("executionMode").and_then(Value::as_str).map(str::to_string),
		exposure: args.get("exposure").and_then(Value::as_str).map(str::to_string),
		default_active: args.get("defaultActive").and_then(Value::as_bool),
		namespace: args.get("namespace").cloned().filter(|value| !value.is_null()),
		annotations: args.get("annotations").cloned().filter(|value| !value.is_null()),
		extension_path: source_info.path.clone(),
		extension_index: ext_index,
		source_info,
		execute_callback,
		prepare_arguments_callback: args.get("prepareArgumentsId").and_then(Value::as_u64),
		prepare_loadout_callback: args.get("prepareLoadoutId").and_then(Value::as_u64),
		direct_call_error_callback: args.get("directCallErrorId").and_then(Value::as_u64),
		reaches_tools_callback: args.get("reachesToolsId").and_then(Value::as_u64),
		render_call_callback: args.get("renderCallId").and_then(Value::as_u64),
		render_result_callback: args.get("renderResultId").and_then(Value::as_u64),
	};
	let mut snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
	snapshot.tools.retain(|existing| existing.name != name);
	snapshot.tools.push(tool);
	Ok(())
}

fn required_str<'a>(args: &'a Value, field: &str) -> Result<&'a str, String> {
	args.get(field)
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
		.ok_or_else(|| format!("Missing required string field {field}"))
}

fn required_u64(args: &Value, field: &str) -> Result<u64, String> {
	args.get(field)
		.and_then(Value::as_u64)
		.ok_or_else(|| format!("Missing required callback id {field}"))
}

fn extension_path_for(shared: &Arc<ActorShared>, ext_index: usize) -> String {
	let snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
	snapshot
		.extensions
		.get(ext_index)
		.map(|extension| extension.path.clone())
		.unwrap_or_else(|| "<unknown>".to_string())
}

fn source_info_for(shared: &Arc<ActorShared>, ext_index: usize) -> SourceInfo {
	let snapshot = shared.snapshot.lock().unwrap_or_else(|p| p.into_inner());
	snapshot
		.extensions
		.get(ext_index)
		.map(|extension| extension.source_info.clone())
		.unwrap_or_else(|| {
			create_synthetic_source_info(
				&format!("<extension:{ext_index}>"),
				SyntheticSourceInfoOptions {
					source: "local".to_string(),
					scope: None,
					origin: None,
					base_dir: None,
					changelog_path: None,
				},
			)
		})
}
