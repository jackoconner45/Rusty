// Golden-frame driver for the TypeScript reference implementation.
//
// Reads a scenario JSON describing a deterministic component tree and writes the exact lines the
// reference renderer produces. The Rust driver (`crates/tui/src/bin/frame-dump.rs`) replays the same
// scenario through `rusty-tui`; both outputs must match byte for byte.
//
// Usage: node --import <source-resolver> parity/ts/frame-dump.ts <scenario.json>

import { readFileSync } from "node:fs";
import { parseColor, styleText } from "../../../pi/packages/tui/src/colors.ts";
import { renderLatex } from "../../../pi/packages/tui/src/latex.ts";
import { formatProgramResume, formatProgramResumeClear } from "../../../pi/packages/tui/src/program-resume.ts";
import { formatProgramStatus } from "../../../pi/packages/tui/src/program-status.ts";
import type { ProgramStatus } from "../../../pi/packages/tui/src/program-status.ts";
import type { Terminal } from "../../../pi/packages/tui/src/terminal.ts";
import { setCapabilities } from "../../../pi/packages/tui/src/terminal-image.ts";
import { TuiAltScreen } from "../../../pi/packages/tui/src/tui-alt-screen.ts";
import { TuiMainScreen } from "../../../pi/packages/tui/src/tui-main-screen.ts";
import { Box } from "../../../pi/packages/tui/src/components/box.ts";
import { CancellableLoader } from "../../../pi/packages/tui/src/components/cancellable-loader.ts";
import { Editor } from "../../../pi/packages/tui/src/components/editor.ts";
import { HStack } from "../../../pi/packages/tui/src/components/h-stack.ts";
import { Image } from "../../../pi/packages/tui/src/components/image.ts";
import { Loader } from "../../../pi/packages/tui/src/components/loader.ts";
import { Markdown } from "../../../pi/packages/tui/src/components/markdown.ts";
import { ScrollView } from "../../../pi/packages/tui/src/components/scroll-view.ts";
import { SelectList } from "../../../pi/packages/tui/src/components/select-list.ts";
import { SettingsList } from "../../../pi/packages/tui/src/components/settings-list.ts";
import { Spacer } from "../../../pi/packages/tui/src/components/spacer.ts";
import { Text } from "../../../pi/packages/tui/src/components/text.ts";
import { TruncatedText } from "../../../pi/packages/tui/src/components/truncated-text.ts";
import { VStack } from "../../../pi/packages/tui/src/components/v-stack.ts";
import type { Component, OverlayAnchor, OverlayHandle, OverlayOptions, TUI } from "../../../pi/packages/tui/src/tui.ts";

type Style = {
	fg?: string | number;
	bg?: string | number;
	bold?: boolean;
	dim?: boolean;
	italic?: boolean;
	underline?: boolean;
	strikethrough?: boolean;
	inverse?: boolean;
};

type SizeValue = number | string;

type SelectListThemeSpec = {
	selectedPrefix?: Style;
	selectedText?: Style;
	description?: Style;
	scrollInfo?: Style;
	noMatch?: Style;
};

type SettingsListThemeSpec = {
	label?: Style;
	value?: Style;
	description?: Style;
	cursor?: string;
	hint?: Style;
};

type ScrollViewOptionsSpec = {
	follow?: "none" | "end";
	primary?: boolean;
	overscroll?: "chain" | "contain";
	scrollbar?: "hidden" | "auto" | "always";
	scrollbarTrackStyle?: Style;
	scrollbarThumbStyle?: Style;
	scrollbarHideDelayMs?: number;
};

type SelectItemSpec = { value: string; label: string; description?: string };
type SettingItemSpec = {
	id: string;
	label: string;
	description?: string;
	currentValue: string;
	values?: string[];
};

type LoaderNode = {
	type: "loader" | "cancellable-loader";
	message?: string;
	indicator?: { frames?: string[]; intervalMs?: number };
	spinnerStyle?: Style;
	messageStyle?: Style;
};

