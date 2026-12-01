import { test } from "node:test";
import assert from "node:assert/strict";
import { INSET, HANDLE, DRAG_PX, isDrag, nearestCorner, edgePoint, loadCorner, saveCorner } from "./toolbar_geom.ts";

test("constants", () => {
  assert.deepEqual([INSET, HANDLE, DRAG_PX], [8, 32, 5]);
});

test("isDrag: 4 px is a click, 5 px a drag, per axis and diagonally", () => {
  assert.equal(isDrag(4, 0), false);
  assert.equal(isDrag(0, -4), false);
  assert.equal(isDrag(4, 4), false);
  assert.equal(isDrag(5, 0), true);
  assert.equal(isDrag(-5, 0), true);
  assert.equal(isDrag(0, 5), true);
  assert.equal(isDrag(0, -5), true);
  assert.equal(isDrag(5, 5), true);
  assert.equal(isDrag(-4, 5), true);
});

test("nearestCorner: quadrants, centre, outside", () => {
  assert.equal(nearestCorner(10, 10, 100, 80), "top-left");
  assert.equal(nearestCorner(90, 10, 100, 80), "top-right");
  assert.equal(nearestCorner(10, 70, 100, 80), "bottom-left");
  assert.equal(nearestCorner(90, 70, 100, 80), "bottom-right");
  assert.equal(nearestCorner(50, 40, 100, 80), "bottom-right");
  assert.equal(nearestCorner(49, 39, 100, 80), "top-left");
  assert.equal(nearestCorner(-50, -50, 100, 80), "top-left");
  assert.equal(nearestCorner(500, -50, 100, 80), "top-right");
  assert.equal(nearestCorner(-50, 500, 100, 80), "bottom-left");
  assert.equal(nearestCorner(500, 500, 100, 80), "bottom-right");
});

test("edgePoint: each edge", () => {
  // 200 x 100 window; handle top-left is x - 16 / y - 16 along the edge.
  assert.deepEqual(edgePoint(100, 90, 200, 100), { x: 84, y: 60 }); // bottom
  assert.deepEqual(edgePoint(190, 50, 200, 100), { x: 160, y: 34 }); // right
  assert.deepEqual(edgePoint(100, 10, 200, 100), { x: 84, y: 8 }); // top
  assert.deepEqual(edgePoint(10, 50, 200, 100), { x: 8, y: 34 }); // left
});

test("edgePoint: ties go bottom, right, top, left", () => {
  // centre of a square: all four equal -> bottom
  assert.deepEqual(edgePoint(50, 50, 100, 100), { x: 34, y: 60 });
  // right == top, bottom farther -> right
  assert.deepEqual(edgePoint(80, 20, 100, 100), { x: 60, y: 8 });
  // top == left, others farther -> top
  assert.deepEqual(edgePoint(20, 20, 100, 100), { x: 8, y: 8 });
  // bottom == left -> bottom
  assert.deepEqual(edgePoint(20, 80, 100, 100), { x: 8, y: 60 });
});

test("edgePoint: clamps at both ends of an edge and outside the window", () => {
  assert.deepEqual(edgePoint(0, 90, 200, 100), { x: 8, y: 60 });
  assert.deepEqual(edgePoint(200, 90, 200, 100), { x: 160, y: 60 });
  assert.deepEqual(edgePoint(10, 0, 200, 100), { x: 8, y: 8 });
  assert.deepEqual(edgePoint(10, 100, 200, 100), { x: 8, y: 60 });
  assert.deepEqual(edgePoint(-500, 50, 200, 100), { x: 8, y: 34 });
  assert.deepEqual(edgePoint(900, 900, 200, 100), { x: 160, y: 60 });
});

test("edgePoint: a 48 px window leaves one position", () => {
  assert.deepEqual(edgePoint(24, 47, 48, 48), { x: 8, y: 8 });
  assert.deepEqual(edgePoint(0, 24, 48, 48), { x: 8, y: 8 });
  assert.deepEqual(edgePoint(48, 24, 48, 48), { x: 8, y: 8 });
});

const KEY = "jdv.toolbar.corner";
const store = (init: Record<string, string> = {}) => {
  const m = new Map(Object.entries(init));
  return {
    m,
    s: { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) } as unknown as Storage,
  };
};

test("loadCorner / saveCorner round-trip", () => {
  const { m, s } = store();
  assert.equal(loadCorner(() => s), "bottom-right");
  saveCorner(() => s, "top-left");
  assert.equal(m.get(KEY), "top-left");
  assert.equal(loadCorner(() => s), "top-left");
  for (const c of ["top-right", "bottom-left", "bottom-right"] as const) {
    saveCorner(() => s, c);
    assert.equal(loadCorner(() => s), c);
  }
});

test("loadCorner: other value gives bottom-right", () => {
  const { s } = store({ [KEY]: "middle" });
  assert.equal(loadCorner(() => s), "bottom-right");
});

test("storage that throws never throws out", () => {
  const boom = () => {
    throw new Error("blocked");
  };
  assert.equal(loadCorner(boom), "bottom-right");
  saveCorner(boom, "top-left");
  const badGet = { getItem: boom, setItem: boom } as unknown as Storage;
  assert.equal(loadCorner(() => badGet), "bottom-right");
  saveCorner(() => badGet, "top-right");
  const badSet = { getItem: () => "top-left", setItem: boom } as unknown as Storage;
  assert.equal(loadCorner(() => badSet), "top-left");
  saveCorner(() => badSet, "top-right");
});
