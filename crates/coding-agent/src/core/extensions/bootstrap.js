// Rusty extension runtime JS bootstrap (loaded into QuickJS before extensions).
// Rust calls the exported globals below; all payloads cross as JSON strings.

const __callbacks = new Map();
const __components = new Map();
const __eventHandlers = new Map();
const __eventBus = new Map();
const __timers = new Map();
let __nextCallbackId = 1;
let __nextComponentId = 1;
let __nextTimerId = 1;
let __nextPendingId = 1;
const __pendingPromises = new Map();
const __editorFactories = new Map();
const __autocompleteProviders = new Map();
let __nextAutocompleteProviderId = 1;
let __uiPromptDepth = 0;
function __rustyTrackPromise(id, promise) {
	const entry = { settled: false, payload: null };
	__pendingPromises.set(id, entry);
	Promise.resolve(promise).then(
		(value) => { entry.settled = true; entry.payload = JSON.stringify({ ok: true, value: typeof value === "string" ? value : value === undefined ? null : value }); },
		(error) => { entry.settled = true; entry.payload = JSON.stringify({ ok: false, error: error && error.message !== undefined ? error.message : String(error), stack: error && error.stack ? error.stack : null }); },
	);
}
function __rustyPollPromise(id) {
	const entry = __pendingPromises.get(id);
	if (!entry || !entry.settled) return null;
	__pendingPromises.delete(id);
	return entry.payload;
}

function __hostCall(extIndex, method, args = null) {
	const raw = __rustyHostCall(extIndex, method, JSON.stringify(args));
	let parsed;
	try {
		parsed = JSON.parse(raw);
	} catch (error) {
		throw new Error(`Extension host call ${method} failed: ${error && error.message ? error.message : error}`);
	}
	if (parsed && typeof parsed === "object" && typeof parsed.__error === "string") {
		throw new Error(parsed.__error);
	}
	return parsed;
}

function __opt(value) {
	return value === null || value === undefined ? undefined : value;
}

function __makeCallback(extIndex, kind, fn) {
	const id = __nextCallbackId++;
	__callbacks.set(id, { extIndex, kind, fn });
	return id;
}

function __makeComponent(extIndex, component) {
	if (component === null || component === undefined) return null;
	if (typeof component !== "object" || typeof component.render !== "function") return null;
	const id = __nextComponentId++;
	__components.set(id, { extIndex, component });
	return id;
}

function __makeTheme(extIndex) {
	return {
		fg(token, text) {
			return __hostCall(extIndex, "theme.fg", { token, text });
		},
		bg(token, text) {
			return __hostCall(extIndex, "theme.bg", { token, text });
		},
		bold(text) {
			return __hostCall(extIndex, "theme.bold", { text });
		},
		italic(text) {
			return __hostCall(extIndex, "theme.italic", { text });
		},
		underline(text) {
			return __hostCall(extIndex, "theme.underline", { text });
		},
		dim(text) {
			return __hostCall(extIndex, "theme.dim", { text });
		},
		strikethrough(text) {
			return __hostCall(extIndex, "theme.strikethrough", { text });
		},
		accent: "accent",
		muted: "muted",
		dimColor: "dim",
		error: "error",
		success: "success",
		warning: "warning",
	};
}

function __makeSignal() {
	return {
		aborted: false,
		reason: undefined,
		addEventListener() {},
		removeEventListener() {},
		throwIfAborted() {},
	};
}

function __makeSessionManagerProxy(extIndex) {
	const proxy = {};
	for (const name of ["getEntries", "getBranch", "getLeafId", "getSessionFile", "getSessionId", "getSessionName", "getCwd"]) {
		proxy[name] = (...args) => __hostCall(extIndex, "sessionManager." + name, args);
	}
	return proxy;
}

function __makeModelRegistryProxy(extIndex) {
	const proxy = {};
	for (const name of ["getAvailable", "getAll", "getModel", "getProvider", "hasConfiguredAuth", "getAllModels"]) {
		proxy[name] = (...args) => __hostCall(extIndex, "modelRegistry." + name, args);
	}
	return proxy;
}

function __makeTuiStub(extIndex) {
	return {
		requestRender() {
			__hostCall(extIndex, "ui.requestRender", null);
		},
		invalidate() {
			__hostCall(extIndex, "ui.requestRender", null);
		},
		start() {},
		stop() {},
		setFocus() {},
		addInputListener() { return () => {}; },
		removeInputListener() {},
		getSize() { return { rows: 30, cols: 100 }; },
	};
}

function __makeKeybindingsStub(extIndex) {
	return {
		matches(data, keybinding) {
			return !!__hostCall(extIndex, "key.matches", { data, keybinding });
		},
		keyText(key) {
			return __hostCall(extIndex, "key.text", { key });
		},
		keyHint(key, description) {
			return __hostCall(extIndex, "key.hint", { key, description });
		},
		getKeys(key) {
			return __hostCall(extIndex, "key.keys", { key }) ?? [];
		},
	};
}

