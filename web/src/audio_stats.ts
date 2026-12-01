// Audio latency, video latency and skew in the page. Pure: no timers, no DOM.
// `offsetUs` is stats.offset_us: the browser's clock minus the server's. Browser times are in microseconds,
// AudioContext times in seconds.

export interface AudioSample {
  at: number; // scheduled start, AudioContext seconds
  outputLatency?: number; // AudioContext.outputLatency, seconds; missing reads as 0
  ctxNow: number; // AudioContext.currentTime, seconds
  perfNowUs: number; // performance.now() in us, read at the same moment as ctxNow
  offsetUs: number;
  captureUs: number;
}

export function audioLatencyUs(s: AudioSample): number {
  const dueBrowserUs = s.perfNowUs + (s.at + (s.outputLatency ?? 0) - s.ctxNow) * 1e6;
  return dueBrowserUs - s.offsetUs - s.captureUs;
}

export function videoLatencyUs(s: { drawnUs: number; offsetUs: number; captureUs: number }): number {
  return s.drawnUs - s.offsetUs - s.captureUs;
}

export interface AudioMetrics {
  latency_us?: number;
  video_latency_us?: number;
  skew_us?: number;
}

export interface AudioCounts {
  packets: number;
  played: number;
  underruns: number;
  reanchors: number;
  gaps: number;
}

function median(v: number[]): number {
  const s = [...v].sort((a, b) => a - b);
  const mid = s.length >> 1;
  return s.length % 2 ? s[mid]! : (s[mid - 1]! + s[mid]!) / 2;
}

/** One sample per packet and per drawn frame; `second()` returns the medians and starts the next second. */
export function createMeter() {
  let a: number[] = [];
  let v: number[] = [];
  return {
    audio(us: number) { a.push(us); },
    video(us: number) { v.push(us); },
    second(): AudioMetrics {
      const m: AudioMetrics = {};
      if (a.length) m.latency_us = median(a);
      if (v.length) m.video_latency_us = median(v);
      if (m.latency_us !== undefined && m.video_latency_us !== undefined) m.skew_us = m.latency_us - m.video_latency_us;
      a = [];
      v = [];
      return m;
    },
  };
}

const ms = (us: number) => `${+(us / 1000).toFixed(1)} ms`;

/** The overlay's audio lines: what is measured, then the counts. */
export function formatAudio(m: AudioMetrics, c: AudioCounts): string[] {
  const out: string[] = [];
  if (m.latency_us !== undefined) out.push(`audio latency ${ms(m.latency_us)}`);
  if (m.video_latency_us !== undefined) out.push(`video latency ${ms(m.video_latency_us)}`);
  if (m.skew_us !== undefined) out.push(`skew ${ms(m.skew_us)}`);
  out.push(`audio packets ${c.packets} played ${c.played} underruns ${c.underruns} re-anchors ${c.reanchors} gaps ${c.gaps}`);
  return out;
}
