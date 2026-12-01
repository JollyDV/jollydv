// Tests for audio_sched.ts: `npm test`. A fake clock: `now` is passed in.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createSchedule } from "./audio_sched.ts";

test("fifty contiguous packets start exactly 0.02 apart after a first anchor", () => {
  const s = createSchedule();
  const first = s.place(100n, true, 1);
  assert.deepEqual(first, { at: 1 + 0.06, anchored: "first" });
  for (let i = 1; i < 50; i++) {
    const p = s.place(100n + BigInt(i), false, 1 + i * 0.02);
    assert.deepEqual(p, { at: 1 + 0.06 + i * 0.02 });
  }
  assert.deepEqual(s.counts(), { played: 50, underruns: 0, reanchors: 0, gaps: 0 });
});

test("a gap of three leaves 0.06 of silence and counts 3 gaps", () => {
  const s = createSchedule();
  const a = s.place(1n, true, 0)!;
  const b = s.place(5n, false, 0.01)!;
  assert.equal(b.anchored, undefined);
  assert.ok(Math.abs(b.at - (a.at + 0.02) - 0.06) < 1e-12);
  assert.equal(s.counts().gaps, 3);
  assert.equal(s.counts().played, 2);
});

test("a late packet anchors as underrun", () => {
  const s = createSchedule();
  s.place(1n, true, 0); // at 0.06, ends 0.08
  const p = s.place(2n, false, 0.1)!; // would start at 0.08 < 0.1
  assert.equal(p.anchored, "underrun");
  assert.ok(Math.abs(p.at - 0.16) < 1e-12);
  const q = s.place(3n, false, 0.11)!; // follows the new anchor
  assert.equal(q.anchored, undefined);
  assert.ok(Math.abs(q.at - 0.18) < 1e-12);
  assert.deepEqual(s.counts(), { played: 3, underruns: 1, reanchors: 1, gaps: 0 });
});

test("packets arriving faster than they play anchor as ahead once the lead passes 0.2", () => {
  const s = createSchedule();
  s.place(0n, true, 0);
  // Each packet arrives 0.005 after the one before and plays 0.02: the lead grows 0.015 a packet,
  // 0.06 + 0.015 i, so it is 0.195 at i = 9 and 0.21 at i = 10.
  for (let i = 1; i < 10; i++) {
    assert.equal(s.place(BigInt(i), false, i * 0.005)!.anchored, undefined, `packet ${i}`);
  }
  const p = s.place(10n, false, 0.05)!;
  assert.equal(p.anchored, "ahead");
  assert.ok(Math.abs(p.at - (0.05 + 0.06)) < 1e-12);
  assert.deepEqual(s.counts(), { played: 11, underruns: 0, reanchors: 1, gaps: 0 });
});

test("a first packet anchors even when the timeline would have followed on", () => {
  const s = createSchedule();
  s.place(1n, true, 0);
  s.place(2n, false, 0.01);
  const p = s.place(3n, true, 0.02)!;
  assert.deepEqual(p, { at: 0.02 + 0.06, anchored: "first" });
  assert.equal(s.counts().reanchors, 1);
  // The very first packet anchors even without its flag.
  assert.equal(createSchedule().place(7n, false, 0)!.anchored, "first");
});

test("a repeated or older seq is refused and not counted", () => {
  const s = createSchedule();
  s.place(5n, true, 0);
  assert.equal(s.place(5n, false, 0.01), undefined);
  assert.equal(s.place(4n, true, 0.01), undefined);
  assert.deepEqual(s.counts(), { played: 1, underruns: 0, reanchors: 0, gaps: 0 });
  // The timeline is untouched by the refusals.
  assert.ok(Math.abs(s.place(6n, false, 0.01)!.at - 0.08) < 1e-12);
});

test("the options replace the defaults", () => {
  const s = createSchedule({ target: 0.1, max: 0.5, frame: 0.01 });
  assert.equal(s.place(1n, true, 0)!.at, 0.1);
  assert.equal(s.place(2n, false, 0)!.at, 0.1 + 0.01);
});