function __makeUi(extIndex, info) {
	const withPrompt = async (kind, title, run) => {
		const outer = __uiPromptDepth === 0;
		if (outer) {
			__uiPromptDepth++;
			const start = { type: "ui_prompt_start", reason: "ui_prompt", kind, ...(title ? { title } : {}) };
			await __rustyDispatchEvent("ui_prompt_start", JSON.stringify(start), JSON.stringify(info ?? {}));
		}
		try {
			return await run();
		} finally {
			if (outer) {
				__uiPromptDepth--;
				const end = { type: "ui_prompt_end", reason: "ui_prompt", kind, ...(title ? { title } : {}) };
				await __rustyDispatchEvent("ui_prompt_end", JSON.stringify(end), JSON.stringify(info ?? {}));
			}
		}
	};
	const ui = {
		async select(title, options, opts) {
			return await withPrompt("select", title, async () => __opt(await __hostCall(extIndex, "ui.select", { title, options, opts: opts ?? null })));
		},
		async confirm(title, message, opts) {
			return await withPrompt("confirm", title, async () => !!(await __hostCall(extIndex, "ui.confirm", { title, message, opts: opts ?? null })));
		},
		async input(title, placeholder, opts) {
			return await withPrompt("input", title, async () => __opt(await __hostCall(extIndex, "ui.input", { title, placeholder: placeholder ?? null, opts: opts ?? null })));
		},
		async editor(title, prefill, opts) {
			return await withPrompt("editor", title, async () => __opt(await __hostCall(extIndex, "ui.editor", { title, prefill: prefill ?? null, opts: opts ?? null })));
		},
		notify(message, type) {
			__hostCall(extIndex, "ui.notify", { message, type: type ?? "info" });
		},
		onTerminalInput(handler) {
			const id = __makeCallback(extIndex, "terminalInput", handler);
			__hostCall(extIndex, "ui.onTerminalInput", { id });
			return () => __hostCall(extIndex, "ui.offTerminalInput", { id });
		},
		setStatus(key, text) {
			__hostCall(extIndex, "ui.setStatus", { key, text: text ?? null });
		},
		setWorkingMessage(message) {
			__hostCall(extIndex, "ui.setWorkingMessage", { message: message ?? null });
		},
		setWorkingVisible(visible) {
			__hostCall(extIndex, "ui.setWorkingVisible", { visible });
		},
		setWorkingIndicator(options) {
			__hostCall(extIndex, "ui.setWorkingIndicator", { options: options ?? null });
		},
		setHiddenThinkingLabel(label) {
			__hostCall(extIndex, "ui.setHiddenThinkingLabel", { label: label ?? null });
		},
		setWidget(key, content, options) {
			let lines = null;
			if (Array.isArray(content)) lines = content;
			else if (typeof content === "function") {
				const id = __makeCallback(extIndex, "widgetFactory", content);
				lines = { factoryId: id };
			}
			__hostCall(extIndex, "ui.setWidget", { key, content: lines, placement: options?.placement ?? "aboveEditor" });
		},
		setFooter(factory) {
			const id = typeof factory === "function" ? __makeCallback(extIndex, "footerFactory", factory) : null;
			__hostCall(extIndex, "ui.setFooter", { factoryId: id, lines: Array.isArray(factory) ? factory : null });
		},
		setHeader(factory) {
			const id = typeof factory === "function" ? __makeCallback(extIndex, "headerFactory", factory) : null;
			__hostCall(extIndex, "ui.setHeader", { factoryId: id });
		},
		setTitle(title) {
			__hostCall(extIndex, "ui.setTitle", { title });
		},
		pasteToEditor(text) {
			__hostCall(extIndex, "ui.pasteToEditor", { text });
		},
		setEditorText(text) {
			__hostCall(extIndex, "ui.setEditorText", { text });
		},
		getEditorText() {
			return __hostCall(extIndex, "ui.getEditorText", null) ?? "";
		},
		addAutocompleteProvider(factory) {
			const id = __makeCallback(extIndex, "autocompleteFactory", factory);
			__hostCall(extIndex, "ui.addAutocompleteProvider", { id });
		},
		setEditorComponent(factory) {
			if (typeof factory === "function") __editorFactories.set(extIndex, factory);
			else __editorFactories.delete(extIndex);
			const id = typeof factory === "function" ? __makeCallback(extIndex, "editorFactory", factory) : null;
			__hostCall(extIndex, "ui.setEditorComponent", { id });
		},
		getEditorComponent() {
			return __editorFactories.get(extIndex);
		},
		getAllThemes() {
			return __hostCall(extIndex, "ui.getAllThemes", null) ?? [];
		},
		getTheme(name) {
			return __hostCall(extIndex, "ui.getTheme", { name }) ?? undefined;
		},
		setTheme(theme) {
			return __hostCall(extIndex, "ui.setTheme", { theme: typeof theme === "string" ? theme : null });
		},
		getToolsExpanded() {
			return !!__hostCall(extIndex, "ui.getToolsExpanded", null);
		},
		setToolsExpanded(expanded) {
			__hostCall(extIndex, "ui.setToolsExpanded", { expanded });
		},
		async custom(factory, options) {
			if (!info || info.mode !== "tui") return undefined;
			return await withPrompt("custom", undefined, async () => {
			const tui = __makeTuiStub(extIndex);
			const theme = __makeTheme(extIndex);
			const kb = __makeKeybindingsStub(extIndex);
			const resolvedOptions = options && typeof options === "object" ? {
				overlay: !!options.overlay,
				overlayOptions: typeof options.overlayOptions === "function" ? options.overlayOptions() : options.overlayOptions,
			} : null;
			return await new Promise((resolve, reject) => {
				let settled = false;
				const done = (value) => {
					if (settled) return;
					settled = true;
					__hostCall(extIndex, "ui.customClose", {});
					resolve(value);
				};
				(async () => {
					try {
						const component = await factory(tui, theme, kb, done);
						if (!component) {
							done(undefined);
							return;
						}
						if (Array.isArray(component)) {
							__hostCall(extIndex, "ui.custom", { lines: component, options: resolvedOptions });
							if (!settled) { settled = true; resolve(undefined); }
							return;
						}
						const componentId = __makeComponent(extIndex, component);
						if (componentId !== null) {
							__hostCall(extIndex, "ui.custom", { componentId, options: resolvedOptions });
						} else {
							done(undefined);
						}
					} catch (error) {
						reject(error);
					}
				})();
			});
			});
		},
	};
	return ui;
}

