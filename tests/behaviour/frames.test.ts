// Regression test: the suite's "first frame" was once an active session with
// stats, which jdvd sends with or without video. `painted` needs a decoded frame, `tiled` a drawn lossless tile.
import assert from "node:assert/strict";
import { test } from "node:test";
import { painted, tiled } from "./frames.ts";

const ok = { state: "active", stats: {}, frames: 1, tiles: 1 };

test("an active session with stats and a decoded frame is painted", () => {
  assert.equal(painted(ok), true);
  assert.equal(painted({ ...ok, frames: 7 }), true);
});

test("no hook, another state, null stats or no frame is not painted", () => {
  assert.equal(painted(null), false);
  assert.equal(painted(undefined), false);
  assert.equal(painted({ ...ok, state: "connecting" }), false);
  assert.equal(painted({ ...ok, stats: null }), false);
  assert.equal(painted({ ...ok, stats: undefined }), false);
  assert.equal(painted({ ...ok, frames: 0 }), false);
  assert.equal(painted({ state: "active", stats: {} }), false);
});

test("a drawn tile is tiled; 0, absent or no hook is not", () => {
  assert.equal(tiled(ok), true);
  assert.equal(tiled({ ...ok, tiles: 0 }), false);
  assert.equal(tiled({ state: "active", stats: {} }), false);
  assert.equal(tiled(null), false);
});
