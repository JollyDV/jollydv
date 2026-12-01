// Tests for audio.ts: `npm test`. Fakes for the AudioContext and its nodes; the clock
// is the fake context's `currentTime`, set by the test.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createPlayer } from "./audio.ts";

class FakeSource {
  buffer: unknown = null;
  onended: (() => void) | null = null;
  startedAt: number | undefined;
  stopped = 0;
  connect(): void {}
  start(when: number): void { this.startedAt = when; }
  stop(): void { this.stopped++; }
}

class FakeContext {
  static made: FakeContext[] = [];
  state: AudioContextState = "suspended";
  currentTime = 0;
  destination = {};
  sources: FakeSource[] = [];
  buffers: { ch: Float32Array[] }[] = [];
  resumes = 0;
  samples = new Float32Array(4).fill(0.5);
  private listeners: (() => void)[] = [];
  constructor() { FakeContext.made.push(this); }
  addEventListener(type: string, cb: () => void): void { if (type === "statechange") this.listeners.push(cb); }
  setState(s: AudioContextState): void { this.state = s; for (const l of this.listeners) l(); }
  resume(): Promise<void> { this.resumes++; this.setState("running"); return Promise.resolve(); }
  createGain() { return { connect() {} }; }
  createAnalyser() {
    const ctx = this;
    return {
      fftSize: 4,
      connect() {},
      getFloatTimeDomainData(a: Float32Array) { a.set(ctx.samples); },
    };
  }
  createBuffer(channels: number, length: number) {
    const b = { ch: Array.from({ length: channels }, () => new Float32Array(length)),
      copyToChannel(src: Float32Array, n: number) { b.ch[n].set(src); } };
    this.buffers.push(b);
    return b;
  }
  createBufferSource() { const s = new FakeSource(); this.sources.push(s); return s; }
}

function setup() {
  FakeContext.made = [];
  const p = createPlayer({ AudioContext: FakeContext as unknown as typeof AudioContext });
  return { p, ctx: () => FakeContext.made[0] };
}

const block = (v = 0.25): [Float32Array, Float32Array] => [new Float32Array(960).fill(v), new Float32Array(960).fill(-v)];

test("nothing is created before unlock", () => {
  const { p } = setup();
  assert.equal(FakeContext.made.length, 0);
  assert.equal(p.running(), false);
  p.play(block(), 1n, true);
  assert.equal(FakeContext.made.length, 0);
  assert.equal(p.level(), 0);
  assert.equal(p.metrics().played, 0);
  p.unlock();
  p.unlock();
  assert.equal(FakeContext.made.length, 1);
  assert.equal(FakeContext.made[0].resumes, 2);
  assert.equal(p.running(), true);
});

test("three blocks start three sources at the schedule's times", () => {
  const { p, ctx } = setup();
  p.unlock();
  ctx().currentTime = 1;
  p.play(block(0.1), 10n, true);
  p.play(block(0.2), 11n, false);
  p.play(block(0.3), 12n, false);
  const starts = ctx().sources.map((s) => s.startedAt);
  assert.deepEqual(starts, [1.06, 1.06 + 0.02, 1.06 + 0.04]);
  assert.equal(ctx().buffers[1].ch[0][959], Math.fround(0.2));
  assert.equal(ctx().buffers[1].ch[1][0], Math.fround(-0.2));
  const m = p.metrics();
  assert.deepEqual({ ...m, last: undefined }, { played: 3, underruns: 0, reanchors: 0, gaps: 0, last: undefined });
  assert.deepEqual(m.last, { at: 1.06 + 0.04 });
});

test("a refused seq starts nothing", () => {
  const { p, ctx } = setup();
  p.unlock();
  p.play(block(), 5n, true);
  p.play(block(), 5n, false);
  p.play(block(), 4n, false);
  assert.equal(ctx().sources.length, 1);
  assert.equal(p.metrics().played, 1);
});

test("an ahead anchor stops the pending sources and not the playing one", () => {
  const { p, ctx } = setup();
  p.unlock();
  p.play(block(), 0n, true); // at 0.06
  for (let i = 1n; i <= 7n; i++) p.play(block(), i, false); // up to 0.2
  ctx().currentTime = 0.065; // seq 0 is playing, 1 to 7 are pending
  p.play(block(), 9n, false); // would start at 0.24, 0.175 ahead: placed
  assert.equal(ctx().sources.filter((s) => s.stopped).length, 0);
  ctx().currentTime = 0.07;
  p.play(block(), 20n, false); // 0.46, 0.39 ahead: anchored at 0.13
  const src = ctx().sources;
  assert.equal(src[0].stopped, 0);
  for (let i = 1; i <= 8; i++) assert.equal(src[i].stopped, 1, `source ${i}`);
  assert.equal(src[9].stopped, 0);
  assert.ok(Math.abs(src[9].startedAt! - 0.13) < 1e-12);
  assert.equal(p.metrics().reanchors, 1);
});

