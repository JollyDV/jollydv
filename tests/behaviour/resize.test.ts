// Regression test: the resize test once waited for #app's width to change, but
// #app is 100vw, so it passed with no remote resize. `resized` judges the remote picture's size instead.
import assert from "node:assert/strict";
import { test } from "node:test";
import { resized } from "./resize.ts";

const want = { width: 800, height: 600 };

test("an exact match and 2 px off on either axis are resized", () => {
  assert.equal(resized(null, { width: 800, height: 600 }, want), true);
  assert.equal(resized(null, { width: 798, height: 600 }, want), true);
  assert.equal(resized(null, { width: 802, height: 600 }, want), true);
  assert.equal(resized(null, { width: 800, height: 598 }, want), true);
  assert.equal(resized(null, { width: 800, height: 602 }, want), true);
  assert.equal(resized({ width: 1280, height: 720 }, { width: 800, height: 600 }, want), true);
});

test("3 px off is not resized", () => {
  assert.equal(resized(null, { width: 803, height: 600 }, want), false);
  assert.equal(resized(null, { width: 800, height: 597 }, want), false);
});

test("a size equal to before is not resized", () => {
  assert.equal(resized({ width: 800, height: 600 }, { width: 800, height: 600 }, want), false);
});

test("a missing size is not resized", () => {
  assert.equal(resized(null, null, want), false);
  assert.equal(resized({ width: 1280, height: 720 }, null, want), false);
});
