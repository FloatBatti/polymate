// Tests of voice-live.mjs's pure parts, with synthetic signals: no microphone,
// no Gentle Shell package and no model. Run with: node --test voice-live.test.mjs

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Framer, Meter, Segmenter, checkModel, checkRuntime, loudness, parseWav, resample, toMono } from "./voice-live.mjs";

const RATE = 16_000;
const FRAME = 320;

// The same noise on every run.
function random(seed = 1) {
	let state = seed;
	return () => {
		state = (state * 1_103_515_245 + 12_345) % 2_147_483_648;
		return state / 2_147_483_648;
	};
}

const noise = random();

/** `ms` of noise, with a tone on top that dips every 240 ms as syllables do. */
function signal(ms, { tone = 0, hiss = 0.002 } = {}) {
	const samples = new Float32Array((RATE * ms) / 1000);
	for (let i = 0; i < samples.length; i++) {
		const dip = i % (RATE * 0.24) >= RATE * 0.2;
		samples[i] = (noise() * 2 - 1) * hiss + (dip ? 0 : tone * Math.sin((2 * Math.PI * 220 * i) / RATE));
	}
	return samples;
}

const quiet = (ms) => signal(ms);
const speech = (ms) => signal(ms, { tone: 0.2 });

/**
 * A segmenter whose transcripts say how much audio they were given. `decoded`
 * holds the ms each `heard` transcript was made of, `partials` the same for
 * each `hearing` one. Its clock only moves when a transcript takes `took` ms.
 */
function listener(transcribe = (frames) => `${frames.length * 20} ms`, { took = () => 0 } = {}) {
	const events = [];
	const decoded = [];
	const partials = [];
	const levels = [];
	let clock = 0;
	const segmenter = new Segmenter({
		send: (event) => events.push(event),
		transcribe: (frames, { partial = false } = {}) => {
			(partial ? partials : decoded).push(frames.length * 20);
			clock += took(frames, partial);
			return transcribe(frames, partial);
		},
		now: () => clock,
	});
	const framer = new Framer(FRAME, (frame) => levels.push(segmenter.push(frame)));
	return {
		segmenter,
		decoded,
		partials,
		levels,
		events,
		play: (...parts) => parts.forEach((part) => framer.push(part)),
		heard: () => events.filter((event) => event.event === "heard"),
		hearing: () => events.filter((event) => event.event === "hearing"),
		speaking: () => events.filter((event) => event.event === "speech").map((event) => event.on),
	};
}

const near = (actual, expected, slack = 60) => assert.ok(Math.abs(actual - expected) <= slack, `${actual} is not about ${expected}`);

test("one utterance is heard at the first pause and ended at the long one", () => {
	const it = listener();
	it.play(quiet(1000), speech(1000), quiet(280));
	assert.deepEqual(it.heard(), []);
	assert.deepEqual(it.speaking(), [true]);
	it.play(quiet(100));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false]]);
	assert.deepEqual(it.speaking(), [true, false]);
	it.play(quiet(560));
	assert.equal(it.heard().length, 1);
	it.play(quiet(1000));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [1, true]]);
	// The end reuses the transcript: nothing was said since.
	assert.equal(it.heard()[0].text, it.heard()[1].text);
	assert.equal(it.decoded.length, 1);
	// 300 ms from before the speech, the speech, and the pause.
	near(it.decoded[0], 1600);
});

test("speech after a 500 ms pause goes on in the same utterance", () => {
	const it = listener();
	it.play(quiet(1000), speech(800), quiet(500), speech(600), quiet(1200));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [1, false], [1, true]]);
	assert.deepEqual(it.speaking(), [true, false, true, false]);
	// Transcribed again whole, not only its second half.
	near(it.decoded[1], 300 + 800 + 500 + 600 + 300);
	assert.equal(it.decoded.length, 2);
});

