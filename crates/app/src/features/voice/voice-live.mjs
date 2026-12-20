// Continuous listening for live Poly: hears the default microphone, cuts the
// speech at its pauses and transcribes every utterance on this computer, with
// the pinned runtime and model Gentle Shell's dictation already installed.
// voice-bridge.mjs is the composer's start/stop dictation; its worker loads the
// model again for every recording, so it can't serve this.
//
// Run as: node --experimental-strip-types voice-live.mjs <gentle-pi package>
// with the environment the app gives Gentle Shell, so the voice folder is the
// one Gentle Shell uses.
//
// Protocol: one JSON object per line. Requests on stdin:
//   {"op":"start"}         check and load the model, then open the microphone
//                          (ignored while it is already starting or listening)
//   {"op":"taken","id":n}  the app already ran utterance n: what was heard of
//                          it is dropped, and what is said next is a new one
//   {"op":"mute","on":b}   true while the app speaks through the speakers:
//                          every frame is dropped (levels are 0, nothing is
//                          detected, transcribed or learned of the room) and
//                          the utterance in progress is dropped with no more
//                          events for its id; false hears again from clean.
//                          It holds across "start"
//   {"op":"stop"}          close the microphone and exit, as closing stdin does
// Events on stdout, each with "event":
//   state   "state": loading, then listening once the microphone is open
//   level   "level" 0-100, how loud the microphone is, about 20 a second
//   speech  "on": someone started or stopped talking
//   hearing "id", "text": the whole utterance transcribed so far, about every
//           500 ms of speech while it is said, for showing only: it may change
//           and is never final. One is skipped for each 500 ms the last one
//           took, so they never pile up. Never sent after its utterance's
//           final "heard", nor with an empty text
//   heard   "id", "text", "final": false after 300 ms of quiet (the utterance
//           may still go on, under the same id), true after 1000 ms
//   error   a fixed "code" and "message" from Gentle Shell's modules; no path,
//           environment value or native error text reaches the app. It leaves
//           the microphone closed; "start" tries again.
//
// The microphone never opens before "start", nor before the model is ready.
// Nothing is written to disk, and audio is dropped once it is transcribed.
//
// For tests: voice-live.mjs <gentle-pi package> --wav <file> plays a 16-bit PCM
// WAV, at the speed it was recorded, where the microphone would be, then 2 s of
// silence, and exits. It never loads the capture module.

import { createHash } from "node:crypto";
import { createReadStream, readFileSync, realpathSync } from "node:fs";
import { lstat, readdir } from "node:fs/promises";
import * as nodeModule from "node:module";
import { release } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const MODEL_RATE = 16_000;
const FRAME_MS = 20;
const frames = (ms) => ms / FRAME_MS;

// --- Sound ------------------------------------------------------------------

// What turns each sample format into [-1, 1]: its centre and its scale.
const SAMPLE_SCALES = { f32: [0, 1], f64: [0, 1], i8: [0, 128], i16: [0, 32768], i24: [0, 8388608], i32: [0, 2147483648], u8: [128, 128], u16: [32768, 32768], u32: [2147483648, 2147483648] };

/** Interleaved device samples as one channel in [-1, 1]. */
export function toMono(data, channels, sampleFormat) {
	const [offset, scale] = SAMPLE_SCALES[sampleFormat];
	const mono = new Float32Array(Math.floor(data.length / channels));
	for (let i = 0; i < mono.length; i++) {
		let sum = 0;
		for (let channel = 0; channel < channels; channel++) sum += (Number(data[i * channels + channel]) - offset) / scale;
		const value = sum / channels;
		mono[i] = Number.isFinite(value) ? Math.max(-1, Math.min(1, value)) : 0;
	}
	return mono;
}

/**
 * Converts to the model's 16 kHz. Downsampling averages each output sample's
 * input window, which keeps most aliasing out; upsampling interpolates.
 */
