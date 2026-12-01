// The page's audio player: the decoder, the AudioContext
// and the buffer sources. `push` hands each channel 7 packet to WebCodecs' `AudioDecoder`; each decoded 20 ms
// block is placed on the context's timeline by audio_sched.ts and played by its own AudioBufferSourceNode,
// through one gain node and one analyser. The context is made only by `unlock()`, which the page calls from a
// user gesture alone (the browsers' autoplay rules).

import { createSchedule, type ScheduleCounts } from "./audio_sched.ts";
import type { AudioBody } from "./proto.ts";

export interface PlayerEnv {
  /** The browser's `AudioContext` constructor, or a fake. */
  AudioContext: typeof AudioContext;
  /** WebCodecs' `AudioDecoder` and `EncodedAudioChunk` constructors, or fakes: without them `push` ignores
   * every packet. */
  AudioDecoder?: typeof AudioDecoder;
  EncodedAudioChunk?: typeof EncodedAudioChunk;
  /** The clock, in seconds on the context's timeline: the context's `currentTime` when absent. */
  now?: () => number;
}

export interface PlayerMetrics extends ScheduleCounts {
  /** The last block placed, and its packet's `capture_us` when it came through `push`. */
  last?: { at: number; captureUs?: bigint };
}

/** A pushed packet's block as it is scheduled (for its audio latency): its start and the context's clock, in
 * seconds, with `outputLatency` where the browser gives one. */
export interface Placed { at: number; captureUs: bigint; now: number; outputLatency?: number }

/** One block: 960 samples per channel, 48 kHz stereo, the one Opus form the host sends. */
export type Planes = readonly [Float32Array, Float32Array];

const RATE = 48000;
const KEPT = 12;
/** A packet arriving with this many waiting in the decoder is not decoded. */
const BACKLOG = 10;
/** The packets decoded and not yet output, a bound for a decoder that loses outputs. */
const PENDING = 2 * BACKLOG;

interface Sent { seq: bigint; first: boolean; captureUs: bigint; ts: number }