type ImageNode = {
	type: "image";
	data: string;
	mimeType?: string;
	filename?: string;
	maxWidthCells?: number;
	maxHeightCells?: number;
	imageId?: number;
	dimensions?: { widthPx: number; heightPx: number };
	fallbackStyle?: Style;
};

type Node =
	| { type: "text"; text: string; paddingX?: number; paddingY?: number; style?: Style }
	| { type: "truncated-text"; text: string; paddingX?: number; paddingY?: number }
	| { type: "spacer"; lines?: number }
	| { type: "box"; paddingX?: number; paddingY?: number; children: Node[] }
	| { type: "v-stack"; gap?: number; children: Node[] }
	| { type: "h-stack"; gap?: number; children: Node[] }
	| { type: "markdown"; text: string }
	| { type: "latex"; text: string }
	| {
			type: "editor";
			text?: string;
			keys?: string[];
			paddingX?: number;
			terminalRows?: number;
			autocompleteMaxVisible?: number;
			focused?: boolean;
			borderColor?: Style;
			selectListTheme?: SelectListThemeSpec;
	  }
	| {
			type: "select-list";
			items: SelectItemSpec[];
			maxVisible?: number;
			selectedIndex?: number;
			filter?: string;
			layout?: { minPrimaryColumnWidth?: number; maxPrimaryColumnWidth?: number };
			theme?: SelectListThemeSpec;
	  }
	| {
			type: "settings-list";
			items: SettingItemSpec[];
			maxVisible?: number;
			enableSearch?: boolean;
			selected?: string;
			keys?: string[];
			theme?: SettingsListThemeSpec;
	  }
	| LoaderNode
	| { type: "scroll-view"; child: Node; options?: ScrollViewOptionsSpec; scrollTop?: number }
	| ImageNode
	| {
			type: "program-status";
			state: "idle" | "working" | "blocked" | "done" | "error" | "clear";
			app?: string;
			kind?: "permission" | "question" | "auth";
			message?: string;
	  }
	| {
			type: "program-resume";
			argv: string[];
			cwd?: string;
			sender: { token: string; pid: number; time: number };
			clear?: boolean;
	  };

type CapabilitiesSpec = {
	images?: "kitty" | "iterm2" | null;
	trueColor?: boolean;
	hyperlinks?: boolean;
};

type OverlayMarginSpec = number | { top?: number; right?: number; bottom?: number; left?: number };

type OverlayOptionsSpec = {
	width?: SizeValue;
	minWidth?: number;
	maxHeight?: SizeValue;
	anchor?: OverlayAnchor;
	offsetX?: number;
	offsetY?: number;
	row?: SizeValue;
	col?: SizeValue;
	margin?: OverlayMarginSpec;
	nonCapturing?: boolean;
};

type AltOptionsSpec = {
	wheelScrollLines?: number | "auto";
	mouse?: boolean;
	copyOnSelect?: boolean;
	scrollToEndIndicator?: string;
	scrollToEndIndicatorStyle?: Style;
	searchMatchStyle?: Style;
	searchCurrentMatchStyle?: Style;
};

type Operation =
	| { op: "add"; id: string; component: Node }
	| { op: "remove"; id: string }
	| { op: "set-text"; id: string; text: string }
	| { op: "force-render" }
	| { op: "resize"; columns: number; rows: number }
	| { op: "key"; data: string }
	| { op: "stop" }
	| { op: "write"; data: string }
	| { op: "focus"; id: string }
	| { op: "overlay"; id: string; component: Node; options?: OverlayOptionsSpec }
	| { op: "overlay-hide"; id: string }
	| { op: "overlay-set-hidden"; id: string; hidden: boolean }
	| { op: "overlay-focus"; id: string }
	| { op: "overlay-unfocus"; id: string }
	| { op: "set-layout-root"; component?: Node | null };