function __makeContext(extIndex, info) {
	info = info || {};
	globalThis.__rustyCurrentExtIndex = extIndex;
	const ui = __makeUi(extIndex, info);
	const signal = __makeSignal();
	signal.aborted = !!info.aborted;
	const ctx = {
		cwd: info.cwd ?? "",
		mode: info.mode ?? "print",
		hasUI: !!info.hasUI,
		ui,
		signal,
		model: info.model ?? undefined,
		isIdle() {
			return !!__hostCall(extIndex, "isIdle", null);
		},
		isProjectTrusted() {
			return !!__hostCall(extIndex, "isProjectTrusted", null);
		},
		hasPendingMessages() {
			return !!__hostCall(extIndex, "hasPendingMessages", null);
		},
		getContextUsage() {
			return __opt(__hostCall(extIndex, "getContextUsage", null));
		},
		getSystemPrompt() {
			return __hostCall(extIndex, "getSystemPrompt", null) ?? "";
		},
		getSystemPromptOptions() {
			return __hostCall(extIndex, "getSystemPromptOptions", null) ?? {};
		},
		get modelRegistry() {
			return __makeModelRegistryProxy(extIndex);
		},
		get sessionManager() {
			return __makeSessionManagerProxy(extIndex);
		},
		sendMessage(message, options) {
			return __hostCall(extIndex, "sendMessage", { message, options: options ?? null });
		},
		sendUserMessage(content, options) {
			return __hostCall(extIndex, "sendUserMessage", { content, options: options ?? null });
		},
		appendEntry(customType, data) {
			return __hostCall(extIndex, "appendEntry", { customType, data: data ?? null });
		},
		appendUsage(record) {
			return __hostCall(extIndex, "appendUsage", { record });
		},
		setSessionName(name) {
			return __hostCall(extIndex, "setSessionName", { name });
		},
		getSessionName() {
			return __opt(__hostCall(extIndex, "getSessionName", null));
		},
		setLabel(entryId, label) {
			return __hostCall(extIndex, "setLabel", { entryId, label: label ?? null });
		},
		exec(command, args, options) {
			return __hostCall(extIndex, "exec", { command, args: args ?? [], options: options ?? null });
		},
		getActiveTools() {
			return __hostCall(extIndex, "getActiveTools", null) ?? [];
		},
		getAllTools() {
			return __hostCall(extIndex, "getAllTools", null) ?? [];
		},
		setActiveTools(names) {
			return __hostCall(extIndex, "setActiveTools", { toolNames: names });
		},
		getSettings() {
			return __hostCall(extIndex, "getSettings", null) ?? {};
		},
		getCommands() {
			return __hostCall(extIndex, "getCommands", null) ?? [];
		},
		setModel(model) {
			return __hostCall(extIndex, "setModel", { model });
		},
		getThinkingLevel() {
			return __hostCall(extIndex, "getThinkingLevel", null);
		},
		setThinkingLevel(level) {
			return __hostCall(extIndex, "setThinkingLevel", { level });
		},
		abort() {
			return __hostCall(extIndex, "abort", null);
		},
		compact(options) {
			return __hostCall(extIndex, "compact", { options: options ?? null });
		},
		executeTool(name, args, options) {
			return __hostCall(extIndex, "executeTool", { toolName: name, args, options: options ?? null });
		},
		async waitForIdle() {
			while (!__hostCall(extIndex, "isIdle", null)) {
				await new Promise((resolve) => setTimeout(resolve, 10));
			}
		},
		newSession(options) {
			return __hostCall(extIndex, "newSession", { options: options ?? null });
		},
		fork(entryId, options) {
			return __hostCall(extIndex, "fork", { entryId, options: options ?? null });
		},
		navigateTree(targetId, options) {
			return __hostCall(extIndex, "navigateTree", { targetId, options: options ?? null });
		},
		switchSession(sessionPath, options) {
			return __hostCall(extIndex, "switchSession", { sessionPath, options: options ?? null });
		},
		reload() {
			return __hostCall(extIndex, "reload", null);
		},
	};
	return ctx;
}

function __normalizeSchema(schema) {
	if (Array.isArray(schema)) return schema.map(__normalizeSchema);
	if (schema && typeof schema === "object") {
		const out = {};
		for (const [key, value] of Object.entries(schema)) {
			if (key === "__optional") continue;
			out[key] = __normalizeSchema(value);
		}
		if (schema.__optional) out.__optional = true;
		return out;
	}
	return schema;
}

function __stripOptional(schema) {
	if (Array.isArray(schema)) return schema.map(__stripOptional);
	if (schema && typeof schema === "object") {
		const out = {};
		for (const [key, value] of Object.entries(schema)) {
			if (key === "__optional") continue;
			out[key] = __stripOptional(value);
		}
		return out;
	}
	return schema;
}

function __finalizeToolSchema(def) {
	let params = __stripOptional(def.parameters ?? { type: "object", properties: {} });
	if (params && params.type === "object" && params.properties) {
		const required = Array.isArray(params.required) ? [...params.required] : [];
		for (const [key, value] of Object.entries(def.parameters?.properties ?? {})) {
			if (!value.__optional && !required.includes(key)) required.push(key);
		}
		if (required.length > 0) params.required = required;
	}
	return params;
}

