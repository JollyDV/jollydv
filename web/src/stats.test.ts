// Tests for stats.ts: `npm test`. Fake timers and a fake socket.
import { test } from "node:test";
import assert from "node:assert/strict";
import { decode } from "./cbor.ts";
import { decodeHeader, HEADER_LEN, validateHeader, FLAG_CBOR } from "./proto.ts";
import { RESIZE_DEBOUNCE_MS, createResizer, formatStats } from "./stats.ts";

const fakeTimers = () => {
  let now = 0;
  let pending: { at: number; fn: () => void; id: number } | undefined;
  let n = 0;
  return {
    set: (fn: () => void, ms: number) => ((pending = { at: now + ms, fn, id: ++n }), n),
    clear: (id: unknown) => { if (pending?.id === id) pending = undefined; },
    advance: (ms: number) => {
      now += ms;
      if (pending && pending.at <= now) { const p = pending; pending = undefined; p.fn(); }
    },
  };
};

test("resize is debounced 300 ms and only the last size is sent", () => {
  const t = fakeTimers();
  const sent: Uint8Array[] = [];
  const r = createResizer((m) => sent.push(m), t.set, t.clear);
  assert.equal(RESIZE_DEBOUNCE_MS, 300);
  r.request(0, 800, 600);
  t.advance(200);
  r.request(0, 1024, 768);
  t.advance(299);
  assert.equal(sent.length, 0);
  t.advance(1);
  assert.equal(sent.length, 1);
  const h = decodeHeader(sent[0]!);
  assert.equal(validateHeader(h, "c2s")?.name, "resize");
  assert.equal(h.flags, FLAG_CBOR);
  assert.deepEqual(decode(sent[0]!.subarray(HEADER_LEN)), { monitor: 0, w: 1024, h: 768 });
  t.advance(1000);
  assert.equal(sent.length, 1);
});

test("formatStats renders the server's stats keys and skips absent ones", () => {
  const lines = formatStats({
    rtt_us: 12500, offset_us: -40, fps: 59.5, bitrate_bps: 4_200_000, codec: "vp9", encode_us_p50: 3200, drops: 2, extra: 1,
  });
  assert.deepEqual(lines, [
    "rtt 12.5 ms", "offset -0.04 ms", "fps 59.5", "bitrate 4.20 Mbit/s", "codec vp9", "encode p50 3.2 ms", "drops 2",
  ]);
  assert.deepEqual(formatStats({ fps: 30 }), ["fps 30"]);
  assert.deepEqual(formatStats(undefined), ["no stats yet"]);
});

const FIXTURE = { rtt_us: 12500, fps: 59.5, codec: "vp9", drops: 2 };

test("overlay_shows_websocket", () => {
  assert.deepEqual(formatStats(FIXTURE, "websocket"), [
    "rtt 12.5 ms", "fps 59.5", "codec vp9", "transport websocket", "drops 2",
  ]);
});

test("overlay_shows_webtransport", () => {
  assert.deepEqual(formatStats(FIXTURE, "webtransport"), [
    "rtt 12.5 ms", "fps 59.5", "codec vp9", "transport webtransport", "drops 2",
  ]);
});