type Scenario = { width: number; root: Node; capabilities?: CapabilitiesSpec };
type TerminalScenario = {
	mode: "terminal" | "alt";
	columns: number;
	rows: number;
	capabilities?: CapabilitiesSpec;
	options?: AltOptionsSpec;
	operations: Operation[];
};

class RecordingTerminal implements Terminal {
	readonly chunks: string[] = [];
	cols: number;
	rowCount: number;
	private onInput?: (data: string) => void;
	private onResize?: () => void;

	constructor(columns: number, rows: number) {
		this.cols = columns;
		this.rowCount = rows;
	}

	start(onInput: (data: string) => void, onResize: () => void): void {
		this.onInput = onInput;
		this.onResize = onResize;
	}

	stop(): void {}

	async drainInput(): Promise<void> {}

	write(data: string): void {
		this.chunks.push(data);
	}

	get columns(): number {
		return this.cols;
	}

	get rows(): number {
		return this.rowCount;
	}

	get kittyProtocolActive(): boolean {
		return false;
	}

	moveBy(): void {}
	hideCursor(): void {}
	showCursor(): void {}
	clearLine(): void {}
	clearFromCursor(): void {}
	clearScreen(): void {}
	setTitle(): void {}
	setProgress(): void {}
	setProgramStatus(_status: ProgramStatus): void {}

	type(data: string): void {
		this.onInput?.(data);
	}

	resize(columns: number, rows: number): void {
		this.cols = columns;
		this.rowCount = rows;
		this.onResize?.();
	}
}

function style(value: string, s: Style | undefined): string {
	if (!s) return value;
	const styleResult = styleText(
		value,
		{
			...(s.fg !== undefined ? { fg: parseColor(s.fg) } : {}),
			...(s.bg !== undefined ? { bg: parseColor(s.bg) } : {}),
			...(s.bold ? { bold: true } : {}),
			...(s.dim ? { dim: true } : {}),
			...(s.italic ? { italic: true } : {}),
			...(s.underline ? { underline: true } : {}),
			...(s.strikethrough ? { strikethrough: true } : {}),
			...(s.inverse ? { inverse: true } : {}),
		},
		"truecolor",
	);
	return styleResult;
}

function themed(s: Style | undefined): (text: string) => string {
	if (!s) return (text: string) => text;
	return (text: string) => style(text, s);
}

function selectTheme(spec: SelectListThemeSpec | undefined): {
	selectedPrefix: (text: string) => string;
	selectedText: (text: string) => string;
	description: (text: string) => string;
	scrollInfo: (text: string) => string;
	noMatch: (text: string) => string;
} {
	return {
		selectedPrefix: themed(spec?.selectedPrefix),
		selectedText: themed(spec?.selectedText),
		description: themed(spec?.description),
		scrollInfo: themed(spec?.scrollInfo),
		noMatch: themed(spec?.noMatch),
	};
}

function settingsTheme(spec: SettingsListThemeSpec | undefined): {
	label: (text: string, selected: boolean) => string;
	value: (text: string, selected: boolean) => string;
	description: (text: string) => string;
	cursor: string;
	hint: (text: string) => string;
} {
	const label = themed(spec?.label);
	const value = themed(spec?.value);
	return {
		label: (text: string, _selected: boolean) => label(text),
		value: (text: string, _selected: boolean) => value(text),
		description: themed(spec?.description),
		cursor: spec?.cursor ?? "> ",
		hint: themed(spec?.hint),
	};
}

function linesComponent(lines: string[]): Component {
	return {
		render: () => lines,
		invalidate: () => {},
	};
}

function buildLoader(node: LoaderNode): Component {
	const spinner = themed(node.spinnerStyle);
	const messageColor = themed(node.messageStyle);
	const message = node.message ?? "Loading...";
	const ui = null as unknown as TUI;
	return node.type === "cancellable-loader"
		? new CancellableLoader(ui, spinner, messageColor, message, node.indicator)
		: new Loader(ui, spinner, messageColor, message, node.indicator);
}