function __makeApi(extIndex) {
	const api = {};
	api.on = (event, handler) => {
		if (typeof event !== "string" || typeof handler !== "function") {
			throw new Error("pi.on(event, handler) requires an event name and handler function");
		}
		const id = __makeCallback(extIndex, "event", handler);
		const entry = { id, extIndex };
		const list = __eventHandlers.get(event) ?? [];
		list.push(entry);
		__eventHandlers.set(event, list);
		__hostCall(extIndex, "event.on", { event, id });
		return () => {
			const current = __eventHandlers.get(event);
			if (!current) return;
			const index = current.indexOf(entry);
			if (index === -1) return;
			current.splice(index, 1);
			if (current.length === 0) __eventHandlers.delete(event);
			__hostCall(extIndex, "event.off", { event, id });
		};
	};
	api.registerTool = (def) => {
		if (!def || typeof def !== "object" || typeof def.name !== "string" || !def.name) {
			throw new Error("registerTool() requires a tool definition with a name");
		}
		if (typeof def.parameters !== "object" || def.parameters === null || Array.isArray(def.parameters)) {
			throw new Error(`Tool "${def.name}" registered by extension "${__extensions[extIndex]?.path ?? "<unknown>"}" must define an object parameter schema.`);
		}
		if (typeof def.execute !== "function") {
			throw new Error(`Tool "${def.name}" registered by extension "${__extensions[extIndex]?.path ?? "<unknown>"}" must define execute().`);
		}
		const meta = {
			name: def.name,
			label: def.label ?? def.name,
			description: def.description ?? "",
			promptSnippet: def.promptSnippet ?? null,
			promptGuidelines: Array.isArray(def.promptGuidelines) ? def.promptGuidelines : [],
			parameters: __finalizeToolSchema(def),
			outputSchema: def.outputSchema ? __stripOptional(def.outputSchema) : null,
			constrainedSampling: def.constrainedSampling === false ? null : def.constrainedSampling ?? null,
			renderShell: def.renderShell ?? null,
			executionMode: def.executionMode ?? null,
			exposure: def.exposure ?? null,
			defaultActive: typeof def.defaultActive === "boolean" ? def.defaultActive : null,
			namespace: def.namespace ?? null,
			annotations: def.annotations ?? null,
			executeId: __makeCallback(extIndex, "tool.execute", def.execute),
		};
		for (const [field, key] of [
			["prepareArguments", "prepareArgumentsId"],
			["prepareLoadout", "prepareLoadoutId"],
			["directCallError", "directCallErrorId"],
			["reachesTools", "reachesToolsId"],
			["renderCall", "renderCallId"],
			["renderResult", "renderResultId"],
		]) {
			if (typeof def[field] === "function") meta[key] = __makeCallback(extIndex, "tool." + field, def[field]);
		}
		__hostCall(extIndex, "registerTool", meta);
	};
	api.registerCommand = (name, options) => {
		if (typeof name !== "string" || name.length === 0) {
			throw new Error(`Command registered by extension must have a non-empty string name.`);
		}
		if (!options || typeof options.handler !== "function") {
			throw new Error(`Command "/${name}" must define handler().`);
		}
		const meta = {
			name,
			description: options.description ?? null,
			handlerId: __makeCallback(extIndex, "command", options.handler),
		};
		if (typeof options.getArgumentCompletions === "function") {
			meta.argumentCompletionsId = __makeCallback(extIndex, "command.arguments", options.getArgumentCompletions);
		}
		__hostCall(extIndex, "registerCommand", meta);
	};
	api.registerShortcut = (shortcut, options) => {
		if (typeof shortcut !== "string" || !options || typeof options.handler !== "function") {
			throw new Error("registerShortcut(shortcut, { handler }) requires a shortcut string and handler function");
		}
		__hostCall(extIndex, "registerShortcut", {
			shortcut,
			description: options.description ?? null,
			handlerId: __makeCallback(extIndex, "shortcut", options.handler),
		});
	};
	api.registerFlag = (name, options) => {
		if (typeof name !== "string" || !options || (options.type !== "boolean" && options.type !== "string")) {
			throw new Error(`Invalid flag definition for "${name}": type must be "boolean" or "string"`);
		}
		if (options.default !== undefined && typeof options.default !== options.type) {
			throw new Error(`Invalid default for flag "${name}": expected ${options.type}, got ${typeof options.default}`);
		}
		__hostCall(extIndex, "registerFlag", {
			name,
			description: options.description ?? null,
			type: options.type,
			default: options.default === undefined ? null : options.default,
		});
	};
	api.getFlag = (name) => __opt(__hostCall(extIndex, "getFlag", { name }));
	api.registerMessageRenderer = (customType, renderer) => {
		__hostCall(extIndex, "registerMessageRenderer", {
			customType,
			callbackId: __makeCallback(extIndex, "messageRenderer", renderer),
		});
	};
	api.registerEntryRenderer = (customType, renderer) => {
		__hostCall(extIndex, "registerEntryRenderer", {
			customType,
			callbackId: __makeCallback(extIndex, "entryRenderer", renderer),
		});
	};
	api.registerMarkdownTransformer = (transformer, options) => {
		__hostCall(extIndex, "registerMarkdownTransformer", {
			callbackId: __makeCallback(extIndex, "markdownTransformer", transformer),
			messageTypes: options?.messageTypes ?? ["user", "assistant", "assistant-thinking"],
		});
	};
	api.registerToolRenderer = (resolver) => {
		__hostCall(extIndex, "registerToolRenderer", {
			callbackId: __makeCallback(extIndex, "toolRenderer", resolver),
		});
	};
	api.registerProvider = (providerOrName, config) => {
		if (typeof providerOrName === "string") {
			if (!config) throw new Error("Provider config is required when registering by name");
			__hostCall(extIndex, "registerProvider", { name: providerOrName, config });
			return;
		}
		if (!providerOrName || typeof providerOrName !== "object") {
			throw new Error("registerProvider requires a provider name and config or a provider object");
		}
		__hostCall(extIndex, "registerProvider", {
			name: providerOrName.id ?? providerOrName.name,
			config: __stripOptional(providerOrName),
		});
	};
	api.unregisterProvider = (name) => __hostCall(extIndex, "unregisterProvider", { name });
	api.registerVirtualModel = (model) => {
		const routeId = typeof model?.route === "function" ? __makeCallback(extIndex, "virtualModel.route", model.route) : null;
		const definition = __stripOptional({ ...model, route: undefined });
		__hostCall(extIndex, "registerVirtualModel", { definition, routeId });
	};
	api.unregisterVirtualModel = (provider, id) => __hostCall(extIndex, "unregisterVirtualModel", { provider, id });
	api.registerPendingNamespace = (namespace, ready) => {
		const id = __makeCallback(extIndex, "pendingNamespace.ready", () => ready);
		__hostCall(extIndex, "registerPendingNamespace", { namespace, callbackId: id });
	};
	api.getPendingNamespaces = () => __hostCall(extIndex, "getPendingNamespaces", null) ?? [];
	api.getMcpServers = () => [];
	api.registerMcpServer = () => {
		throw new Error("unsupported: MCP servers are out of scope in Rusty");
	};
	api.unregisterMcpServer = () => {
		throw new Error("unsupported: MCP servers are out of scope in Rusty");
	};
	api.isIdle = () => !!__hostCall(extIndex, "isIdle", null);
	api.isProjectTrusted = () => !!__hostCall(extIndex, "isProjectTrusted", null);
	api.hasPendingMessages = () => !!__hostCall(extIndex, "hasPendingMessages", null);
	api.getContextUsage = () => __opt(__hostCall(extIndex, "getContextUsage", null));
	api.getSystemPrompt = () => __hostCall(extIndex, "getSystemPrompt", null) ?? "";
	api.getSystemPromptOptions = () => __hostCall(extIndex, "getSystemPromptOptions", null) ?? {};
	api.sendMessage = (message, options) => __hostCall(extIndex, "sendMessage", { message, options: options ?? null });
	api.sendUserMessage = (content, options) => __hostCall(extIndex, "sendUserMessage", { content, options: options ?? null });
	api.appendEntry = (customType, data) => __hostCall(extIndex, "appendEntry", { customType, data: data ?? null });
	api.appendUsage = (record) => __hostCall(extIndex, "appendUsage", { record });
	api.setSessionName = (name) => __hostCall(extIndex, "setSessionName", { name });
	api.getSessionName = () => __opt(__hostCall(extIndex, "getSessionName", null));
	api.setLabel = (entryId, label) => __hostCall(extIndex, "setLabel", { entryId, label: label ?? null });
	api.exec = (command, args, options) => __hostCall(extIndex, "exec", { command, args: args ?? [], options: options ?? null });
	api.getActiveTools = () => __hostCall(extIndex, "getActiveTools", null) ?? [];
	api.getAllTools = () => __hostCall(extIndex, "getAllTools", null) ?? [];
	api.setActiveTools = (names) => __hostCall(extIndex, "setActiveTools", { toolNames: names });
	api.getSettings = () => __hostCall(extIndex, "getSettings", null) ?? {};
	api.getCommands = () => __hostCall(extIndex, "getCommands", null) ?? [];
	api.setModel = (model) => __hostCall(extIndex, "setModel", { model });
	api.getThinkingLevel = () => __hostCall(extIndex, "getThinkingLevel", null);
	api.setThinkingLevel = (level) => __hostCall(extIndex, "setThinkingLevel", { level });
	api.abort = () => __hostCall(extIndex, "abort", null);
	api.compact = (options) => __hostCall(extIndex, "compact", { options: options ?? null });
	api.executeTool = (name, args, options) => __hostCall(extIndex, "executeTool", { toolName: name, args, options: options ?? null });
	api.waitForIdle = async () => {
		while (!__hostCall(extIndex, "isIdle", null)) {
			await new Promise((resolve) => setTimeout(resolve, 10));
		}
	};
	api.newSession = (options) => __hostCall(extIndex, "newSession", { options: options ?? null });
	api.fork = (entryId, options) => __hostCall(extIndex, "fork", { entryId, options: options ?? null });
	api.navigateTree = (targetId, options) => __hostCall(extIndex, "navigateTree", { targetId, options: options ?? null });
	api.switchSession = (sessionPath, options) => __hostCall(extIndex, "switchSession", { sessionPath, options: options ?? null });
	api.reload = () => __hostCall(extIndex, "reload", null);
	Object.defineProperty(api, "modelRegistry", { get() { return __makeModelRegistryProxy(extIndex); } });
	Object.defineProperty(api, "sessionManager", { get() { return __makeSessionManagerProxy(extIndex); } });
	api.events = {
		emit(channel, data) {
			const list = __eventBus.get(channel);
			if (!list) return;
			for (const entry of [...list]) {
				Promise.resolve()
					.then(() => entry.handler(data))
					.catch((error) => {
						__hostCall(entry.extIndex, "reportError", {
							event: "events:" + channel,
							message: error && error.message ? error.message : String(error),
							stack: error && error.stack ? error.stack : null,
						});
					});
			}
		},
		on(channel, handler) {
			if (typeof handler !== "function") throw new Error("pi.events.on requires a handler function");
			const entry = { extIndex, handler };
			const list = __eventBus.get(channel) ?? [];
			list.push(entry);
			__eventBus.set(channel, list);
			return () => {
				const current = __eventBus.get(channel);
				if (!current) return;
				const index = current.indexOf(entry);
				if (index !== -1) current.splice(index, 1);
				if (current.length === 0) __eventBus.delete(channel);
			};
		},
	};
	return api;
}

