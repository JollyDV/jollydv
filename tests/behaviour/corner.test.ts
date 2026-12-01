import assert from "node:assert/strict";
import { test } from "node:test";
import { cornerOf } from "./corner.ts";

const view = { width: 1000, height: 600 };
const w = 32;
const h = 32;

test("each corner is found", () => {
  assert.equal(cornerOf({ x: 8, y: 8, width: w, height: h }, view), "top-left");
  assert.equal(cornerOf({ x: 1000 - 8 - w, y: 8, width: w, height: h }, view), "top-right");
  assert.equal(cornerOf({ x: 8, y: 600 - 8 - h, width: w, height: h }, view), "bottom-left");
  assert.equal(cornerOf({ x: 1000 - 8 - w, y: 600 - 8 - h, width: w, height: h }, view), "bottom-right");
});

test("within tolerance matches, 3 px off does not", () => {
  assert.equal(cornerOf({ x: 10, y: 6, width: w, height: h }, view), "top-left");
  assert.equal(cornerOf({ x: 11, y: 8, width: w, height: h }, view), null);
  assert.equal(cornerOf({ x: 1000 - 8 - w - 3, y: 600 - 8 - h, width: w, height: h }, view), null);
});

test("a box in the middle is no corner", () => {
  assert.equal(cornerOf({ x: 484, y: 284, width: w, height: h }, view), null);
});

test("a box as large as the view is no corner", () => {
  assert.equal(cornerOf({ x: 0, y: 0, width: 1000, height: 600 }, view), null);
});