test("stop stops what was started and resets the schedule", () => {
  const { p, ctx } = setup();
  p.unlock();
  p.play(block(), 3n, true);
  p.play(block(), 4n, false);
  ctx().sources[0].onended!(); // the first has ended: not kept
  p.stop();
  assert.deepEqual(ctx().sources.map((s) => s.stopped), [0, 1]);
  assert.equal(p.metrics().played, 0);
  p.play(block(), 1n, false); // a lower seq is placed after a reset
  assert.equal(ctx().sources.length, 3);
  assert.equal(ctx().sources[2].startedAt, 0.06);
});

test("at most 12 sources are kept", () => {
  const { p, ctx } = setup();
  p.unlock();
  for (let i = 0n; i < 13n; i++) { ctx().currentTime = Number(i) * 0.02; p.play(block(), i, i === 0n); }
  assert.equal(ctx().sources[0].stopped, 1);
  p.stop();
  assert.equal(ctx().sources.filter((s) => s.stopped === 1).length, 13);
});

test("running follows a statechange to suspended", () => {
  const { p, ctx } = setup();
  const seen: boolean[] = [];
  p.onRunning((on) => seen.push(on));
  p.unlock();
  assert.equal(p.running(), true);
  ctx().setState("suspended");
  assert.equal(p.running(), false);
  assert.deepEqual(seen, [true, false]);
});

// The decoder. A fake `AudioDecoder` queues its chunks until the test calls `run()`, which emits one
// `AudioData` per chunk, its timestamp passed through `stamp` (the identity unless a test rewrites it).
class FakeData {
  static all: FakeData[] = [];
  closed = 0;
  numberOfFrames = 960;
  timestamp: number;
  private v: number;
  constructor(timestamp: number, v: number) { this.timestamp = timestamp; this.v = v; FakeData.all.push(this); }
  copyTo(dest: Float32Array, opts: { planeIndex: number }): void { dest.fill(opts.planeIndex === 0 ? this.v : -this.v); }
  close(): void { this.closed++; }
}

class FakeChunk {
  type: string; timestamp: number; data: Uint8Array;
  constructor(init: { type: string; timestamp: number; data: Uint8Array }) {
    this.type = init.type; this.timestamp = init.timestamp; this.data = init.data;
  }
}

class FakeDecoder {
  static made: FakeDecoder[] = [];
  static stamp = (t: number, _n: number) => t;
  config: unknown;
  closed = 0;
  queue: FakeChunk[] = [];
  outputs = 0;
  get decodeQueueSize(): number { return this.queue.length; }
  init: { output: (d: FakeData) => void; error: (e: Error) => void };
  constructor(init: FakeDecoder["init"]) { this.init = init; FakeDecoder.made.push(this); }
  configure(c: unknown): void { this.config = c; }
  decode(c: FakeChunk): void { this.queue.push(c); }
  close(): void { this.closed++; }
  run(): void {
    for (const c of this.queue.splice(0)) {
      this.init.output(new FakeData(FakeDecoder.stamp(c.timestamp, this.outputs++), c.data[0] / 100));
    }
  }
  fail(): void { this.init.error(new Error("bad packet")); }
}

function setupDec() {
  FakeContext.made = [];
  FakeDecoder.made = [];
  FakeDecoder.stamp = (t) => t;
  FakeData.all = [];
  const p = createPlayer({
    AudioContext: FakeContext as unknown as typeof AudioContext,
    AudioDecoder: FakeDecoder as unknown as typeof AudioDecoder,
    EncodedAudioChunk: FakeChunk as unknown as typeof EncodedAudioChunk,
  });
  return { p, ctx: () => FakeContext.made[0], dec: () => FakeDecoder.made[FakeDecoder.made.length - 1] };
}

const pkt = (seq: bigint, first = false, codec = 1, v = 10) =>
  ({ seq, captureUs: 1_000_000n + seq * 20_000n, codec, first, payload: Uint8Array.of(v) });

test("no decoder before a first packet", () => {
  const { p } = setupDec();
  p.push(pkt(1n, true)); // before unlock
  assert.equal(FakeDecoder.made.length, 0);
  p.unlock();
  p.push(pkt(2n));
  p.push(pkt(3n));
  assert.equal(FakeDecoder.made.length, 0);
  p.push(pkt(4n, true));
  assert.equal(FakeDecoder.made.length, 1);
  assert.deepEqual(FakeDecoder.made[0].config, { codec: "opus", sampleRate: 48000, numberOfChannels: 2 });
  assert.deepEqual(FakeDecoder.made[0].queue.map((c) => [c.type, c.timestamp]), [["key", 4]]);
});