const __extensions = [];

async function __rustyRunFactory(extIndex, path, factory, resolvedPath) {
	__extensions[extIndex] = { path, resolvedPath };
	globalThis.__rustyCurrentExtIndex = extIndex;
	if (typeof factory !== "function") {
		throw new Error(`Extension does not export a valid factory function: ${path}`);
	}
	const api = __makeApi(extIndex);
	globalThis.pi = api;
	try {
		await factory(api);
	} finally {
		globalThis.pi = undefined;
	}
	return true;
}

async function __rustyDispatchEvent(eventName, eventJson, ctxInfoJson) {
	const event = JSON.parse(eventJson);
	const info = ctxInfoJson ? JSON.parse(ctxInfoJson) : {};
	const results = [];
	const list = (__eventHandlers.get(eventName) ?? []).slice();
	for (const entry of list) {
		const callback = __callbacks.get(entry.id);
		if (!callback) continue;
		const ctx = __makeContext(entry.extIndex, info);
		try {
			const value = await callback.fn(event, ctx);
			results.push({ extIndex: entry.extIndex, result: value === undefined ? null : value });
			if (eventName === "input" && value && typeof value === "object") {
				if (value.action === "transform") {
					event.text = value.text;
					if (value.images !== undefined) event.images = value.images;
				} else if (value.action === "handled") {
					break;
				}
			}
			if ((eventName === "context" || eventName === "context_with_system") && value && value.messages !== undefined) {
				event.messages = value.messages;
			}
			if (eventName === "message_end" && value && value.message !== undefined) {
				event.message = value.message;
			}
			if (eventName === "before_provider_request" && value !== undefined) {
				event.payload = value;
			}
			if ((eventName === "turn_end" || eventName === "agent_before_settle") && value && typeof value === "object") {
				if (value.entries !== undefined) event.entries = value.entries;
				if (typeof value.continue === "boolean") event.continue = value.continue;
			}
		} catch (error) {
			__hostCall(entry.extIndex, "reportError", {
				event: eventName,
				message: error && error.message ? error.message : String(error),
				stack: error && error.stack ? error.stack : null,
			});
			results.push({ extIndex: entry.extIndex, error: error && error.message ? error.message : String(error) });
		}
	}
	return JSON.stringify({ event, results });
}