export function resample(input, fromRate) {
	if (fromRate === MODEL_RATE) return input;
	const step = fromRate / MODEL_RATE;
	const output = new Float32Array(Math.floor((input.length * MODEL_RATE) / fromRate));
	for (let i = 0; i < output.length; i++) {
		const start = i * step;
		const from = Math.floor(start);
		if (step > 1) {
			const to = Math.min(input.length, Math.max(from + 1, Math.floor(start + step)));
			let sum = 0;
			for (let j = from; j < to; j++) sum += input[j];
			output[i] = sum / (to - from);
		} else {
			const next = input[Math.min(from + 1, input.length - 1)];
			output[i] = input[from] + (next - input[from]) * (start - from);
		}
	}
	return output;
}

/** How loud a frame is (RMS), without the constant offset some devices add. */
export function loudness(frame) {
	let sum = 0;
	let squares = 0;
	for (const value of frame) {
		sum += value;
		squares += value * value;
	}
	const mean = sum / frame.length;
	return Math.sqrt(Math.max(0, squares / frame.length - mean * mean));
}

/** Cuts buffers of any length into frames of `size` samples. */
export class Framer {
	constructor(size, onFrame) {
		this.size = size;
		this.onFrame = onFrame;
		this.frame = new Float32Array(size);
		this.filled = 0;
	}

	push(samples) {
		for (let at = 0; at < samples.length; ) {
			const part = samples.subarray(at, at + this.size - this.filled);
			this.frame.set(part, this.filled);
			this.filled += part.length;
			at += part.length;
			if (this.filled < this.size) return;
			const frame = this.frame;
			this.frame = new Float32Array(this.size);
			this.filled = 0;
			this.onFrame(frame);
		}
	}
}

/** Frame loudness as the 0-100 the app draws, every 50 ms of audio. */
export class Meter {
	constructor(onLevel) {
		this.onLevel = onLevel;
		this.elapsed = 0;
		this.squares = 0;
		this.count = 0;
	}

	push(level) {
		this.squares += level * level;
		this.count++;
		this.elapsed += FRAME_MS;
		if (this.elapsed < 50) return;
		// -55 dBFS (a quiet room) to -5 dBFS (loud speech), as in dictation.
		const db = 20 * Math.log10(Math.max(Math.sqrt(this.squares / this.count), 1e-6));
		this.elapsed -= 50;
		this.squares = 0;
		this.count = 0;
		this.onLevel(Math.round(Math.max(0, Math.min(1, (db + 55) / 50)) * 100));
	}
}

// --- Speech -----------------------------------------------------------------

/**
 * Tells speech from the room. The floor is a slow estimate of the quiet level:
 * it falls fast to a quieter room, follows small changes, and during loud sound
 * barely rises, so a noise that stays (a fan) ends up as quiet but words don't.
 */
export class NoiseFloor {
	// About -56 dBFS: below it nothing is worth hearing.
	static MIN = 0.0015;
	// The most the first moments can set, in case someone is already talking.
	static MAX_FIRST = 0.01;
	static FIRST_FRAMES = frames(200);

	constructor() {
		this.level = NoiseFloor.MIN;
		this.lowest = Infinity;
		this.seen = 0;
	}

	/** Whether a frame is speech; staying in speech takes less than starting. */
	loud(level, speaking) {
		if (this.seen < NoiseFloor.FIRST_FRAMES) {
			this.seen++;
			if (level > 0) this.lowest = Math.min(this.lowest, level);
			if (this.seen === NoiseFloor.FIRST_FRAMES && this.lowest < Infinity) {
				this.level = Math.max(NoiseFloor.MIN, Math.min(NoiseFloor.MAX_FIRST, this.lowest));
			}
			return false;
		}
		const loud = level > this.level * (speaking ? 2 : 3);
		const rate = level < this.level ? 0.1 : loud ? 0.001 : 0.02;
		this.level = Math.max(NoiseFloor.MIN, this.level + (level - this.level) * rate);
		return loud;
	}
}

/**
 * Cuts 20 ms frames into utterances. `transcribe(frames, { partial })` gives
 * an utterance's text, `partial` when it is for a `hearing` event; `send(event)`
 * gets the `speech`, `hearing` and `heard` events; `now()` is a clock in ms,
 * to measure how long a partial transcript blocked.
 */
export class Segmenter {
	static ONSET = frames(80);
	static LEAD = frames(300);
	static PAUSE = frames(300);
	static END = frames(1000);
	static MAX = frames(30_000);
	// How often, in frames of speech, the words said so far are sent.
	static PARTIAL = frames(500);