export function createPlayer(env: PlayerEnv) {
  let ctx: AudioContext | undefined;
  let gain: GainNode | undefined;
  let analyser: AnalyserNode | undefined;
  let sched = createSchedule();
  let last: { at: number; captureUs?: bigint } | undefined;
  // Sources not yet ended, oldest first.
  let live: { src: AudioBufferSourceNode; at: number }[] = [];
  const watchers: ((running: boolean) => void)[] = [];
  const placed: ((s: Placed) => void)[] = [];
  // The decoder, made at a `first` packet, and the packets it holds, in decode order.
  let dec: AudioDecoder | undefined;
  let sent: Sent[] = [];

  const running = () => ctx?.state === "running";
  const now = () => (env.now ? env.now() : ctx!.currentTime);
  const halt = (src: AudioBufferSourceNode) => {
    try { src.stop(); } catch { /* already stopped */ }
  };
  const closeDecoder = () => {
    try { dec?.close(); } catch { /* already closed */ }
    dec = undefined;
    sent = [];
  };

  function place(planes: Planes, seq: bigint, first: boolean, captureUs?: bigint): void {
    if (!ctx || !gain) return;
    const t = now();
    const p = sched.place(seq, first, t);
    if (!p) return;
    if (p.anchored === "ahead") {
      // Re-anchored for running ahead: the sources not yet started are stopped; the one playing finishes.
      live = live.filter((e) => {
        if (e.at <= t) return true;
        halt(e.src);
        return false;
      });
    }
    const buf = ctx.createBuffer(2, planes[0].length, RATE);
    buf.copyToChannel(planes[0] as Float32Array<ArrayBuffer>, 0);
    buf.copyToChannel(planes[1] as Float32Array<ArrayBuffer>, 1);
    const src = ctx.createBufferSource();
    src.buffer = buf;
    src.connect(gain);
    const entry = { src, at: p.at };
    src.onended = () => {
      live = live.filter((e) => e !== entry);
    };
    src.start(p.at);
    live.push(entry);
    if (live.length > KEPT) halt(live.shift()!.src);
    last = captureUs === undefined ? { at: p.at } : { at: p.at, captureUs };
    if (captureUs !== undefined) for (const cb of placed) cb({ at: p.at, captureUs, now: t, outputLatency: ctx.outputLatency });
  }

  function makeDecoder(Dec: typeof AudioDecoder): AudioDecoder {
    const d: AudioDecoder = new Dec({
      output: (data: AudioData) => {
        let planes: Planes | undefined;
        let e: Sent | undefined;
        try {
          if (d !== dec) return; // a closed decoder's late output
          // Outputs are matched to packets in decode order: a decoder may restamp its outputs (base plus
          // frames decoded), so the timestamp only picks the packet when it matches one exactly.
          const ts = data.timestamp;
          const i = sent.findIndex((s) => s.ts === ts);
          e = i >= 0 ? sent.splice(0, i + 1)[i] : sent.shift();
          if (!e) return;
          const n = data.numberOfFrames;
          const l = new Float32Array(n);
          const r = new Float32Array(n);
          data.copyTo(l, { planeIndex: 0, format: "f32-planar" });
          data.copyTo(r, { planeIndex: 1, format: "f32-planar" });
          planes = [l, r];
        } finally {
          data.close();
        }
        if (planes && e) place(planes, e.seq, e.first, e.captureUs);
      },
      error: () => {
        // A decoder error closes the decoder; packets are dropped until the next `first`.
        if (d === dec) closeDecoder();
      },
    });
    d.configure({ codec: "opus", sampleRate: RATE, numberOfChannels: 2 });
    return d;
  }

  return {
    /** Make the context on first use and resume it. Only ever called from a gesture handler (the autoplay rules). */
    unlock(): void {
      if (!ctx) {
        ctx = new env.AudioContext({ sampleRate: RATE, latencyHint: "interactive" });
        gain = ctx.createGain();
        analyser = ctx.createAnalyser();
        gain.connect(analyser);
        analyser.connect(ctx.destination);
        ctx.addEventListener("statechange", () => {
          const on = running();
          for (const cb of watchers) cb(on);
        });
      }
      ctx.resume().catch(() => { /* a refused resume leaves the context suspended: running() says so */ });
    },
    running,
    /** `cb` is called with `running()` at each of the context's `statechange`s. */
    onRunning(cb: (running: boolean) => void): void {
      watchers.push(cb);
    },
    /** `cb` is called as each pushed packet's block is scheduled. */
    onPlaced(cb: (s: Placed) => void): void {
      placed.push(cb);
    },
    /** Decode one channel 7 packet. Ignored before `unlock`, for a codec other than Opus (1), with
     * the decoder's backlog full, and with no decoder until a `first` packet makes one. */
    push(pkt: AudioBody): void {
      if (pkt.codec !== 1 || !ctx || !env.AudioDecoder || !env.EncodedAudioChunk) return;
      if (!dec) {
        if (!pkt.first) return;
        dec = makeDecoder(env.AudioDecoder);
      }
      if (dec.decodeQueueSize >= BACKLOG) return;
      const ts = Number(pkt.seq);
      const chunk = new env.EncodedAudioChunk({ type: "key", timestamp: ts, data: pkt.payload });
      sent.push({ seq: pkt.seq, first: pkt.first, captureUs: pkt.captureUs, ts });
      if (sent.length > PENDING) sent.shift();
      try {
        dec.decode(chunk);
      } catch {
        closeDecoder(); // a decoder closed under us: as an error
      }
    },
    /** Schedule one decoded block. Ignored before `unlock` and for a `seq` the schedule refuses. */
    play(planes: Planes, seq: bigint, first: boolean): void {
      place(planes, seq, first);
    },
    /** Stop every source, close the decoder and start the schedule afresh. */
    stop(): void {
      for (const e of live) halt(e.src);
      live = [];
      closeDecoder();
      sched = createSchedule();
      last = undefined;
    },
    /** The analyser's RMS over its window: 0 before `unlock`. */
    level(): number {
      if (!analyser) return 0;
      const a = new Float32Array(analyser.fftSize);
      analyser.getFloatTimeDomainData(a);
      let sum = 0;
      for (const v of a) sum += v * v;
      return a.length ? Math.sqrt(sum / a.length) : 0;
    },
    metrics(): PlayerMetrics {
      return last ? { ...sched.counts(), last: { ...last } } : sched.counts();
    },
  };
}

export type Player = ReturnType<typeof createPlayer>;