test("speech after a pause of a second is another utterance", () => {
	const it = listener();
	it.play(quiet(1000), speech(800), quiet(1100), speech(600), quiet(1200));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [1, true], [2, false], [2, true]]);
	near(it.decoded[1], 300 + 600 + 300);
});

test("steady noise and short clicks are never speech", () => {
	for (const hiss of [0, 0.002, 0.02, 0.035]) {
		const it = listener();
		it.play(signal(20_000, { hiss }));
		assert.deepEqual(it.speaking(), [], `noise of ${hiss}`);
	}
	const it = listener();
	it.play(quiet(1000), speech(40), quiet(500), speech(60), quiet(500));
	assert.deepEqual(it.speaking(), []);
});

test("noise that starts midway is learned as the new quiet", () => {
	const it = listener(() => "");
	it.play(quiet(1000), signal(40_000, { hiss: 0.1 }));
	const before = it.speaking().length;
	it.play(signal(20_000, { hiss: 0.1 }));
	assert.equal(it.speaking().length, before);
	assert.equal(it.speaking().at(-1), false);
});

test("speech is found over a noisy room", () => {
	const it = listener();
	it.play(signal(1000, { hiss: 0.03 }), signal(800, { hiss: 0.03, tone: 0.2 }), signal(1200, { hiss: 0.03 }));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [1, true]]);
});

test("taken drops what was heard and the next words are a new utterance", () => {
	const it = listener();
	it.play(quiet(1000), speech(800), quiet(400));
	it.segmenter.taken(1);
	it.play(quiet(2000));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false]]);
	it.play(speech(600), quiet(400));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [2, false]]);
	near(it.decoded[1], 300 + 600 + 300);
});

test("words already being said when taken arrives are kept, without the taken ones", () => {
	const it = listener();
	it.play(quiet(1000), speech(800), quiet(400), speech(200));
	it.segmenter.taken(1);
	it.play(speech(400), quiet(1200));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [2, false], [2, true]]);
	// The quiet since the transcript (100 ms), the words and their pause.
	near(it.decoded[1], 100 + 600 + 300, 80);
	assert.deepEqual(it.speaking(), [true, false, true, false, true, false]);
});

test("taken for another id changes nothing", () => {
	const it = listener();
	it.play(quiet(1000), speech(800), quiet(400));
	it.segmenter.taken(0);
	it.segmenter.taken(2);
	it.play(quiet(1000));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [1, true]]);
	it.segmenter.taken(1);
	assert.equal(it.heard().length, 2);
});

test("an utterance without a pause ends at 30 seconds", () => {
	const it = listener();
	it.play(quiet(1000), speech(29_000));
	assert.deepEqual(it.heard(), []);
	it.play(speech(5000), quiet(1200));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, true], [2, false], [2, true]]);
	assert.equal(it.decoded[0], 30_000);
	// Nothing said across the cut is lost.
	near(it.decoded[1], 300 + 34_000 - 30_000 + 300);
});

test("an empty transcript sends nothing", () => {
	const it = listener(() => "  ");
	it.play(quiet(1000), speech(500), quiet(1500));
	assert.equal(it.decoded.length, 1);
	assert.deepEqual(it.heard(), []);
});

test("the words come about every 500 ms while they are said, and stop at the end", () => {
	const it = listener();
	it.play(quiet(1000), speech(2000));
	const hearing = it.hearing();
	// The onset comes 80 ms into the speech; one every 500 ms from there.
	assert.equal(hearing.length, 3);
	assert.ok(hearing.every(({ id }) => id === 1));
	// Each is the whole utterance so far: the 380 ms before the onset included.
	near(it.partials[0], 380 + 500);
	assert.deepEqual(it.partials.slice(1).map((ms, i) => ms - it.partials[i]), [500, 500]);
	assert.equal(hearing[2].text, `${it.partials[2]} ms`);
	it.play(quiet(1200));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [1, true]]);
	const ended = it.events.findIndex((event) => event.event === "heard" && event.final);
	assert.ok(it.events.slice(ended).every((event) => event.event !== "hearing"));
	it.play(quiet(3000));
	assert.equal(it.hearing().length, it.partials.length);
	// The ones at the pause and at the end are still transcribed once each.
	assert.equal(it.decoded.length, 1);
});