function build(node: Node): Component {
	switch (node.type) {
		case "text":
			return new Text(style(node.text, node.style), node.paddingX ?? 0, node.paddingY ?? 0);
		case "truncated-text":
			return new TruncatedText(node.text, node.paddingX ?? 0, node.paddingY ?? 0);
		case "spacer":
			return new Spacer(node.lines ?? 1);
		case "box": {
			const box = new Box(node.paddingX ?? 1, node.paddingY ?? 0);
			for (const child of node.children) box.addChild(build(child));
			return box;
		}
		case "v-stack":
			return new VStack(
				node.children.map((child) => build(child)),
				{ gap: node.gap ?? 0 },
			);
		case "h-stack":
			return new HStack(
				node.children.map((child) => build(child)),
				{ gap: node.gap ?? 0 },
			);
		case "markdown":
			return new Markdown(
				node.text,
				0,
				0,
				{
					heading: (t: string) => t,
					link: (t: string) => t,
					linkUrl: (t: string) => t,
					code: (t: string) => t,
					codeBlock: (t: string) => t,
					codeBlockBorder: (t: string) => t,
					quote: (t: string) => t,
					quoteBorder: (t: string) => t,
					hr: (t: string) => t,
					listBullet: (t: string) => t,
					bold: (t: string) => t,
					italic: (t: string) => t,
					strikethrough: (t: string) => t,
					underline: (t: string) => t,
				},
				undefined,
				{ hyperlinks: false },
			);
		case "latex": {
			const rendered = renderLatex(node.text);
			return linesComponent(rendered === undefined ? [] : rendered.split("\n"));
		}
		case "editor": {
			const tui = {
				terminal: { rows: node.terminalRows ?? 24 },
				requestRender() {},
			} as unknown as TUI;
			const editor = new Editor(
				tui,
				{ borderColor: themed(node.borderColor), selectList: selectTheme(node.selectListTheme) },
				{ paddingX: node.paddingX ?? 0, autocompleteMaxVisible: node.autocompleteMaxVisible },
			);
			if (node.text !== undefined) editor.setText(node.text);
			for (const key of node.keys ?? []) editor.handleInput(key);
			editor.focused = node.focused ?? false;
			return editor;
		}
		case "select-list": {
			const list = new SelectList(
				node.items.map((item) => ({ value: item.value, label: item.label, description: item.description })),
				node.maxVisible ?? 5,
				selectTheme(node.theme),
				{
					minPrimaryColumnWidth: node.layout?.minPrimaryColumnWidth,
					maxPrimaryColumnWidth: node.layout?.maxPrimaryColumnWidth,
				},
			);
			if (node.filter !== undefined) list.setFilter(node.filter);
			if (node.selectedIndex !== undefined) list.setSelectedIndex(node.selectedIndex);
			return list;
		}
		case "settings-list": {
			const list = new SettingsList(
				node.items.map((item) => ({
					id: item.id,
					label: item.label,
					description: item.description,
					currentValue: item.currentValue,
					values: item.values,
				})),
				node.maxVisible ?? 5,
				settingsTheme(node.theme),
				() => {},
				() => {},
				{ enableSearch: node.enableSearch ?? false },
			);
			if (node.selected !== undefined) list.selectItem(node.selected);
			for (const key of node.keys ?? []) list.handleInput(key);
			return list;
		}
		case "loader":
		case "cancellable-loader":
			return buildLoader(node);
		case "scroll-view": {
			const options: Record<string, unknown> = {};
			if (node.options?.follow !== undefined) options.follow = node.options.follow;
			if (node.options?.primary !== undefined) options.primary = node.options.primary;
			if (node.options?.overscroll !== undefined) options.overscroll = node.options.overscroll;
			if (node.options?.scrollbar !== undefined) options.scrollbar = node.options.scrollbar;
			if (node.options?.scrollbarTrackStyle !== undefined) {
				options.scrollbarTrackStyle = themed(node.options.scrollbarTrackStyle);
			}
			if (node.options?.scrollbarThumbStyle !== undefined) {
				options.scrollbarThumbStyle = themed(node.options.scrollbarThumbStyle);
			}
			if (node.options?.scrollbarHideDelayMs !== undefined) {
				options.scrollbarHideDelayMs = node.options.scrollbarHideDelayMs;
			}
			const view = new ScrollView(build(node.child), options);
			if (node.scrollTop !== undefined) view.scrollTo(node.scrollTop);
			return view;
		}
		case "image": {
			const options: Record<string, unknown> = {};
			if (node.maxWidthCells !== undefined) options.maxWidthCells = node.maxWidthCells;
			if (node.maxHeightCells !== undefined) options.maxHeightCells = node.maxHeightCells;
			if (node.filename !== undefined) options.filename = node.filename;
			if (node.imageId !== undefined) options.imageId = node.imageId;
			const dimensions =
				node.dimensions !== undefined
					? { widthPx: node.dimensions.widthPx, heightPx: node.dimensions.heightPx }
					: undefined;
			return new Image(
				node.data,
				node.mimeType ?? "image/png",
				{ fallbackColor: themed(node.fallbackStyle) },
				options,
				dimensions,
			);
		}
		case "program-status": {
			const status: ProgramStatus = { state: node.state };
			if (node.app !== undefined) status.app = node.app;
			if (node.kind !== undefined) status.kind = node.kind;
			if (node.message !== undefined) status.message = node.message;
			return linesComponent([formatProgramStatus(status)]);
		}
		case "program-resume": {
			const sender = { token: node.sender.token, pid: node.sender.pid, time: node.sender.time };
			const sequence = node.clear
				? formatProgramResumeClear(sender)
				: formatProgramResume({ argv: node.argv, cwd: node.cwd }, sender);
			return linesComponent(sequence === undefined ? [] : [sequence]);
		}
	}
}

