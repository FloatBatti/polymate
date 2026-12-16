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
//   POLYMATE_GENUI_CWD      the tab's folder (refs are checked against it)
//   POLYMATE_GENUI_PORT     the app's local port for panel events, and
//   POLYMATE_GENUI_TOKEN    the token that proves this server is the tab's
//   POLYMATE_GENTLE_DESIGN  Gentle Shell's design extension, when installed
//                         (extensions/gentle-design.ts in its npm package):
//                         served too, as `design` and `design_comments`
//   GENTLE_DESIGN_OPEN_BROWSER  0: the app shows the canvas, not the browser
//   POLYMATE_HANDOFF      1: the user lets this tab's agent hand tasks off;
//                         the extension then registers `polymate_handoff`,
//                         served as `handoff`, whose call asks the app over
//                         the channel below and waits for its answer (and,
//                         giving up, tells the app it cancelled that id)
//   POLYMATE_HANDOFF_WHEN the user's rule for when, in its description
//
// Results carry the surface in `_meta.polymate.details`: Claude Code hands
// `_meta` to the app (stream-json `tool_use_result`) without showing it to
// the model, so a panel's spec never costs tokens twice.

import { existsSync } from "node:fs";
// Looked up, not imported by name: `stripTypeScriptTypes` exists from Node
// 22.13 and 23.2 only, and a missing named import would stop the server.
import * as nodeModule from "node:module";
import { createInterface } from "node:readline";
import { connect } from "node:net";
import { homedir } from "node:os";
import { join } from "node:path";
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
			Number(options = {}) { return { type: "number", ...options }; },
			Literal(value, options = {}) { return { const: value, ...options }; },
			Union(schemas, options = {}) { return { anyOf: schemas, ...options }; },
			Array(items, options = {}) { return { type: "array", items, ...options }; },
		};
		export default { Type };
	`,
	"@earendil-works/pi-ai": `
		export function StringEnum(values, options = {}) { return { type: "string", enum: [...values], ...options }; }
	`,
	"@earendil-works/pi-coding-agent": "export {};",
};
const shimUrl = (source) => `data:text/javascript,${encodeURIComponent(source)}`;
// Gentle Shell's TypeScript sits under node_modules, where Node refuses to
// strip types itself: this hook strips them there, from the files as they are.
// A Node without stripTypeScriptTypes leaves them to Node, which refuses them:
// the design extension then does not load and gentle_ui still does.
const hooks = `
	import { readFile } from "node:fs/promises";
	import * as nodeModule from "node:module";
	import { fileURLToPath } from "node:url";
	const shims = ${JSON.stringify(Object.fromEntries(Object.entries(SHIMS).map(([name, source]) => [name, shimUrl(source)])))};
	export async function resolve(specifier, context, next) {
		if (Object.hasOwn(shims, specifier)) return { url: shims[specifier], shortCircuit: true };
		return next(specifier, context);
	}
	export async function load(url, context, next) {
		if (typeof nodeModule.stripTypeScriptTypes === "function" && url.startsWith("file:") && url.endsWith(".ts") && url.includes("/node_modules/")) {
			const source = await readFile(fileURLToPath(url), "utf8");
			return { format: "module", source: nodeModule.stripTypeScriptTypes(source), shortCircuit: true };
		}
		return next(url, context);
	}