test("the words stop at the 300 ms pause and come back with the speech", () => {
	const it = listener();
	it.play(quiet(1000), speech(600), quiet(700));
	const before = it.hearing().length;
	assert.equal(before, 1);
	it.play(speech(1000));
	assert.ok(it.hearing().length > before);
	assert.ok(it.hearing().every(({ id }) => id === 1));
});

test("a slow transcript skips the next words instead of queueing them", () => {
	const fast = listener();
	fast.play(quiet(1000), speech(6000), quiet(1200));
	// Every partial takes 1.2 s of this clock: the two after it are skipped.
	const slow = listener(undefined, { took: (_, partial) => (partial ? 1200 : 0) });
	slow.play(quiet(1000), speech(6000), quiet(1200));
	assert.equal(fast.partials.length, 12);
	assert.equal(slow.partials.length, 4);
	assert.deepEqual(slow.partials.slice(1).map((ms, i) => ms - slow.partials[i]), [1500, 1500, 1500]);
	// The end is never skipped.
	assert.deepEqual(slow.heard().map(({ id, final }) => [id, final]), [[1, false], [1, true]]);
	// One that takes less than the interval skips nothing.
	const quick = listener(undefined, { took: (_, partial) => (partial ? 400 : 0) });
	quick.play(quiet(1000), speech(6000), quiet(1200));
	assert.equal(quick.partials.length, 12);
});

test("empty words send nothing", () => {
	const it = listener((frames, partial) => (partial ? " " : "done"));
	it.play(quiet(1000), speech(2000), quiet(1200));
	assert.equal(it.partials.length, 4);
	assert.deepEqual(it.hearing(), []);
	assert.equal(it.heard().length, 2);
});

test("mute drops the utterance in progress, hears nothing, and the next one is heard after", () => {
	const it = listener();
	it.play(quiet(1000), speech(800));
	assert.deepEqual(it.speaking(), [true]);
	const partials = it.partials.length;
	const floor = it.segmenter.floor.level;
	it.segmenter.mute(true);
	assert.deepEqual(it.speaking(), [true, false]);
	it.levels.length = 0;
	// What the speakers say, and a loud room the floor must not learn.
	it.play(speech(3000), quiet(1500), signal(30_000, { hiss: 0.1 }));
	assert.ok(it.levels.length > 0 && it.levels.every((level) => level === 0));
	assert.deepEqual(it.heard(), []);
	assert.deepEqual(it.speaking(), [true, false]);
	assert.equal(it.partials.length, partials);
	assert.equal(it.decoded.length, 0);
	assert.equal(it.segmenter.floor.level, floor);
	it.segmenter.mute(false);
	it.play(quiet(400), speech(600), quiet(1200));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[2, false], [2, true]]);
	assert.deepEqual(it.speaking(), [true, false, true, false]);
	// Nothing heard before the unmute is part of it.
	near(it.decoded[0], 300 + 600 + 300);
	assert.ok(it.levels.at(-1) > 0);
});

test("mute twice, or unmute while not muted, changes nothing", () => {
	const it = listener();
	it.segmenter.mute(false);
	it.play(quiet(1000), speech(600));
	it.segmenter.mute(false);
	it.play(quiet(1200));
	assert.deepEqual(it.heard().map(({ id, final }) => [id, final]), [[1, false], [1, true]]);
	it.segmenter.mute(true);
	it.segmenter.mute(true);
	assert.deepEqual(it.speaking(), [true, false]);
});