	constructor({ transcribe, send, now = () => performance.now() }) {
		this.transcribe = transcribe;
		this.send = send;
		this.now = now;
		this.floor = new NoiseFloor();
		this.lastId = 0;
		this.muted = false;
		this.reset();
	}

	reset(before = []) {
		this.utterance = undefined;
		// What came just before the speech, and how many loud frames end it.
		this.before = before;
		this.run = 0;
	}

	/** Takes a frame; gives the loudness it was heard at, 0 while muted. */
	push(frame) {
		// Muted, the audio is the app's own voice: nothing of it is used, not
		// even to learn the room.
		if (this.muted) return 0;
		const level = loudness(frame);
		const loud = this.floor.loud(level, this.utterance !== undefined);
		if (this.utterance) this.continue(frame, loud);
		else this.wait(frame, loud);
		return level;
	}

	/**
	 * Drops what the microphone hears (the app is speaking), or hears again.
	 * An utterance in progress is dropped: nothing more is sent for its id.
	 */
	mute(on) {
		if (this.muted === on) return;
		this.muted = on;
		if (this.utterance) this.speaking(false);
		this.reset();
	}

	wait(frame, loud) {
		this.before.push(frame);
		this.run = loud ? this.run + 1 : 0;
		if (this.before.length > Segmenter.LEAD + Segmenter.ONSET) this.before.shift();
		if (this.run < Segmenter.ONSET) return;
		// `text` is the transcript while it covers everything said, and
		// `covered` how many frames the last one was made of. `partial` counts
		// the frames of speech until the next partial transcript, and `skip`
		// how many of those are left out because the last one was slow.
		const utterance = { id: ++this.lastId, frames: this.before, quiet: 0, speaking: true, text: undefined, covered: 0, partial: Segmenter.PARTIAL, skip: 0 };
		this.reset();
		this.utterance = utterance;
		this.send({ event: "speech", on: true });
	}

	continue(frame, loud) {
		const { utterance } = this;
		utterance.frames.push(frame);
		if (loud) {
			utterance.quiet = 0;
			utterance.text = undefined;
			this.speaking(true);
		} else {
			utterance.quiet++;
		}
		const ended = utterance.quiet >= Segmenter.END || utterance.frames.length >= Segmenter.MAX;
		if (utterance.quiet === Segmenter.PAUSE || ended) this.speaking(false);
		if (ended) this.hear(true);
		else if (utterance.quiet === Segmenter.PAUSE) this.hear(false);
		else if (utterance.speaking && --utterance.partial === 0) this.partial();
		// The quiet after the transcript leads into the next utterance.
		if (ended) this.reset(utterance.frames.slice(utterance.covered).slice(-Segmenter.LEAD));
	}

	/**
	 * Sends the whole utterance so far as `hearing`. Transcribing blocks the
	 * audio thread while the microphone's queue fills: one that took longer
	 * than the interval skips a partial for each interval it took, so the
	 * queue drains before the next one and they never pile up.
	 */
	partial() {
		const { utterance } = this;
		utterance.partial = Segmenter.PARTIAL;
		if (utterance.skip > 0) return void utterance.skip--;
		const began = this.now();
		const text = this.transcribe(utterance.frames, { partial: true }).trim();
		utterance.skip = Math.floor((this.now() - began) / (Segmenter.PARTIAL * FRAME_MS));
		if (text) this.send({ event: "hearing", id: utterance.id, text });
	}

	speaking(on) {
		if (this.utterance.speaking === on) return;
		this.utterance.speaking = on;
		this.send({ event: "speech", on });
	}

	hear(final) {
		const { utterance } = this;
		if (utterance.text === undefined) {
			utterance.covered = utterance.frames.length;
			utterance.text = this.transcribe(utterance.frames).trim();
		}
		if (utterance.text) this.send({ event: "heard", id: utterance.id, text: utterance.text, final });
	}

	/**
	 * The app ran utterance `id` before its end. Words said since its last
	 * transcript were not part of what ran, so they start the next utterance.
	 */
	taken(id) {
		const { utterance } = this;
		if (utterance?.id !== id) return;
		this.speaking(false);
		this.reset();
		if (utterance.covered) for (const frame of utterance.frames.slice(utterance.covered)) this.push(frame);
	}
}

