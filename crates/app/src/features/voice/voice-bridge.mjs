// Gentle Shell's voice dictation for the app's composer, for every engine.
// This bridge runs the installed `gentle-pi` package's own voice modules
// (lib/voice-*.ts): the same pinned runtime and model, the same voice folder
// in the Gentle AI config home, the same worker. The app only asks and shows.
//
// Run as: node --experimental-strip-types voice-bridge.mjs <gentle-pi package>
// with the environment the app gives Gentle Shell, so the voice folder is the
// one Gentle Shell uses.
//
// Protocol: one JSON object per line. Requests on stdin:
//   {"op":"status"}   platform, components, sizes, folder, licenses
//   {"op":"install"}  runtime first, then the model; progress events
//   {"op":"start"}    open the microphone and record
//   {"op":"stop"}     stop recording and transcribe
//   {"op":"cancel"}   abort a download or drop a recording
// Events on stdout, each with "event":
//   status, progress, installed, state, transcript, error
// An error carries a fixed "code" and "message" from Gentle Shell's modules;
// no path, environment value or native error text reaches the app.

import * as nodeModule from "node:module";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { join } from "node:path";

const root = process.argv[2];
if (!root) {
	process.stderr.write("voice-bridge: the path to the gentle-pi package is missing\n");
	process.exit(2);
}

// Gentle Shell's TypeScript sits under node_modules, where Node refuses to
// strip types itself: this hook strips them there, from the files as they are.
const hooks = `
	import { readFile } from "node:fs/promises";
	import * as nodeModule from "node:module";
	import { fileURLToPath } from "node:url";
	export async function load(url, context, next) {
		if (typeof nodeModule.stripTypeScriptTypes === "function" && url.startsWith("file:") && url.endsWith(".ts")) {
			const source = await readFile(fileURLToPath(url), "utf8");
			return { format: "module", source: nodeModule.stripTypeScriptTypes(source), shortCircuit: true };
		}
		return next(url, context);
	}
`;
nodeModule.register(`data:text/javascript,${encodeURIComponent(hooks)}`);

const send = (event) => process.stdout.write(`${JSON.stringify(event)}\n`);
const lib = (name) => import(pathToFileURL(join(root, "lib", name)).href);

let modules;
try {
	modules = {
		artifacts: await lib("voice-artifacts.ts"),
		install: await lib("voice-install.ts"),
		platform: await lib("voice-platform.ts"),
		session: await lib("voice-session.ts"),
		settings: await lib("voice-settings.ts"),
	};
} catch {
	send({ event: "error", code: "package", message: "Gentle Shell's voice modules could not be loaded from its package." });
	process.exit(1);
}
const { artifacts, install, platform, session, settings } = modules;

const diagnosis = platform.diagnoseVoicePlatform(platform.readVoicePlatformProbe());
const target = diagnosis.target;
const runtimeManifest = target ? artifacts.voiceRuntimeManifest(target) : undefined;
const modelManifest = artifacts.PARAKEET_MODEL_MANIFEST;

const sum = (sizes) => sizes.reduce((total, size) => total + size, 0);
const component = (status, items) => ({
	state: status?.state ?? "missing",
	bytes: sum(items.map((item) => item.size)),
	items: items.map((item) => ({ name: item.name, size: item.size })),
});

async function status() {
	const read = await install.readVoiceStatus({ target });
	const runtime = component(read.runtime, runtimeManifest?.packages ?? []);
	const model = component(read.model, modelManifest.files);
	send({
		event: "status",
		support: diagnosis.support,
		reason: diagnosis.transcription.reason ?? null,
		limitations: diagnosis.limitations,
		voiceHome: read.voiceHome,
		runtime,
		model,
		installed: diagnosis.support !== "unsupported" && runtime.state === "installed" && model.state === "installed",
		notices: artifacts.VOICE_NOTICES.map(({ component: name, license, source }) => ({ component: name, license, source })),
	});
}

let busy;
let download;
let dictation;

function fail(error, fallback) {
	const code = typeof error?.code === "string" ? error.code : fallback;
	// VoiceSessionError messages are fixed text; an install error's message can
	// name a URL or path, so it is replaced by its code's fixed text.
	const message = error instanceof session.VoiceSessionError ? error.message : INSTALL_MESSAGES[code] ?? INSTALL_MESSAGES.io;
	send({ event: "error", code, message });
}

const INSTALL_MESSAGES = {
	aborted: "The voice download was cancelled.",
	timeout: "The voice download took too long and was stopped.",
	http: "A voice download request failed. Check the connection and try again.",
	redirect: "A voice download was redirected somewhere it is not allowed to go.",
	size: "A downloaded voice file had the wrong size.",
	integrity: "A downloaded voice file failed verification.",
	archive: "A downloaded voice package could not be unpacked.",
	unsupported: "Voice dictation has no pinned runtime for this platform.",
	io: "The voice files could not be written.",
};

async function runInstall() {
	if (!target) return send({ event: "error", code: "unsupported", message: INSTALL_MESSAGES.unsupported });
	download = new AbortController();
	const onProgress = (progress) =>
		send({
			event: "progress",
			component: progress.component,
			phase: progress.phase,
			received: progress.overallReceivedBytes,
			total: progress.overallTotalBytes,
		});
	try {
		await install.installVoiceRuntime({ target, signal: download.signal, onProgress });
		await install.installVoiceModel({ signal: download.signal, onProgress });
		send({ event: "installed" });
	} catch (error) {
		fail(error, "io");
	} finally {
		download = undefined;
	}
}

async function runStart() {
	if (!target) return send({ event: "error", code: "unsupported", message: INSTALL_MESSAGES.unsupported });
	const minutes = settings.readVoiceMaxRecordingMinutes();
	dictation = session.createVoiceSession({
		target,
		...(minutes ? { maxRecordingMs: minutes * 60_000 } : {}),
		onStateChange: (state) => send({ event: "state", state }),
	});
	try {
		await dictation.start();
	} catch (error) {
		dictation = undefined;
		fail(error, "internal");
	}
}

async function runStop() {
	const current = dictation;
	if (!current) return;
	try {
		const transcript = await current.stop();
		send({ event: "transcript", text: transcript.text, truncated: transcript.truncated });
	} catch (error) {
		fail(error, "internal");
	} finally {
		if (dictation === current) dictation = undefined;
		await current.dispose().catch(() => {});
	}
}

async function runCancel() {
	download?.abort();
	const current = dictation;
	dictation = undefined;
	if (current) {
		await current.cancel().catch(() => {});
		await current.dispose().catch(() => {});
		send({ event: "state", state: "idle" });
	}
}

// One request at a time, as Gentle Shell does; cancel and stop always pass.
const lines = createInterface({ input: process.stdin });
for await (const line of lines) {
	let request;
	try {
		request = JSON.parse(line);
	} catch {
		continue;
	}
	const op = request?.op;
	if (op === "cancel") {
		await runCancel();
	} else if (op === "stop") {
		// Transcribing runs in the background so a cancel can still arrive.
		void runStop();
	} else if (op === "status") {
		await status().catch((error) => fail(error, "io"));
	} else if (op !== "install" && op !== "start") {
		continue;
	} else if (busy || download || dictation) {
		send({ event: "error", code: "busy", message: "Voice dictation is already busy." });
	} else if (op === "install") {
		busy = runInstall().finally(() => (busy = undefined));
	} else if (op === "start") {
		busy = runStart().finally(() => (busy = undefined));
	}
}
await runCancel();
