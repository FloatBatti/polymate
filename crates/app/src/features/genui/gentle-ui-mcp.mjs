// gentle_ui for Claude Code: this MCP server (stdio, JSON-RPC 2.0 lines)
// runs the same `gentle-ui.ts` Pi extension the app loads into Pi agents, so
// both engines share one definition of every panel kind. The app writes this
// file next to `gentle-ui.ts` and passes it to each Claude Code tab with
// `--mcp-config`; nothing is installed in Claude Code's own folders.
//
// Run as: node --experimental-strip-types gentle-ui-mcp.mjs <gentle-ui.ts>
//
// Environment (set by the app on Claude Code, whose MCP servers inherit it;
// the MCP config file holds no per-tab data):
//   GENTLE_UI_MODE        proactive | asked | off (the extension reads it)
//   BATRIX_GENUI_CWD      the tab's folder (refs are checked against it)
//   BATRIX_GENUI_PORT     the app's local port for panel events, and
//   BATRIX_GENUI_TOKEN    the token that proves this server is the tab's
//
// Results carry the surface in `_meta.batrix.details`: Claude Code hands
// `_meta` to the app (stream-json `tool_use_result`) without showing it to
// the model, so a panel's spec never costs tokens twice.

import { register } from "node:module";
import { createInterface } from "node:readline";
import { connect } from "node:net";
import { pathToFileURL } from "node:url";

// The extension's runtime imports, answered here: Pi's packages are not
// installed next to it. `typebox` builds the parameters' JSON Schema and
// `StringEnum` an enum of strings; the Pi API import is types only.
const SHIMS = {
	typebox: `
		const OPTIONAL = Symbol("optional");
		export const Type = {
			Object(properties, options = {}) {
				const props = {};
				const required = [];
				for (const [key, schema] of Object.entries(properties)) {
					const { [OPTIONAL]: optional, ...rest } = schema;
					props[key] = rest;
					if (!optional) required.push(key);
				}
				return { type: "object", properties: props, ...(required.length ? { required } : {}), ...options };
			},
			Optional(schema) { return { ...schema, [OPTIONAL]: true }; },
			String(options = {}) { return { type: "string", ...options }; },
			Boolean(options = {}) { return { type: "boolean", ...options }; },
		};
		export default { Type };
	`,
	"@earendil-works/pi-ai": `
		export function StringEnum(values, options = {}) { return { type: "string", enum: [...values], ...options }; }
	`,
	"@earendil-works/pi-coding-agent": "export {};",
};
const shimUrl = (source) => `data:text/javascript,${encodeURIComponent(source)}`;
const hooks = `
	const shims = ${JSON.stringify(Object.fromEntries(Object.entries(SHIMS).map(([name, source]) => [name, shimUrl(source)])))};
	export async function resolve(specifier, context, next) {
		if (Object.hasOwn(shims, specifier)) return { url: shims[specifier], shortCircuit: true };
		return next(specifier, context);
	}
`;
register(shimUrl(hooks));

// The extension's tool, served under the app's own name: Claude Code calls
// it `mcp__batrix__ui`. Every text the model reads (the description, results,
// errors, panel events) names it that way, so the model never looks for a
// `gentle_ui` it does not have. The app keys panels by `details`, untouched.
const TOOL = "gentle_ui";
const SERVED = "ui";
const SHOWN = `mcp__batrix__${SERVED}`;
const forModel = (text) =>
	typeof text === "string"
		? text.replace(/\bgentle_ui\b/g, SHOWN).replaceAll("the Gentle Shell desktop app", "the batrix-ai desktop app")
		: text;
const contentForModel = (content) =>
	Array.isArray(content) ? content.map((block) => (block?.type === "text" ? { ...block, text: forModel(block.text) } : block)) : content;
const EVENT_COMMAND = "gentle-ui:event";
const extensionPath = process.argv[2];
if (!extensionPath) {
	process.stderr.write("gentle-ui-mcp: the path to gentle-ui.ts is missing\n");
	process.exit(2);
}

// Pi's extension API, as much of it as gentle-ui.ts uses.
const handlers = new Map();
const commands = new Map();
let tool;
let active = [];
// What a command run asks of the app: messages for the agent, widget
// updates (the outcome line) and notices.
let collected = null;
const pi = {
	on(event, handler) {
		if (!handlers.has(event)) handlers.set(event, []);
		handlers.get(event).push(handler);
	},
	registerTool(definition) {
		tool = definition;
		if (definition.defaultActive !== false) active = [definition.name];
	},
	registerCommand(name, definition) {
		commands.set(name, definition);
	},
	getActiveTools: () => [...active],
	setActiveTools(names) {
		const before = active.includes(TOOL);
		active = [...names];
		if (before !== active.includes(TOOL)) notify("notifications/tools/list_changed");
	},
	sendMessage(message, options = {}) {
		collected?.messages.push({
			content: forModel(typeof message.content === "string" ? message.content : JSON.stringify(message.content)),
			details: message.details ?? null,
			trigger: options.triggerTurn === true,
			steer: options.deliverAs === "steer",
		});
	},
};
const context = (idle = true) => ({
	cwd: process.env.BATRIX_GENUI_CWD || process.cwd(),
	isIdle: () => idle,
	sessionManager: { getBranch: () => [] },
	ui: {
		setWidget(key, lines) {
			collected?.widgets.push({ key, lines: lines ?? null });
		},
		notify(message, level) {
			collected?.notes.push({ message, level: level ?? "info" });
		},
	},
});