function applyCapabilities(capabilities: CapabilitiesSpec | undefined): void {
	if (!capabilities) return;
	setCapabilities({
		images: capabilities.images ?? null,
		trueColor: capabilities.trueColor ?? false,
		hyperlinks: capabilities.hyperlinks ?? false,
	});
}

function buildOverlayOptions(options: OverlayOptionsSpec | undefined): OverlayOptions | undefined {
	if (!options) return undefined;
	const result: OverlayOptions = {};
	if (options.width !== undefined) result.width = options.width;
	if (options.minWidth !== undefined) result.minWidth = options.minWidth;
	if (options.maxHeight !== undefined) result.maxHeight = options.maxHeight;
	if (options.anchor !== undefined) result.anchor = options.anchor;
	if (options.offsetX !== undefined) result.offsetX = options.offsetX;
	if (options.offsetY !== undefined) result.offsetY = options.offsetY;
	if (options.row !== undefined) result.row = options.row;
	if (options.col !== undefined) result.col = options.col;
	if (options.margin !== undefined) result.margin = options.margin;
	if (options.nonCapturing !== undefined) result.nonCapturing = options.nonCapturing;
	return result;
}

function buildAltOptions(options: AltOptionsSpec | undefined): Record<string, unknown> {
	const result: Record<string, unknown> = {};
	if (!options) return result;
	if (options.wheelScrollLines !== undefined) result.wheelScrollLines = options.wheelScrollLines;
	if (options.mouse !== undefined) result.mouse = options.mouse;
	if (options.copyOnSelect !== undefined) result.copyOnSelect = options.copyOnSelect;
	if (options.scrollToEndIndicator !== undefined) {
		const label = options.scrollToEndIndicator;
		const indicatorStyle = options.scrollToEndIndicatorStyle;
		result.scrollToEndIndicator = () => style(label, indicatorStyle);
	}
	if (options.searchMatchStyle !== undefined) result.searchMatchStyle = themed(options.searchMatchStyle);
	if (options.searchCurrentMatchStyle !== undefined) {
		result.searchCurrentMatchStyle = themed(options.searchCurrentMatchStyle);
	}
	return result;
}