async function __rustyInvokeCallback(callbackId, payloadJson) {
	const entry = __callbacks.get(callbackId);
	if (!entry) return JSON.stringify({ __error: `Unknown extension callback ${callbackId}` });
	const payload = payloadJson ? JSON.parse(payloadJson) : {};
	const ctx = payload.__ctx ? __makeContext(entry.extIndex, payload.__ctx) : undefined;
	try {
		let args = payload.args ?? [];
		if (payload.__kind === "tool.execute") {
			const toolCallId = payload.toolCallId;
			const params = payload.params;
			const signal = __makeSignal();
			signal.aborted = !!payload.__ctx?.aborted;
			const onUpdate = payload.__hasUpdate ? (result) => {
				__hostCall(entry.extIndex, "tool.update", { result });
			} : undefined;
			const value = await entry.fn(toolCallId, params, signal, onUpdate, ctx);
			return JSON.stringify({ value: value ?? null });
		}
		if (payload.__kind === "command") {
			const value = await entry.fn(payload.args ?? "", ctx ?? __makeContext(entry.extIndex, payload.__ctx ?? {}));
			return JSON.stringify({ value: value ?? null });
		}
		if (payload.__kind === "shortcut") {
			const value = await entry.fn(ctx ?? __makeContext(entry.extIndex, payload.__ctx ?? {}));
			return JSON.stringify({ value: value ?? null });
		}
		if (payload.__kind === "render") {
			const theme = __makeTheme(entry.extIndex);
			const context = __makeToolRenderContext(entry.extIndex, payload.context ?? {});
			const callArgs = payload.renderKind === "call"
				? [payload.args?.[0], theme, context]
				: [payload.args?.[0], payload.args?.[1], theme, context];
			const component = await entry.fn(...callArgs);
			return JSON.stringify({ value: { componentId: __makeComponent(entry.extIndex, component) } });
		}
		const value = await entry.fn(...args);
		return JSON.stringify({ value: value === undefined ? null : value });
	} catch (error) {
		return JSON.stringify({
			__error: error && error.message ? error.message : String(error),
			stack: error && error.stack ? error.stack : null,
		});
	}
}

function __makeToolRenderContext(extIndex, context) {
	return {
		...context,
		theme: __makeTheme(extIndex),
		invalidate() {},
	};
}

let __rustyRenderLines = [];
function __rustyDisposeComponent(componentId) {
	const entry = __components.get(componentId);
	if (!entry) return JSON.stringify({ value: null });
	try {
		if (typeof entry.component.dispose === "function") entry.component.dispose();
	} catch (error) {}
	__components.delete(componentId);
	return JSON.stringify({ value: null });
}

function __rustyRenderComponent(componentId, width) {
	const entry = __components.get(componentId);
	if (!entry) return JSON.stringify({ __error: `Unknown component ${componentId}` });
	try {
		const lines = entry.component.render(width) ?? [];
		return JSON.stringify({ lines });
	} catch (error) {
		return JSON.stringify({ __error: error && error.message ? error.message : String(error) });
	}
}

function __rustyHandleComponentInput(componentId, data) {
	const entry = __components.get(componentId);
	if (!entry) return JSON.stringify({ __error: `Unknown component ${componentId}` });
	try {
		if (typeof entry.component.handleInput === "function") entry.component.handleInput(data);
		return JSON.stringify({ value: null });
	} catch (error) {
		return JSON.stringify({ __error: error && error.message ? error.message : String(error) });
	}
}

async function __rustyInvokeRawCallback(callbackId, argsJson) {
	const entry = __callbacks.get(callbackId);
	if (!entry) return JSON.stringify({ __error: `Unknown extension callback ${callbackId}` });
	try {
		const args = JSON.parse(argsJson);
		if (entry.kind === "messageRenderer" || entry.kind === "entryRenderer") {
			const theme = __makeTheme(entry.extIndex);
			const argList = Array.isArray(args) ? args : [args];
			const component = await entry.fn(argList[0], argList[1], theme);
			return JSON.stringify({
				value: component ? { componentId: __makeComponent(entry.extIndex, component) } : null,
			});
		}
		const value = await entry.fn(...(Array.isArray(args) ? args : [args]));
		return JSON.stringify({ value: value === undefined ? null : value });
	} catch (error) {
		return JSON.stringify({
			__error: error && error.message ? error.message : String(error),
			stack: error && error.stack ? error.stack : null,
		});
	}
}

async function __rustyInvokeAutocompleteFactory(callbackId, baseJson) {
	const entry = __callbacks.get(callbackId);
	if (!entry) return JSON.stringify({ __error: `Unknown extension callback ${callbackId}` });
	try {
		const base = baseJson ? JSON.parse(baseJson) : {};
		const current = {
			triggerCharacters: () => base.triggerCharacters ?? [],
			getSuggestions: () => null,
			applyCompletion: (lines, cursorLine, cursorCol) => ({ lines, cursorLine, cursorCol }),
			shouldTriggerFileCompletion: () => true,
		};
		const provider = await entry.fn(current);
		if (!provider || typeof provider !== "object") throw new Error("Autocomplete factory must return a provider object");
		const providerId = __nextAutocompleteProviderId++;
		__autocompleteProviders.set(providerId, provider);
		let triggerCharacters = [];
		if (typeof provider.triggerCharacters === "function") triggerCharacters = provider.triggerCharacters() ?? [];
		else if (Array.isArray(provider.triggerCharacters)) triggerCharacters = provider.triggerCharacters;
		return JSON.stringify({ value: { providerId, triggerCharacters } });
	} catch (error) {
		return JSON.stringify({ __error: error && error.message ? error.message : String(error) });
	}
}