test("three packets reach play in order with their seqs", () => {
  const { p, ctx, dec } = setupDec();
  p.unlock();
  ctx().currentTime = 1;
  p.push(pkt(7n, true, 1, 10));
  p.push(pkt(8n, false, 1, 20));
  p.push(pkt(10n, false, 1, 30)); // a gap of one
  dec().run();
  assert.deepEqual(ctx().sources.map((s) => s.startedAt), [1.06, 1.06 + 0.02, 1.06 + 0.06]);
  assert.equal(ctx().buffers[1].ch[0][959], Math.fround(0.2));
  assert.equal(ctx().buffers[1].ch[1][0], Math.fround(-0.2));
  assert.equal(p.metrics().gaps, 1);
  assert.deepEqual(p.metrics().last, { at: 1.06 + 0.06, captureUs: 1_200_000n });
});

test("a decoder that rewrites output timestamps still plays every packet with its seq", () => {
  // A decoder may stamp its outputs as the first input's timestamp plus the
  // frames decoded (20000 µs each), so outputs are matched to packets in decode order, not by timestamp.
  const { p, ctx, dec } = setupDec();
  FakeDecoder.stamp = (t, n) => t + 20_000 * n;
  p.unlock();
  p.push(pkt(5n, true));
  p.push(pkt(6n));
  p.push(pkt(8n));
  dec().run();
  assert.deepEqual(ctx().sources.map((s) => s.startedAt), [0.06, 0.08, 0.12]);
  assert.equal(p.metrics().played, 3);
  assert.equal(p.metrics().gaps, 1);
  assert.equal(p.metrics().last?.captureUs, 1_160_000n);
});

test("the eleventh waiting packet is dropped", () => {
  const { p, dec } = setupDec();
  p.unlock();
  p.push(pkt(0n, true));
  for (let i = 1n; i < 10n; i++) p.push(pkt(i));
  assert.equal(dec().decodeQueueSize, 10);
  p.push(pkt(10n));
  assert.equal(dec().decodeQueueSize, 10);
  dec().run();
  p.push(pkt(11n)); // room again
  assert.equal(dec().decodeQueueSize, 1);
});

test("a wrong codec is ignored", () => {
  const { p, ctx } = setupDec();
  p.unlock();
  p.push(pkt(1n, true, 2));
  assert.equal(FakeDecoder.made.length, 0);
  p.push(pkt(2n, true));
  p.push(pkt(3n, false, 0));
  FakeDecoder.made[0].run();
  assert.equal(FakeDecoder.made[0].outputs, 1);
  assert.equal(ctx().sources.length, 1);
});

test("an error then a first makes a new decoder", () => {
  const { p, ctx } = setupDec();
  p.unlock();
  p.push(pkt(1n, true));
  const d1 = FakeDecoder.made[0];
  d1.fail();
  assert.equal(d1.closed, 1);
  p.push(pkt(2n));
  assert.equal(FakeDecoder.made.length, 1);
  assert.equal(d1.queue.length, 1); // nothing decoded after the error
  p.push(pkt(3n, true));
  assert.equal(FakeDecoder.made.length, 2);
  const d2 = FakeDecoder.made[1];
  d1.run(); // a late output of the closed decoder plays nothing
  assert.equal(ctx().sources.length, 0);
  d2.run();
  assert.equal(ctx().sources.length, 1);
  assert.equal(p.metrics().last?.captureUs, 1_060_000n);
});

test("every AudioData is closed", () => {
  const { p, dec } = setupDec();
  p.unlock();
  p.push(pkt(1n, true));
  p.push(pkt(2n));
  p.push(pkt(2n)); // a repeated seq: decoded, refused by the schedule
  dec().run();
  p.push(pkt(3n));
  p.stop(); // stop closes the decoder: its late output plays nothing
  dec().run();
  assert.equal(FakeData.all.length, 4);
  assert.deepEqual(FakeData.all.map((d) => d.closed), [1, 1, 1, 1]);
});

test("onPlaced reports each pushed packet's start, capture time and the context's clock", () => {
  const { p, ctx, dec } = setupDec();
  const got: unknown[] = [];
  p.onPlaced((s) => got.push(s));
  p.unlock();
  ctx().currentTime = 2;
  p.push(pkt(1n, true));
  dec().run();
  p.play(block(), 5n, false); // not a pushed packet: no capture time, not reported
  assert.deepEqual(got, [{ at: 2.06, captureUs: 1_020_000n, now: 2, outputLatency: undefined }]);
});

test("level is the analyser's RMS", () => {
  const { p, ctx } = setup();
  p.unlock();
  ctx().samples = new Float32Array([0.5, -0.5, 0.5, -0.5]);
  assert.equal(p.level(), 0.5);
  ctx().samples = new Float32Array([0, 0, 0, 0]);
  assert.equal(p.level(), 0);
});
