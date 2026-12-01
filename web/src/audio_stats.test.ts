import { test } from "node:test";
import assert from "node:assert/strict";
import { audioLatencyUs, createMeter, formatAudio, videoLatencyUs } from "./audio_stats.ts";

const near = (a: number, b: number) => assert.ok(Math.abs(a - b) < 1e-3, `${a} != ${b}`);

test("audio latency maps the due time to the server clock and subtracts capture_us", () => {
  // due: ctx 10.05 s + 0.02 s out; now ctx 10.00 s = perf 5_000_000 us => browser 5_070_000 us
  // server = 5_070_000 - 1_000_000 = 4_070_000; minus capture 4_000_000 = 70_000
  near(audioLatencyUs({ at: 10.05, outputLatency: 0.02, ctxNow: 10, perfNowUs: 5_000_000, offsetUs: 1_000_000, captureUs: 4_000_000 }), 70_000);
});

test("audio latency with a negative offset", () => {
  // server = 5_070_000 + 500_000 = 5_570_000; minus 5_000_000 = 570_000
  near(audioLatencyUs({ at: 10.05, outputLatency: 0.02, ctxNow: 10, perfNowUs: 5_000_000, offsetUs: -500_000, captureUs: 5_000_000 }), 570_000);
});

test("a missing outputLatency reads as 0", () => {
  near(audioLatencyUs({ at: 10.05, outputLatency: undefined, ctxNow: 10, perfNowUs: 5_000_000, offsetUs: 0, captureUs: 5_000_000 }), 50_000);
});

test("video latency is the drawn time on the server clock minus capture_us", () => {
  assert.equal(videoLatencyUs({ drawnUs: 9_000_000, offsetUs: 1_000_000, captureUs: 7_950_000 }), 50_000);
});

test("video latency with a negative offset", () => {
  assert.equal(videoLatencyUs({ drawnUs: 9_000_000, offsetUs: -1_000_000, captureUs: 9_950_000 }), 50_000);
});

test("meter gives the median of an odd count and of an even count, then starts over", () => {
  const m = createMeter();
  for (const v of [30, 10, 20]) m.audio(v);
  for (const v of [4, 2]) m.video(v);
  assert.deepEqual(m.second(), { latency_us: 20, video_latency_us: 3, skew_us: 17 });
  assert.deepEqual(m.second(), {});
});

test("a second with packets and no frame has no skew", () => {
  const m = createMeter();
  m.audio(5);
  const r = m.second();
  assert.deepEqual(r, { latency_us: 5 });
  assert.equal("skew_us" in r, false);
});

test("a second with a frame and no packet has no skew", () => {
  const m = createMeter();
  m.video(5);
  assert.deepEqual(m.second(), { video_latency_us: 5 });
});

test("formatAudio lists the measures and the counts", () => {
  assert.deepEqual(
    formatAudio(
      { latency_us: 70_000, video_latency_us: 50_000, skew_us: 20_000 },
      { packets: 100, played: 98, underruns: 1, reanchors: 2, gaps: 3 },
    ),
    ["audio latency 70 ms", "video latency 50 ms", "skew 20 ms", "audio packets 100 played 98 underruns 1 re-anchors 2 gaps 3"],
  );
});

test("formatAudio omits what is absent", () => {
  assert.deepEqual(formatAudio({}, { packets: 0, played: 0, underruns: 0, reanchors: 0, gaps: 0 }), [
    "audio packets 0 played 0 underruns 0 re-anchors 0 gaps 0",
  ]);
});