async function __rustyInvokeAutocompleteProvider(providerId, payloadJson) {
	const provider = __autocompleteProviders.get(Number(providerId));
	if (!provider) return JSON.stringify({ __error: `Unknown autocomplete provider ${providerId}` });
	try {
		const payload = payloadJson ? JSON.parse(payloadJson) : {};
		const method = payload.method;
		if (method === "getSuggestions") {
			const result = typeof provider.getSuggestions === "function"
				? await provider.getSuggestions(payload.lines ?? [], payload.cursorLine ?? 0, payload.cursorCol ?? 0, { force: !!payload.force, signal: __makeSignal() })
				: null;
			return JSON.stringify({ value: result ?? null });
		}
		if (method === "applyCompletion") {
			const result = typeof provider.applyCompletion === "function"
				? await provider.applyCompletion(payload.lines ?? [], payload.cursorLine ?? 0, payload.cursorCol ?? 0, payload.item ?? {}, payload.prefix ?? "")
				: null;
			return JSON.stringify({ value: result ?? null });
		}
		if (method === "shouldTriggerFileCompletion") {
			const result = typeof provider.shouldTriggerFileCompletion === "function"
				? await provider.shouldTriggerFileCompletion(payload.lines ?? [], payload.cursorLine ?? 0, payload.cursorCol ?? 0)
				: true;
			return JSON.stringify({ value: result ?? true });
		}
		return JSON.stringify({ value: null });
	} catch (error) {
		return JSON.stringify({ __error: error && error.message ? error.message : String(error) });
	}
}

async function __rustyInvokeToolRendererResolver(callbackId, payloadJson) {
	const entry = __callbacks.get(callbackId);
	if (!entry) return JSON.stringify({ __error: `Unknown extension callback ${callbackId}` });
	try {
		const payload = JSON.parse(payloadJson);
		const base = payload.base ?? null;
		const next = () => base;
		const result = (await entry.fn(payload.toolName, next)) ?? base;
		if (!result) return JSON.stringify({ value: null });
		let renderCallId = null;
		let renderResultId = null;
		if (typeof result.renderCall === "function") {
			renderCallId = __makeCallback(entry.extIndex, "tool.renderCall", result.renderCall);
		}
		if (typeof result.renderResult === "function") {
			renderResultId = __makeCallback(entry.extIndex, "tool.renderResult", result.renderResult);
		}
		return JSON.stringify({
			value: {
				renderShell: result.renderShell ?? base?.renderShell ?? null,
				renderCallId,
				renderResultId,
			},
		});
	} catch (error) {
		return JSON.stringify({ __error: error && error.message ? error.message : String(error) });
	}
}

async function __rustyInvokeComponentFactory(callbackId, argsJson) {
	const entry = __callbacks.get(callbackId);
	if (!entry) return JSON.stringify({ __error: `Unknown extension callback ${callbackId}` });
	try {
		const args = JSON.parse(argsJson);
		let value;
		if (entry.kind === "widgetFactory") {
			const tui = __makeTuiStub(entry.extIndex);
			const theme = __makeTheme(entry.extIndex);
			value = await entry.fn(tui, theme);
			if (Array.isArray(value)) return JSON.stringify({ value: { lines: value } });
			return JSON.stringify({ value: { componentId: __makeComponent(entry.extIndex, value) } });
		}
		if (entry.kind === "editorFactory" || entry.kind === "headerFactory" || entry.kind === "footerFactory") {
			const tui = __makeTuiStub(entry.extIndex);
			const theme = __makeTheme(entry.extIndex);
			const kb = __makeKeybindingsStub(entry.extIndex);
			const rawExtra = Array.isArray(args) ? args[0] : undefined;
			const footerData = {
				getGitBranch: () => rawExtra?.gitBranch ?? null,
				getExtensionStatuses: () => rawExtra?.extensionStatuses ?? {},
				getAvailableProviderCount: () => rawExtra?.availableProviderCount ?? 0,
				onBranchChange: () => () => {},
			};
			value = entry.kind === "footerFactory" ? await entry.fn(tui, theme, footerData) : entry.kind === "editorFactory" ? await entry.fn(tui, theme, kb) : await entry.fn(tui, theme);
			return JSON.stringify({ value: { componentId: __makeComponent(entry.extIndex, value) } });
		}
		value = await entry.fn(...(Array.isArray(args) ? args : [args]));
		return JSON.stringify({ value: { componentId: __makeComponent(entry.extIndex, value) } });
	} catch (error) {
		return JSON.stringify({ __error: error && error.message ? error.message : String(error) });
	}
}

function __rustyConsole(level, message) {
	__rustyHostLog(level, message);
}