test("resampling keeps the length in time", () => {
	assert.equal(resample(new Float32Array(48_000), 48_000).length, 16_000);
	assert.equal(resample(new Float32Array(44_100), 44_100).length, 16_000);
	assert.equal(resample(new Float32Array(8000), 8000).length, 16_000);
	const same = new Float32Array(16);
	assert.equal(resample(same, 16_000), same);
	const level = resample(new Float32Array(4800).fill(0.5), 48_000);
	assert.ok(level.every((value) => Math.abs(value - 0.5) < 1e-6));
});

test("device buffers become mono frames", () => {
	assert.deepEqual([...toMono(new Int16Array([16384, 0, -32768, -32768]), 2, "i16")], [0.25, -1]);
	assert.deepEqual([...toMono(new Uint8Array([128, 192]), 1, "u8")], [0, 0.5]);
	const frames = [];
	const framer = new Framer(4, (frame) => frames.push([...frame]));
	framer.push(new Float32Array([1, 2, 3]));
	framer.push(new Float32Array([4, 5, 6, 7, 8, 9]));
	assert.deepEqual(frames, [[1, 2, 3, 4], [5, 6, 7, 8]]);
});

test("loudness ignores a constant offset", () => {
	assert.equal(loudness(new Float32Array(320).fill(0.5)), 0);
	near(loudness(signal(200, { tone: 0.2, hiss: 0 })) * 1000, 141, 2);
});

test("the meter reports about 20 times a second, from 0 to 100", () => {
	const levels = [];
	const meter = new Meter((level) => levels.push(level));
	for (let i = 0; i < 50; i++) meter.push(i < 25 ? 0 : 1);
	assert.equal(levels.length, 20);
	assert.equal(levels[0], 0);
	assert.equal(levels.at(-1), 100);
});

test("reads a 16-bit WAV, past the chunks it does not know", () => {
	const wav = (channels, samples, extra = Buffer.alloc(0)) => {
		const data = Buffer.from(Int16Array.from(samples).buffer);
		const head = Buffer.alloc(36);
		head.write("RIFF", 0);
		head.writeUInt32LE(36 + extra.length + data.length, 4);
		head.write("WAVEfmt ", 8);
		head.writeUInt32LE(16, 16);
		head.writeUInt16LE(1, 20);
		head.writeUInt16LE(channels, 22);
		head.writeUInt32LE(RATE, 24);
		head.writeUInt16LE(16, 34);
		const size = Buffer.alloc(4);
		size.writeUInt32LE(data.length);
		return Buffer.concat([head, extra, Buffer.from("data"), size, data]);
	};
	const list = Buffer.from([0x4c, 0x49, 0x53, 0x54, 3, 0, 0, 0, 1, 2, 3, 0]);
	const stereo = parseWav(wav(2, [16384, 0, -32768, -32768], list));
	assert.equal(stereo.sampleRate, RATE);
	assert.deepEqual([...stereo.samples], [0.25, -1]);
	assert.throws(() => parseWav(Buffer.from("not a wav file, only some text")));
});

test("the model and the runtime are refused unless every file is the pinned one", async (t) => {
	const root = mkdtempSync(join(tmpdir(), "voice-live-"));
	t.after(() => rmSync(root, { recursive: true, force: true }));
	writeFileSync(join(root, "tokens.txt"), "tokens");
	const pin = { name: "tokens.txt", size: 6, sha256: createHash("sha256").update("tokens").digest("hex") };
	const refused = (code) => (error) => error.code === code;
	await checkModel(root, [pin]);
	await assert.rejects(checkModel(root, [{ ...pin, size: 7 }]), refused("model-invalid"));
	await assert.rejects(checkModel(root, [{ ...pin, sha256: "0".repeat(64) }]), refused("model-invalid"));
	await assert.rejects(checkModel(root, [pin, { ...pin, name: "encoder.onnx" }]), refused("model-invalid"));
	await assert.rejects(checkModel(join(root, "missing"), [pin]), refused("model-invalid"));
	await checkRuntime(root, ["tokens.txt"]);
	await assert.rejects(checkRuntime(root, ["index.node"]), refused("runtime-invalid"));
});