const scenarioPath = process.argv[2];
if (!scenarioPath) {
	process.stderr.write("usage: frame-dump.ts <scenario.json>\n");
	process.exit(2);
}

async function flushRenderer(waitForTimers = false): Promise<void> {
	await new Promise((resolve) => setImmediate(resolve));
	await new Promise((resolve) => setImmediate(resolve));
	if (waitForTimers) {
		await new Promise((resolve) => setTimeout(resolve, 30));
	}
}

async function writeOutput(data: string): Promise<void> {
	await new Promise<void>((resolve) => process.stdout.write(data, () => resolve()));
	// Components such as loaders leave intervals running; exit so the reference process terminates.
	process.exit(0);
}

async function runTerminal(scenario: TerminalScenario): Promise<void> {
	applyCapabilities(scenario.capabilities);
	const terminal = new RecordingTerminal(scenario.columns, scenario.rows);
	const isAlt = scenario.mode === "alt";
	const tui = isAlt
		? new TuiAltScreen(terminal, undefined, undefined, buildAltOptions(scenario.options))
		: new TuiMainScreen(terminal);
	const components = new Map<string, Component>();
	const overlays = new Map<string, OverlayHandle>();
	const flush = () => flushRenderer(isAlt);
	tui.start();
	for (const operation of scenario.operations) {
		switch (operation.op) {
			case "add": {
				const component = build(operation.component);
				components.set(operation.id, component);
				tui.addChild(component);
				break;
			}
			case "remove": {
				const component = components.get(operation.id);
				if (component) tui.removeChild(component);
				components.delete(operation.id);
				break;
			}
			case "set-text": {
				const component = components.get(operation.id) as { setText?: (text: string) => void } | undefined;
				component?.setText?.(operation.text);
				break;
			}
			case "focus": {
				const component = components.get(operation.id);
				if (component) tui.setFocus(component);
				break;
			}
			case "set-layout-root": {
				if (isAlt) {
					(tui as TuiAltScreen).setLayoutRoot(operation.component ? build(operation.component) : undefined);
				}
				break;
			}
			case "overlay": {
				const handle = tui.showOverlay(build(operation.component), buildOverlayOptions(operation.options));
				overlays.set(operation.id, handle);
				await flushRenderer(true);
				break;
			}
			case "overlay-hide": {
				overlays.get(operation.id)?.hide();
				overlays.delete(operation.id);
				await flushRenderer(true);
				break;
			}
			case "overlay-set-hidden": {
				overlays.get(operation.id)?.setHidden(operation.hidden);
				await flushRenderer(true);
				break;
			}
			case "overlay-focus": {
				overlays.get(operation.id)?.focus();
				await flushRenderer(true);
				break;
			}
			case "overlay-unfocus": {
				overlays.get(operation.id)?.unfocus();
				await flushRenderer(true);
				break;
			}
			case "force-render":
				tui.requestRender(true);
				await flush();
				break;
			case "resize":
				terminal.resize(operation.columns, operation.rows);
				await flush();
				break;
			case "key":
				terminal.type(operation.data);
				await flush();
				break;
			case "stop":
				tui.stop();
				break;
			case "write":
				terminal.write(operation.data);
				break;
		}
	}
	tui.stop();
	await writeOutput(terminal.chunks.join(""));
}

const parsed = JSON.parse(readFileSync(scenarioPath, "utf8")) as Scenario | TerminalScenario;
if ("mode" in parsed && (parsed.mode === "terminal" || parsed.mode === "alt")) {
	await runTerminal(parsed);
} else {
	applyCapabilities(parsed.capabilities);
	const root = build(parsed.root);
	const lines = root.render(parsed.width);
	await writeOutput(`${lines.join("\n")}\n`);
}