`;
nodeModule.register(shimUrl(hooks));

// The extensions' tools, served under the app's own names: Claude Code calls
// them `mcp__polymate__<served>`. Every text the model reads (descriptions,
// results, errors, panel events, canvas comments) names them that way, and
// the design skill by the name Claude Code knows it by (`design`, run as
// `/design`), so the model never looks for a tool or command it does not
// have. The app keys panels and the canvas by `details`, untouched.
const TOOL = "gentle_ui";
const HANDOFF = "polymate_handoff";
const SERVED_AS = { gentle_ui: "ui", gentle_design: "design", gentle_design_comments: "design_comments", polymate_handoff: "handoff" };
const shown = (name) => `mcp__polymate__${SERVED_AS[name]}`;
const forModel = (text) =>
	typeof text === "string"
		? text
				.replace(/\b(gentle_ui|gentle_design_comments|gentle_design|polymate_handoff)\b/g, (name) => shown(name))
				.replace(/\/gentle:design\b/g, "/design")
				.replace(/(?<![\w-])gentle-design\b/g, "design")
				.replaceAll("the Gentle Shell desktop app", "the polymate desktop app")
		: text;
const contentForModel = (content) =>
	Array.isArray(content) ? content.map((block) => (block?.type === "text" ? { ...block, text: forModel(block.text) } : block)) : content;
const EVENT_COMMAND = "gentle-ui:event";
const extensionPath = process.argv[2];
if (!extensionPath) {
	process.stderr.write("gentle-ui-mcp: the path to gentle-ui.ts is missing\n");
	process.exit(2);
}
const designPath = process.env.POLYMATE_GENTLE_DESIGN || "";

// Pi's extension API, as much of it as gentle-ui.ts and gentle-design.ts use.
const handlers = new Map();
const commands = new Map();
const tools = new Map();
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
		if (!Object.hasOwn(SERVED_AS, definition.name)) return;
		tools.set(definition.name, definition);
		if (definition.defaultActive !== false && !active.includes(definition.name)) active.push(definition.name);
	},
	registerCommand(name, definition) {
		commands.set(name, definition);
	},
	getCommands: () => [],
	events: { on() {} },
	getActiveTools: () => [...active],
	setActiveTools(names) {
		const before = active.includes(TOOL);
		active = [...names];
		if (before !== active.includes(TOOL)) notify("notifications/tools/list_changed");
	},
	// What the user sends from a canvas (comments, an Implement click) is
	// theirs: the app writes it to Claude Code as their message.
	sendUserMessage(content) {
		channel.send({ type: "message", content: typeof content === "string" ? forModel(content) : contentForModel(content) });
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
// Whether the tab is between turns, as the app reports it
// (`{type: "state", idle}` down the channel): what the design extension's
// tools and canvas messages take for Pi's isIdle, read when asked, as Pi's
// is, so a context the extension keeps for later still tells the truth.
// Panel events carry their own.
let appIdle = true;
const context = (idle) => ({
	cwd: process.env.POLYMATE_GENUI_CWD || process.cwd(),
	isIdle: () => idle ?? appIdle,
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
// Gentle Shell's design extension, straight from its package; without it
// (or when it fails to load) the server serves gentle_ui alone. What the
// extension appends to Pi's system prompt goes in this server's
// instructions, which Claude Code gives the model; Pi appends it only while
// the skill is there, so here only while Claude Code has the `design` skill
// (its own folder's or the project's).
const designSkill = () => {
	const config = process.env.CLAUDE_CONFIG_DIR || join(homedir(), ".claude");
	const project = join(process.env.POLYMATE_GENUI_CWD || process.cwd(), ".claude");
	return [config, project].some((dir) => existsSync(join(dir, "skills", "design", "SKILL.md")));
};
let instructions;
if (designPath && typeof nodeModule.stripTypeScriptTypes !== "function") {
	process.stderr.write(`gentle-ui-mcp: Gentle Shell's design extension needs Node.js 22.13 or later (this is ${process.version}); serving gentle_ui alone\n`);
} else if (designPath) {
	try {
		const { default: gentleDesign } = await import(pathToFileURL(designPath).href);
		gentleDesign(pi, { env: { ...process.env, GENTLE_DESIGN_OPEN_BROWSER: "0" } });
		const lib = await import(new URL("../lib/gentle-design.ts", pathToFileURL(designPath)).href).catch(() => ({}));
		const hint = Array.isArray(lib.DESIGN_PROMPT_HINT) ? lib.DESIGN_PROMPT_HINT.join("\n") : lib.DESIGN_PROMPT_HINT;
		if (typeof hint === "string" && hint && designSkill()) instructions = forModel(hint);
	} catch (error) {
		process.stderr.write(`gentle-ui-mcp: Gentle Shell's design extension did not load: ${error?.message ?? error}\n`);
	}
}
for (const handler of handlers.get("session_start") ?? []) await handler({}, context());

// ── MCP over stdio ─────────────────────────────────────────────────────────

const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);
function notify(method, params) {
	send({ jsonrpc: "2.0", method, ...(params ? { params } : {}) });
}

function toolList() {
	return [...tools.values()]
		.filter((tool) => active.includes(tool.name))
		.map((tool) => {
			const rules = Array.isArray(tool.promptGuidelines) ? tool.promptGuidelines : [];
			const description = rules.length === 0 ? tool.description : `${tool.description}\n\nHow to use it:\n${rules.map((rule) => `- ${rule}`).join("\n")}`;
			return { name: SERVED_AS[tool.name], description: forModel(description), inputSchema: tool.parameters };
		});
}

// Calls in flight, by request id, so `notifications/cancelled` can stop a
// review that waits for the user's decisions.
const running = new Map();
let calls = 0;
// Hand-off calls waiting for the app's answer, by hand-off id: if the app's
// channel goes away they are told at once, not after their time limit.
const handoffsAsking = new Set();

