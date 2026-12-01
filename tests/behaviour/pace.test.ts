// pace: fewer than 7 page loads in any 60 s.
import assert from "node:assert/strict";
import { test } from "node:test";
import { pace } from "./pace.ts";

test("no wait with no loads, or fewer than 6 in the window", () => {
  assert.equal(pace([], 1000), 0);
  assert.equal(pace([0, 1000, 2000, 3000, 4000], 5000), 0);
});

test("the 7th load waits until the oldest of the last 6 is 60 s old", () => {
  assert.equal(pace([0, 1000, 2000, 3000, 4000, 5000], 6000), 54_000);
  assert.equal(pace([0, 1000, 2000, 3000, 4000, 5000], 59_000), 1000);
});

test("no wait once that load is out of the window", () => {
  assert.equal(pace([0, 1000, 2000, 3000, 4000, 5000], 60_000), 0);
  assert.equal(pace([0, 1000, 2000, 3000, 4000, 5000], 90_000), 0);
});

test("only the last 6 count, and the order given does not matter", () => {
  assert.equal(pace([0, 100, 10_000, 20_000, 30_000, 40_000, 50_000, 55_000], 56_000), 14_000);
  assert.equal(pace([5000, 0, 4000, 1000, 3000, 2000], 6000), 54_000);
});

test("the scale shrinks the window", () => {
  assert.equal(pace([0, 10, 20, 30, 40, 50], 60, 0.01), 540);
  assert.equal(pace([0, 10, 20, 30, 40, 50], 600, 0.01), 0);
});