// --- Files ------------------------------------------------------------------

/** A 16-bit PCM WAV as mono samples. */
export function parseWav(file) {
	if (file.toString("latin1", 0, 4) !== "RIFF" || file.toString("latin1", 8, 12) !== "WAVE") throw new Error("not a WAV file");
	let format;
	for (let at = 12; at + 8 <= file.length; ) {
		const name = file.toString("latin1", at, at + 4);
		const size = file.readUInt32LE(at + 4);
		const body = file.subarray(at + 8, at + 8 + size);
		if (name === "fmt ") {
			format = { codec: body.readUInt16LE(0), channels: body.readUInt16LE(2), sampleRate: body.readUInt32LE(4), bits: body.readUInt16LE(14) };
		} else if (name === "data") {
			if (format?.codec !== 1 || format.bits !== 16 || !format.channels) break;
			const samples = new Int16Array(body.length >> 1);
			for (let i = 0; i < samples.length; i++) samples[i] = body.readInt16LE(i * 2);
			return { sampleRate: format.sampleRate, samples: toMono(samples, format.channels, "i16") };
		}
		at += 8 + size + (size % 2);
	}
	throw new Error("not a 16-bit PCM WAV file");
}

class Failure extends Error {
	constructor(code) {
		super(code);
		this.code = code;
	}
}

const MAX_TREE_ENTRIES = 256;

// An installed component's regular files by relative path, refused as Gentle
// Shell's worker does: a link, a special file, another user's file or one
// everyone can write makes the whole component invalid (Windows reports
// neither owner nor mode).
async function readTree(root, code) {
	const uid = process.getuid?.();
	const files = new Map();
	let entries = 0;
	const walk = async (path, relative) => {
		const info = await lstat(path);
		if (++entries > MAX_TREE_ENTRIES) throw new Failure(code);
		if (uid !== undefined && (info.uid !== uid || (info.mode & 0o002) !== 0)) throw new Failure(code);
		if (info.isFile()) return void files.set(relative, info.size);
		if (!info.isDirectory()) throw new Failure(code);
		for (const name of await readdir(path)) await walk(join(path, name), relative ? `${relative}/${name}` : name);
	};
	await walk(root, "").catch(() => {
		throw new Failure(code);
	});
	return files;
}

/** Fails with `runtime-invalid` unless every required file is there. */
export async function checkRuntime(root, required) {
	const files = await readTree(root, "runtime-invalid");
	if (!required.every((file) => files.has(file))) throw new Failure("runtime-invalid");
}

/** Fails with `model-invalid` unless every file has its pinned size and digest. */
export async function checkModel(root, pins) {
	const files = await readTree(root, "model-invalid");
	if (!pins.every((pin) => files.get(pin.name) === pin.size)) throw new Failure("model-invalid");
	for (const pin of pins) {
		const hash = createHash("sha256");
		try {
			for await (const chunk of createReadStream(join(root, pin.name), { highWaterMark: 1 << 20 })) hash.update(chunk);
		} catch {
			throw new Failure("model-invalid");
		}
		if (hash.digest("hex") !== pin.sha256) throw new Failure("model-invalid");
	}
}

// --- The process ------------------------------------------------------------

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

const SHERPA_ENTRY = "node_modules/sherpa-onnx-node/non-streaming-asr.js";
const CPAL_ENTRY = "node_modules/node-cpal/index.js";
// WSL has no ALSA device, only a PulseAudio server: node-cpal has a facade for
// it, with its own native file.
const PULSE_ENTRY = "node_modules/node-cpal/backend-pulseaudio.js";
const pulseNative = (target) => `node_modules/node-cpal/bin/backend-pulseaudio/${target}/index.node`;

const send = (event) => process.stdout.write(`${JSON.stringify(event)}\n`);