async function callTool(id, params) {
	const name = Object.keys(SERVED_AS).find((key) => SERVED_AS[key] === params?.name);
	const tool = name && tools.get(name);
	if (!tool || !active.includes(name)) {
		return { content: [{ type: "text", text: `Unknown tool: ${params?.name}` }], isError: true };
	}
	const controller = new AbortController();
	running.set(id, controller);
	let asking = null;
	try {
		let args = params.arguments ?? {};
		if (typeof tool.prepareArguments === "function") args = tool.prepareArguments(args);
		if (name === TOOL && !["show", "update", "close"].includes(args?.action)) throw new Error("gentle_ui: action must be show, update or close");
		// Only a gentle_ui review shows while it waits, and a hand-off
		// asks the app to open its tab: without the app's channel it is
		// told at once that the app is not reachable. A hand-off that
		// gave up waiting tells the app, which closes the tab it may have
		// opened for it.
		const onUpdate = (partial) => {
			const details = partial?.details ?? null;
			if (name === TOOL) channel.send({ type: "update", details });
			const handoff = details?.handoff;
			if (name === HANDOFF && handoff?.status === "asking" && typeof handoff.id === "string") {
				asking = handoff.id;
				handoffsAsking.add(asking);
				if (channel.live()) channel.send({ type: "update", details });
				else unreachable(asking);
			}
			if (name === HANDOFF && handoff?.status === "cancelled" && typeof handoff.id === "string") {
				handoffsAsking.delete(handoff.id);
				if (channel.live()) channel.send({ type: "update", details });
			}
		};
		const result = await tool.execute(`mcp-${++calls}`, args, controller.signal, onUpdate, context());
		return { content: contentForModel(result.content), _meta: { polymate: { details: result.details ?? null } } };
	} catch (error) {
		return { content: [{ type: "text", text: forModel(error?.message ?? String(error)) }], isError: true };
	} finally {
		running.delete(id);
		if (asking !== null) handoffsAsking.delete(asking);
	}
}

async function answer(message) {
	const { id, method, params } = message;
	switch (method) {
		case "initialize":
			return {
				protocolVersion: params?.protocolVersion ?? "2025-06-18",
				capabilities: { tools: { listChanged: true } },
				serverInfo: { name: "polymate", version: "1.0.0" },
				...(instructions ? { instructions } : {}),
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
// The tab ends: the extensions stop what they run (the design canvas)
// before the server exits.
input.on("close", async () => {
	for (const handler of handlers.get("session_shutdown") ?? []) {
		try {
			await handler({}, context());
		} catch {
			/* exiting anyway */
		}
	}
	channel.close();
	process.exit(0);
});

// ── Panel events from the app ──────────────────────────────────────────────
// One line each way. The app sends `{seq, args, idle}` with the command's
// arguments (what Pi's `/gentle-ui:event <args>` gets); this server answers
// `{type: "event", seq, messages, widgets, notes}` or `{..., error}`. Partial
// results of a waiting review go up as `{type: "update", details}`. The app
// also sends `{type: "state", idle}` when the tab's turn starts or ends,
// which needs no answer.

// Events run one at a time, in order, as Pi runs commands; `reply` gets the
// answer.
let events = Promise.resolve();
function queueEvent(request, reply) {
	events = events.then(() => runEvent(request, reply));
}
async function runEvent(request, reply) {
	const command = commands.get(EVENT_COMMAND);
	collected = { messages: [], widgets: [], notes: [] };
	try {
		if (!command) throw new Error("gentle_ui is not loaded");
		await command.handler(String(request.args ?? ""), context(request.idle !== false));
		reply({ type: "event", seq: request.seq, ...collected });
	} catch (error) {
		reply({ type: "event", seq: request.seq, ...collected, error: error?.message ?? String(error) });
	} finally {
		collected = null;
	}
}
// The app can't be asked: the hand-off call `id` hears so, as the app's own
// answer would say it.
function unreachable(id) {
	queueEvent({ args: JSON.stringify({ op: "handoff", id, status: "unreachable" }) }, () => {});
}

const channel = (() => {
	const port = Number(process.env.POLYMATE_GENUI_PORT);
	const token = process.env.POLYMATE_GENUI_TOKEN;
	if (!port || !token) return { send() {}, close() {}, live: () => false };
	const socket = connect({ host: "127.0.0.1", port });
	let open = true;
	socket.setEncoding("utf8");
	socket.on("error", (error) => process.stderr.write(`gentle-ui-mcp: app channel: ${error.message}\n`));
	socket.on("close", () => {
		open = false;
		for (const id of handoffsAsking) unreachable(id);
	});
	socket.write(`${JSON.stringify({ token })}\n`);
	let buffer = "";
	socket.on("data", (chunk) => {
		buffer += chunk;
		let newline;
		while ((newline = buffer.indexOf("\n")) >= 0) {
			const line = buffer.slice(0, newline);
			buffer = buffer.slice(newline + 1);
			if (line.trim() === "") continue;
			let request;
			try {
				request = JSON.parse(line);
			} catch {
				continue;
			}
			if (request?.type === "state") {
				appIdle = request.idle !== false;
				continue;
			}
			queueEvent(request, write);
		}
	});
	function write(message) {
		if (!socket.destroyed) socket.write(`${JSON.stringify(message)}\n`);
	}
	return { send: write, close: () => socket.end(), live: () => open && !socket.destroyed };
})();