if (typeof globalThis.process === "undefined") {
	globalThis.process = {
		env: {},
		platform: "linux",
		arch: "x64",
		pid: 1,
		argv: [],
		versions: {},
		cwd: () => "/",
		nextTick: (fn, ...args) => Promise.resolve().then(() => fn(...args)),
		exit(code = 0) { throw new Error(`process.exit(${code}) called by extension`); },
		on() { return this; },
		once() { return this; },
		stdout: { write() {} },
		stderr: { write() {} },
	};
}
if (typeof globalThis.atob === "undefined") {
	const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
	globalThis.atob = (input) => {
		const clean = String(input ?? "").replace(/[^A-Za-z0-9+/=]/g, "");
		let output = "";
		for (let i = 0; i < clean.length; i += 4) {
			const a = chars.indexOf(clean[i]);
			const b = chars.indexOf(clean[i + 1]);
			const c = clean[i + 2] === "=" ? 0 : chars.indexOf(clean[i + 2]);
			const d = clean[i + 3] === "=" ? 0 : chars.indexOf(clean[i + 3]);
			output += String.fromCharCode((a << 2) | (b >> 4));
			if (clean[i + 2] !== "=" && clean[i + 2] !== undefined) output += String.fromCharCode(((b & 15) << 4) | (c >> 2));
			if (clean[i + 3] !== "=" && clean[i + 3] !== undefined) output += String.fromCharCode(((c & 3) << 6) | d);
		}
		return output;
	};
	globalThis.btoa = (input) => {
		let output = "";
		const text = String(input ?? "");
		for (let i = 0; i < text.length; i += 3) {
			const a = text.charCodeAt(i);
			const b = i + 1 < text.length ? text.charCodeAt(i + 1) : 0;
			const c = i + 2 < text.length ? text.charCodeAt(i + 2) : 0;
			output += chars[a >> 2] + chars[((a & 3) << 4) | (b >> 4)];
			output += i + 1 < text.length ? chars[((b & 15) << 2) | (c >> 6)] : "=";
			output += i + 2 < text.length ? chars[c & 63] : "=";
		}
		return output;
	};
}
if (typeof globalThis.URLSearchParams === "undefined") {
	globalThis.URLSearchParams = class URLSearchParams {
		constructor(init = "") { this.entries = []; if (typeof init === "object" && init) { for (const [key, value] of Object.entries(init)) this.entries.push([key, String(value)]); } else if (typeof init === "string" && init) { for (const pair of init.replace(/^\?/, "").split("&")) { const [key, value = ""] = pair.split("="); this.entries.push([decodeURIComponent(key), decodeURIComponent(value)]); } } }
		append(key, value) { this.entries.push([String(key), String(value)]); }
		set(key, value) { this.delete(key); this.append(key, value); }
		delete(key) { this.entries = this.entries.filter(([entryKey]) => entryKey !== key); }
		get(key) { const entry = this.entries.find(([entryKey]) => entryKey === key); return entry ? entry[1] : null; }
		toString() { return this.entries.map(([key, value]) => `${encodeURIComponent(key)}=${encodeURIComponent(value)}`).join("&"); }
		[Symbol.iterator]() { return this.entries[Symbol.iterator](); }
	};
}
if (typeof globalThis.URL === "undefined") {
	globalThis.URL = class URL {
		constructor(input, base) { const raw = String(input ?? ""); const combined = base && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw) ? String(base).replace(/\/?$/, "/") + raw : raw; const match = /^([a-zA-Z][a-zA-Z0-9+.-]*:)(?:\/\/([^/]*))?(.*)$/.exec(combined); this.protocol = match ? match[1] : ""; this.host = match ? match[2] || "" : ""; const rest = match ? match[3] : combined; const [pathPart, queryPart = ""] = rest.split("?"); this.pathname = pathPart.startsWith("/") ? pathPart : "/" + pathPart; this.search = queryPart ? "?" + queryPart : ""; this.searchParams = new URLSearchParams(queryPart); this.href = this.protocol + (this.host ? "//" + this.host : "") + this.pathname + this.search; }
		toString() { return this.href; }
	};
}
if (typeof globalThis.TextEncoder === "undefined") {
	globalThis.TextEncoder = class TextEncoder { encode(text = "") { const value = String(text); const bytes = new Uint8Array(value.length); for (let i = 0; i < value.length; i++) bytes[i] = value.charCodeAt(i) & 255; return bytes; } };
	globalThis.TextDecoder = class TextDecoder { decode(bytes = new Uint8Array()) { return Array.from(bytes).map((byte) => String.fromCharCode(byte)).join(""); } };
}
if (typeof globalThis.AbortController === "undefined") {
	globalThis.AbortController = class AbortController { constructor() { this.signal = { aborted: false, reason: undefined, listeners: [], addEventListener(type, fn) { if (type === "abort") this.listeners.push(fn); }, removeEventListener(type, fn) { if (type === "abort") this.listeners = this.listeners.filter((entry) => entry !== fn); }, throwIfAborted() { if (this.aborted) throw this.reason ?? new Error("Aborted"); } }; } abort(reason) { if (this.signal.aborted) return; this.signal.aborted = true; this.signal.reason = reason ?? new Error("Aborted"); for (const listener of this.signal.listeners) listener({ type: "abort", target: this.signal }); } };
}

globalThis.console = {
	log: (...args) => __rustyConsole("log", args.map(String).join(" ")),
	info: (...args) => __rustyConsole("info", args.map(String).join(" ")),
	warn: (...args) => __rustyConsole("warn", args.map(String).join(" ")),
	error: (...args) => __rustyConsole("error", args.map(String).join(" ")),
	debug: (...args) => __rustyConsole("debug", args.map(String).join(" ")),
};

globalThis.queueMicrotask = (fn) => Promise.resolve().then(fn);
globalThis.setTimeout = (fn, _ms, ...args) => {
	const id = __nextTimerId++;
	__hostCall(0, "timer.set", { id, delay: _ms ?? 0, callbackId: __makeCallback(0, "timer", () => fn(...args)) });
	return id;
};
globalThis.clearTimeout = (id) => __hostCall(0, "timer.clear", { id });
globalThis.setInterval = (fn, _ms, ...args) => {
	const id = __nextTimerId++;
	__hostCall(0, "timer.setInterval", { id, delay: _ms ?? 0, callbackId: __makeCallback(0, "timer", () => fn(...args)) });
	return id;
};
globalThis.clearInterval = (id) => __hostCall(0, "timer.clear", { id });
globalThis.structuredClone = (value) => JSON.parse(JSON.stringify(value));

globalThis.__rustyDispatchEvent = __rustyDispatchEvent;
globalThis.__rustyRunFactory = __rustyRunFactory;
globalThis.__rustyInvokeCallback = __rustyInvokeCallback;
globalThis.__rustyInvokeRawCallback = __rustyInvokeRawCallback;
globalThis.__rustyInvokeComponentFactory = __rustyInvokeComponentFactory;
globalThis.__rustyInvokeToolRendererResolver = __rustyInvokeToolRendererResolver;
globalThis.__rustyRenderComponent = __rustyRenderComponent;
globalThis.__rustyDisposeComponent = __rustyDisposeComponent;
globalThis.__rustyHandleComponentInput = __rustyHandleComponentInput;
globalThis.__rustyNormalizeSchema = __normalizeSchema;
globalThis.__rustyTrackPromise = __rustyTrackPromise;
globalThis.__rustyPollPromise = __rustyPollPromise;
globalThis.__rustyInvokeAutocompleteFactory = __rustyInvokeAutocompleteFactory;
globalThis.__rustyInvokeAutocompleteProvider = __rustyInvokeAutocompleteProvider;
globalThis.__rustyNextPendingId = () => __nextPendingId++;