async function main([root, flag, wavFile]) {
	if (!root || (flag !== undefined && (flag !== "--wav" || !wavFile))) {
		process.stderr.write("usage: voice-live.mjs <gentle-pi package> [--wav <file>]\n");
		process.exit(2);
	}
	const wav = wavFile && parseWav(readFileSync(wavFile));

	nodeModule.register(`data:text/javascript,${encodeURIComponent(hooks)}`);
	const lib = (name) => import(pathToFileURL(join(root, "lib", name)).href);
	let artifacts, install, platform, session;
	try {
		artifacts = await lib("voice-artifacts.ts");
		install = await lib("voice-install.ts");
		platform = await lib("voice-platform.ts");
		session = await lib("voice-session.ts");
	} catch {
		send({ event: "error", code: "package", message: "Gentle Shell's voice modules could not be loaded from its package." });
		process.exitCode = 1;
		return;
	}

	let running = false;
	let closing = false;
	// The app is speaking: what the microphone hears is dropped.
	let muted = false;
	// The open microphone, or the WAV being played.
	let source;
	let segmenter;
	// Kept once the files passed their checks, so they are read only once.
	let runtime;
	let recognizer;

	const closeSource = async () => {
		const current = source;
		source = undefined;
		segmenter = undefined;
		await Promise.resolve(current?.close()).catch(() => {});
	};

	const exit = async () => {
		if (closing) return;
		closing = true;
		// A device that does not close must not keep the process.
		await Promise.race([closeSource(), new Promise((resolve) => setTimeout(resolve, 500))]);
		process.stdout.write("", () => process.exit(0));
	};

	const fail = (error) => {
		if (closing) return;
		running = false;
		void closeSource();
		const code = error instanceof Failure ? error.code : "internal";
		send({ event: "error", code, message: new session.VoiceSessionError(code).message });
	};

	/** Checks the installed files; nothing native is loaded before this. */
	const check = async () => {
		const { target, support } = platform.diagnoseVoicePlatform(platform.readVoicePlatformProbe());
		if (!target || support === "unsupported") throw new Failure("unsupported");
		const status = await install.readVoiceStatus({ target }).catch(() => undefined);
		if (status?.runtime?.state !== "installed" || status.model.state !== "installed") throw new Failure("not-installed");
		const home = install.resolveVoiceHome();
		const manifest = artifacts.voiceRuntimeManifest(target);
		const model = artifacts.PARAKEET_MODEL_MANIFEST;
		const runtimeRoot = install.voiceComponentPath(home, "runtime", manifest);
		const modelRoot = install.voiceComponentPath(home, "model", model);
		const pulse = process.platform === "linux" && /microsoft/i.test(release());
		const required = manifest.packages.flatMap((pkg) => pkg.requiredFiles.map((file) => `node_modules/${pkg.name}/${file}`));
		await checkRuntime(runtimeRoot, [...required, SHERPA_ENTRY, CPAL_ENTRY, ...(pulse ? [PULSE_ENTRY, pulseNative(target)] : [])]);
		await checkModel(modelRoot, model.files);
		const require = nodeModule.createRequire(join(runtimeRoot, "package.json"));
		const load = (entry) => {
			try {
				return require(join(runtimeRoot, ...entry.split("/")));
			} catch {
				throw new Failure("runtime-load");
			}
		};
		const modelFile = (role) => join(modelRoot, model.files.find((file) => file.name.startsWith(`${role}.`)).name);
		return { asr: () => load(SHERPA_ENTRY), cpal: () => load(pulse ? PULSE_ENTRY : CPAL_ENTRY), modelFile };
	};

	const loadRecognizer = ({ asr, modelFile }) => {
		const { OfflineRecognizer } = asr();
		try {
			return new OfflineRecognizer({
				featConfig: { sampleRate: MODEL_RATE, featureDim: 80 },
				modelConfig: {
					transducer: { encoder: modelFile("encoder"), decoder: modelFile("decoder"), joiner: modelFile("joiner") },
					tokens: modelFile("tokens"),
					numThreads: 4,
					provider: "cpu",
					modelType: "nemo_transducer",
				},
			});
		} catch {
			throw new Failure("model-load");
		}
	};

	const transcribe = (parts, sampleRate) => {
		const audio = new Float32Array(parts.length * parts[0].length);
		parts.forEach((part, i) => audio.set(part, i * part.length));
		try {
			const stream = recognizer.createStream();
			stream.acceptWaveform({ sampleRate: MODEL_RATE, samples: resample(audio, sampleRate) });
			recognizer.decode(stream);
			return recognizer.getResult(stream).text;
		} catch {
			throw new Failure("decode");
		}
	};

	/** What takes the mono audio of a source that records at `sampleRate`. */
	const hearing = (sampleRate) => {
		const meter = new Meter((level) => send({ event: "level", level }));
		const current = (segmenter = new Segmenter({ send, transcribe: (parts) => transcribe(parts, sampleRate) }));
		current.mute(muted);
		const framer = new Framer(Math.round((sampleRate * FRAME_MS) / 1000), (frame) => {
			if (segmenter !== current) return;
			// Muted, the meter reads 0.
			meter.push(current.push(frame));
		});
		return (samples) => {
			if (segmenter !== current || closing) return;
			try {
				framer.push(samples);
			} catch (error) {
				fail(error);
			}
		};
	};

	const openMicrophone = async () => {
		const audio = runtime.cpal()?.convenience;
		if (!audio) throw new Failure("runtime-load");
		let deviceId;
		try {
			deviceId = audio.getDefaultInputDevice().deviceId;
		} catch {
			// Reported below.
		}
		if (!deviceId) throw new Failure("no-input-device");
		let config;
		try {
			const { sampleRate, channels, sampleFormat } = audio.getDefaultInputConfig(deviceId);
			const formats = audio.getSupportedFormats(deviceId);
			config = { sampleRate, channels, sampleFormat: Array.isArray(formats) && formats.includes("f32") ? "f32" : sampleFormat };
		} catch {
			// Reported below.
		}
		if (!SAMPLE_SCALES[config?.sampleFormat] || !(config.sampleRate >= 8000) || !(config.channels >= 1)) throw new Failure("unsupported-input");
		const hear = hearing(config.sampleRate);
		try {
			return await audio.createInputStream({
				deviceId,
				config,
				onData: (data) => ArrayBuffer.isView(data) && hear(toMono(data, config.channels, config.sampleFormat)),
				// An overrun drops some audio, but the stream goes on.
				onError: (error) => error?.code !== "XRUN" && fail(new Failure("capture")),
				autoStart: true,
				// Transcribing blocks this thread: the queue holds what is said
				// meanwhile.
				queueCapacityBuffers: 512,
			});
		} catch {
			throw new Failure("capture");
		}
	};

	/** Plays the WAV in real time; a block here delays it, as the queue does. */
	const playWav = () => {
		const { sampleRate, samples } = wav;
		const hear = hearing(sampleRate);
		const audio = new Float32Array(samples.length + sampleRate * 2);
		audio.set(samples);
		const began = performance.now();
		let at = 0;
		const timer = setInterval(() => {
			const due = Math.min(audio.length, Math.floor(((performance.now() - began) * sampleRate) / 1000));
			hear(audio.subarray(at, due));
			at = due;
			if (at === audio.length) void exit();
		}, 10);
		return { close: () => clearInterval(timer) };
	};

	const start = async () => {
		if (running || closing) return;
		running = true;
		send({ event: "state", state: "loading" });
		try {
			runtime ??= await check();
			if (closing) return;
			recognizer ??= loadRecognizer(runtime);
			// Loading blocked this thread: a stop sent meanwhile is read before
			// the microphone opens.
			await new Promise((resolve) => setTimeout(resolve, 10));
			if (closing) return;
			const opened = wav ? playWav() : await openMicrophone();
			// Stopped, or the device failed, while it was opening.
			if (closing || !running) return void Promise.resolve(opened.close()).catch(() => {});
			source = opened;
			send({ event: "state", state: "listening" });
		} catch (error) {
			fail(error);
		}
	};

	const lines = createInterface({ input: process.stdin });
	lines.on("line", (line) => {
		let request;
		try {
			request = JSON.parse(line);
		} catch {
			return;
		}
		if (request?.op === "start") void start();
		else if (request?.op === "stop") void exit();
		else if (request?.op === "taken") {
			try {
				segmenter?.taken(request.id);
			} catch (error) {
				fail(error);
			}
		} else if (request?.op === "mute" && typeof request.on === "boolean") {
			muted = request.on;
			segmenter?.mute(muted);
		}
	});
	lines.on("close", () => void exit());
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) await main(process.argv.slice(2));