const { default: gentleUi } = await import(pathToFileURL(extensionPath).href);
gentleUi(pi);
for (const handler of handlers.get("session_start") ?? []) await handler({}, context());

// ── MCP over stdio ─────────────────────────────────────────────────────────

const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);
function notify(method, params) {
	send({ jsonrpc: "2.0", method, ...(params ? { params } : {}) });
}

function toolList() {
	if (!tool || !active.includes(TOOL)) return [];
	const rules = Array.isArray(tool.promptGuidelines) ? tool.promptGuidelines : [];
	const description = rules.length === 0 ? tool.description : `${tool.description}\n\nHow to use it:\n${rules.map((rule) => `- ${rule}`).join("\n")}`;
	return [{ name: SERVED, description: forModel(description), inputSchema: tool.parameters }];
}

// Calls in flight, by request id, so `notifications/cancelled` can stop a
// review that waits for the user's decisions.
const running = new Map();
let calls = 0;

async function callTool(id, params) {
	if (params?.name !== SERVED || !tool || !active.includes(TOOL)) {
		return { content: [{ type: "text", text: `Unknown tool: ${params?.name}` }], isError: true };
	}
	const controller = new AbortController();
	running.set(id, controller);
	try {
		let args = params.arguments ?? {};
		if (typeof tool.prepareArguments === "function") args = tool.prepareArguments(args);
		if (!["show", "update", "close"].includes(args?.action)) throw new Error("gentle_ui: action must be show, update or close");
		const onUpdate = (partial) => channel.send({ type: "update", details: partial?.details ?? null });
		const result = await tool.execute(`mcp-${++calls}`, args, controller.signal, onUpdate, context());
		return { content: contentForModel(result.content), _meta: { batrix: { details: result.details ?? null } } };
	} catch (error) {
		return { content: [{ type: "text", text: forModel(error?.message ?? String(error)) }], isError: true };
	} finally {
		running.delete(id);
	}
}

async function answer(message) {
	const { id, method, params } = message;
	switch (method) {
		case "initialize":
			return {
				protocolVersion: params?.protocolVersion ?? "2025-06-18",
				capabilities: { tools: { listChanged: true } },
				serverInfo: { name: "batrix", version: "1.0.0" },
			};
		case "ping":
			return {};
		case "tools/list":
			return { tools: toolList() };
		case "tools/call":
			return callTool(id, params);
		default:
			throw Object.assign(new Error(`Method not found: ${method}`), { code: -32601 });
	}
}

const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
input.on("line", (line) => {
	if (line.trim() === "") return;
	let message;
	try {
		message = JSON.parse(line);
	} catch {
		send({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "Parse error" } });
		return;
	}
	if (message.method === "notifications/cancelled") {
		running.get(message.params?.requestId)?.abort();
		return;
	}
	// Other notifications (no id) need no answer.
	if (message.id === undefined || message.id === null) return;
	answer(message).then(
		(result) => send({ jsonrpc: "2.0", id: message.id, result }),
		(error) => send({ jsonrpc: "2.0", id: message.id, error: { code: error?.code ?? -32603, message: error?.message ?? String(error) } }),
	);
});
input.on("close", () => {
	channel.close();
	process.exit(0);
});

// ── Panel events from the app ──────────────────────────────────────────────
// One line each way. The app sends `{seq, args, idle}` with the command's
// arguments (what Pi's `/gentle-ui:event <args>` gets); this server answers
// `{type: "event", seq, messages, widgets, notes}` or `{..., error}`. Partial
// results of a waiting review go up as `{type: "update", details}`.

const channel = (() => {
	const port = Number(process.env.BATRIX_GENUI_PORT);
	const token = process.env.BATRIX_GENUI_TOKEN;
	if (!port || !token) return { send() {}, close() {} };
	const socket = connect({ host: "127.0.0.1", port });
	socket.setEncoding("utf8");
	socket.on("error", (error) => process.stderr.write(`gentle-ui-mcp: app channel: ${error.message}\n`));
	socket.write(`${JSON.stringify({ token })}\n`);
	let buffer = "";
	let queue = Promise.resolve();
	socket.on("data", (chunk) => {
		buffer += chunk;
		let newline;
		while ((newline = buffer.indexOf("\n")) >= 0) {
			const line = buffer.slice(0, newline);
			buffer = buffer.slice(newline + 1);
			if (line.trim() === "") continue;
			// One event at a time, in order, as Pi runs commands.
			queue = queue.then(() => runEvent(line));
		}
	});
	const write = (message) => {
		if (!socket.destroyed) socket.write(`${JSON.stringify(message)}\n`);
	};
	async function runEvent(line) {
		let request;
		try {
			request = JSON.parse(line);
		} catch {
			return;
		}
		const command = commands.get(EVENT_COMMAND);
		collected = { messages: [], widgets: [], notes: [] };
		try {
			if (!command) throw new Error("gentle_ui is not loaded");
			await command.handler(String(request.args ?? ""), context(request.idle !== false));
			write({ type: "event", seq: request.seq, ...collected });
		} catch (error) {
			write({ type: "event", seq: request.seq, ...collected, error: error?.message ?? String(error) });
		} finally {
			collected = null;
		}
	}
	return { send: write, close: () => socket.end() };
})();
