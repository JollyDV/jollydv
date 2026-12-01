import { test } from "node:test";
import assert from "node:assert/strict";
import { COLLAPSE_MS, createToolbar } from "./toolbar.ts";
import type { Corner } from "./toolbar_geom.ts";

type Ev = {
  type: string; target: Fake; detail?: number; relatedTarget?: Fake | null;
  pointerId?: number; button?: number; clientX?: number; clientY?: number;
};
const BUBBLES = new Set(["click", "focusin", "focusout"]);
let active: Fake | null = null;

/** The DOM slice the toolbar uses. Focusing an element scrolls its nearest ancestor whose overflow can scroll. */
class Fake {
  children: Fake[] = [];
  parent: Fake | null = null;
  style: Record<string, string> = {};
  attrs: Record<string, string> = {};
  className = "";
  type = "";
  textContent = "";
  scrollLeft = 0;
  hidden = false;
  inert = false;
  listeners: Record<string, ((e: Ev) => void)[]> = {};
  tag: string;
  constructor(tag: string) { this.tag = tag; }
  setAttribute(k: string, v: string) { this.attrs[k] = v; }
  append(...c: Fake[]) { for (const x of c) { x.parent = this; this.children.push(x); } }
  before(...c: Fake[]) {
    const p = this.parent!;
    for (const x of c) { x.parent = p; p.children.splice(p.children.indexOf(this), 0, x); }
  }
  contains(n: Fake | null): boolean { for (let x = n; x; x = x.parent) if (x === this) return true; return false; }
  addEventListener(t: string, f: (e: Ev) => void) { (this.listeners[t] ??= []).push(f); }
  emit(type: string, init: Partial<Ev> = {}) {
    const e: Ev = { type, target: this, ...init };
    for (let x: Fake | null = this; x; x = BUBBLES.has(type) ? x.parent : null) for (const f of x.listeners[type] ?? []) f(e);
  }
  focus() {
    const prev = active;
    if (prev === this) return;
    prev?.emit("focusout", { relatedTarget: this });
    active = this;
    for (let p = this.parent; p; p = p.parent) if (p.style.overflow && p.style.overflow !== "clip" && p.style.overflow !== "visible") { p.scrollLeft = 40; break; }
    this.emit("focusin", { relatedTarget: prev });
  }
  blur() { if (active === this) { active = null; this.emit("focusout", { relatedTarget: null }); } }
  /** A pointer click: the browser focuses the button, then clicks with `detail` 1. */
  pointerClick() { this.focus(); this.emit("click", { detail: 1 }); }
  /** Pointer capture, one pointer per element; releasing fires `lostpointercapture` as the browser does. */
  captured: number | null = null;
  captures: number[] = [];
  setPointerCapture(id: number) { this.captured = id; this.captures.push(id); }
  hasPointerCapture(id: number) { return this.captured === id; }
  releasePointerCapture(id: number) {
    if (this.captured !== id) return;
    this.captured = null;
    this.emit("lostpointercapture", { pointerId: id });
  }
}

/** A Storage slice; `throws` makes every access fail, the property itself included. */
function store(init: Record<string, string> = {}, throws = false) {
  const m = new Map(Object.entries(init));
  const s = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
  return { m, get: () => { if (throws) throw new Error("SecurityError"); return s as unknown as Storage; } };
}

function setup(corner: Corner = "bottom-right", prefs = store({ "jdv.toolbar.corner": corner })) {
  active = null;
  const timers: { fn: () => void; ms: number }[] = [];
  const btn = (name: string) => Object.assign(new Fake("button"), { textContent: name });
  const end = btn("Sign out");
  const view = { innerWidth: 800, innerHeight: 600 };
  const tb = createToolbar({ createElement: (t: string) => new Fake(t) } as unknown as Document, {
    end: end as unknown as HTMLElement, view, prefs: prefs.get, setTimeout: (fn, ms) => timers.push({ fn, ms }),
  });
  const el = tb.el as unknown as Fake;
  const handle = tb.handle as unknown as Fake;
  const box = el.children[1]!;
  const a = btn("Fullscreen");
  const b = btn("Ctrl+Alt+Del");
  tb.add(a as unknown as HTMLElement, b as unknown as HTMLElement);
  const flush = () => { for (const t of timers.splice(0)) { assert.equal(t.ms, COLLAPSE_MS); t.fn(); } };
  const open = () => {
    const o = el.style.opacity === "1";
    assert.equal(box.style.width, o ? "" : "0");
    assert.equal(handle.attrs["aria-expanded"], String(o));
    if (!o) assert.equal(el.style.opacity, "0.5");
    return o;
  };
  const down = (x: number, y: number, pointerId = 1, button = 0) =>
    handle.emit("pointerdown", { pointerId, button, clientX: x, clientY: y });
  const move = (x: number, y: number, pointerId = 1) => handle.emit("pointermove", { pointerId, clientX: x, clientY: y });
  const up = (x: number, y: number, pointerId = 1) => {
    handle.emit("pointerup", { pointerId, button: 0, clientX: x, clientY: y });
    handle.emit("click", { detail: 1 }); // the browser clicks after any primary press and release on the handle
  };
  const at = () => ["left", "top", "right", "bottom"].map((k) => el.style[k] ?? "").join(" ");
  return { tb, el, handle, box, end, a, b, timers, flush, open, view, prefs, down, move, up, at };
}

const KEY = "jdv.toolbar.corner";

test("a press that moves 4 px is a click: it pins, the corner stays and nothing is saved", () => {
  const { handle, prefs, down, move, up, open, at } = setup();
  const before = at();
  down(780, 580);
  assert.deepEqual(handle.captures, [1]);
  move(776, 584);
  up(776, 584);
  assert.equal(open(), true);
  assert.equal(at(), before);
  assert.equal(prefs.m.get(KEY), "bottom-right");
  assert.equal(prefs.m.size, 1);
  assert.equal(handle.captured, null);
  down(780, 580);
  up(780, 580);
  assert.equal(open(), false);
});

test("5 px on either axis starts a drag: collapsed, grabbing, placed by left/top on the nearest edge", () => {
  for (const [dx, dy] of [[5, 0], [0, -5], [-5, 5]] as const) {
    const { el, handle, down, move, open, at, prefs } = setup();
    handle.emit("click", { detail: 0 }); // pinned open before the drag
    el.emit("pointerenter");
    down(400, 595);
    move(400 + dx, 595 + dy);
    assert.equal(open(), false, `${dx},${dy}`);
    assert.equal(handle.style.cursor, "grabbing");
    assert.equal(at(), `${384 + dx}px 560px  `);
    assert.equal(el.style.flexDirection, "row");
    el.emit("pointerenter");
    el.emit("focusin", { target: handle });
    assert.equal(open(), false, "nothing expands it mid-drag");
    assert.equal(prefs.m.get(KEY), "bottom-right", "nothing saved mid-drag");
  }
});

test("moves along each edge: the handle 8 px in from the nearest edge, centred on the pointer and clamped", () => {
  const { down, move, at } = setup();
  down(700, 590);
  const cases: [number, number, string][] = [
    [400, 599, "384px 560px  "], // bottom
    [799, 300, "760px 284px  "], // right
    [400, 1, "384px 8px  "], // top
    [1, 300, "8px 284px  "], // left
    [2, 1, "8px 8px  "], // top, clamped at its left end
    [790, 598, "760px 560px  "], // bottom, clamped at its right end
    [-100, 900, "8px 560px  "], // outside: clamped to the window, bottom left
  ];
  for (const [x, y, want] of cases) {
    move(x, y);
    assert.equal(at(), want, `${x},${y}`);
  }
});

test("a release in each quadrant snaps there, saves it, releases capture and ignores its click", () => {
  const cases: [number, number, Corner][] = [
    [100, 100, "top-left"],
    [700, 100, "top-right"],
    [100, 500, "bottom-left"],
    [700, 500, "bottom-right"],
    [400, 300, "bottom-right"], // the exact centre
  ];
  for (const [x, y, corner] of cases) {
    const { el, box, handle, prefs, down, move, up, open } = setup("top-left");
    down(20, 20);
    move(x, y);
    up(x, y);
    assert.equal(prefs.m.get(KEY), corner);
    assert.equal(handle.captured, null);
    assert.equal(handle.style.cursor, "grab");
    assert.equal(open(), false, "the click after a drag doesn't pin");
    const [v, h] = corner.split("-");
    for (const k of ["top", "bottom", "left", "right"]) assert.equal(el.style[k], k === v || k === h ? "8px" : "", `${corner} ${k}`);
    for (const s of [el.style, box.style]) {
      assert.equal(s.flexDirection, h === "right" ? "row-reverse" : "row");
      assert.equal(s.flexWrap, v === "bottom" ? "wrap-reverse" : "wrap");
    }
    down(30, 30, 2); // the next press is a click again
    up(30, 30, 2);
    assert.equal(open(), true);
  }
});

test("a release outside the window is clamped to it", () => {
  const { prefs, down, move, up } = setup();
  down(780, 580);
  move(500, 500);
  up(-300, -50);
  assert.equal(prefs.m.get(KEY), "top-left");
  const t = setup("top-left");
  t.down(20, 20);
  t.move(30, 30);
  t.up(5000, 5000);
  assert.equal(t.prefs.m.get(KEY), "bottom-right");
});

test("a cancel or a lost capture mid-drag snaps at the last point; before the threshold it changes nothing", () => {
  for (const ev of ["pointercancel", "lostpointercapture"]) {
    const { el, handle, prefs, down, move, open } = setup();
    down(780, 580);
    move(100, 100);
    handle.emit(ev, { pointerId: 1, clientX: 0, clientY: 0 });
    assert.equal(prefs.m.get(KEY), "top-left", ev);
    assert.equal(el.style.top, "8px");
    assert.equal(el.style.left, "8px");
    assert.equal(open(), false);
    const t = setup();
    const before = t.at();
    t.down(780, 580);
    t.move(777, 577);
    t.handle.emit(ev, { pointerId: 1 });
    t.move(100, 100); // the press is over: later moves do nothing
    assert.equal(t.at(), before, ev);
    assert.equal(t.prefs.m.size, 1);
    assert.equal(t.open(), false);
  }
});

test("a second pointer and a right press are ignored", () => {
  const { handle, prefs, down, move, up, at } = setup();
  const before = at();
  down(780, 580, 1, 2);
  assert.deepEqual(handle.captures, []);
  move(100, 100);
  assert.equal(at(), before);
  down(780, 580, 1);
  down(780, 580, 2);
  assert.deepEqual(handle.captures, [1]);
  move(100, 100, 2);
  handle.emit("pointercancel", { pointerId: 2 });
  assert.equal(at(), before);
  move(100, 590, 1);
  handle.emit("pointerup", { pointerId: 2, button: 0, clientX: 100, clientY: 590 }); // doesn't end pointer 1's drag
  assert.equal(at(), "84px 560px  ");
  assert.equal(handle.captured, 1);
  up(100, 590, 1);
  assert.equal(prefs.m.get(KEY), "bottom-left");
});

test("the saved corner is the next toolbar's corner", () => {
  const prefs = store();
  const first = setup("bottom-right", prefs);
  assert.equal(first.el.style.right, "8px");
  first.down(780, 580);
  first.move(100, 100);
  first.up(100, 100);
  const next = setup("bottom-right", prefs);
  assert.equal(next.el.style.top, "8px");
  assert.equal(next.el.style.left, "8px");
  assert.equal(next.el.style.right, "");
});

test("storage that throws: bottom-right, and the toolbar still drags and snaps", () => {
  const { el, prefs, down, move, up } = setup("top-left", store({}, true));
  assert.equal(el.style.bottom, "8px");
  assert.equal(el.style.right, "8px");
  down(780, 580);
  move(100, 100);
  assert.equal(el.style.left, "84px");
  assert.equal(el.style.top, "8px");
  up(100, 100);
  assert.equal(el.style.top, "8px");
  assert.equal(el.style.left, "8px");
  assert.equal(prefs.m.size, 0);
});

test("order, names and roles: the handle, then the added controls in order, then end", () => {
  const { el, handle, box, end, a, b } = setup();
  assert.equal(el.tag, "div");
  assert.equal(el.className, "jdv-toolbar");
  assert.equal(el.attrs.role, "toolbar");
  assert.equal(el.attrs["aria-label"], "JollyDV");
  assert.deepEqual(el.children, [handle, box]);
  assert.equal(handle.tag, "button");
  assert.equal(handle.type, "button");
  assert.equal(handle.textContent, "JDV");
  assert.equal(handle.attrs["aria-label"], "JollyDV toolbar");
  assert.deepEqual(box.children, [a, b, end]);
});

test("fixed, z-index 10, width cap; the handle is 32×32, grab, no touch action", () => {
  const { el, handle } = setup();
  assert.equal(el.style.position, "fixed");
  assert.equal(el.style.zIndex, "10");
  assert.equal(el.style.display, "flex");
  assert.equal(el.style.maxWidth, "calc(100vw - 16px)");
  assert.equal(el.style.transition, "opacity 150ms");
  assert.equal(handle.style.width, "32px");
  assert.equal(handle.style.height, "32px");
  assert.equal(handle.style.cursor, "grab");
  assert.equal(handle.style.touchAction, "none");
});

test("collapsed: opacity 0.5 and a zero-width clip; nothing hidden from the tree or from focus", () => {
  const { el, handle, box, a, b, end, open } = setup();
  assert.equal(open(), false);
  assert.equal(box.style.overflow, "clip");
  for (const x of [el, handle, box, a, b, end]) {
    assert.notEqual(x.style.display, "none");
    assert.notEqual(x.style.visibility, "hidden");
    assert.equal(x.attrs["aria-hidden"], undefined);
    assert.equal(x.attrs.inert, undefined);
    assert.equal(x.inert, false);
    assert.equal(x.hidden, false);
  }
});

test("hover: pointerenter expands at once, pointerleave collapses after 300 ms, a re-enter cancels", () => {
  const { el, flush, timers, open } = setup();
  el.emit("pointerenter");
  assert.equal(open(), true);
  el.emit("pointerleave");
  assert.equal(open(), true);
  el.emit("pointerenter");
  flush();
  assert.equal(open(), true);
  el.emit("pointerleave");
  assert.equal(timers.length, 1);
  flush();
  assert.equal(open(), false);
});

test("pin: a handle click toggles it, and the toolbar stays open with the pointer gone", () => {
  const { el, handle, flush, open } = setup();
  handle.emit("click", { detail: 0 });
  assert.equal(open(), true);
  el.emit("pointerenter");
  el.emit("pointerleave");
  flush();
  assert.equal(open(), true);
  handle.emit("click", { detail: 0 });
  assert.equal(open(), false);
});

test("focus inside expands; moving focus between controls keeps it open; focus leaving collapses", () => {
  const { a, b, open } = setup();
  a.focus();
  assert.equal(open(), true);
  b.focus();
  assert.equal(open(), true);
  b.blur();
  assert.equal(open(), false);
  const outside = new Fake("input");
  a.focus();
  outside.focus();
  assert.equal(open(), false);
});

test("keyboard activation (detail 0) keeps focus and the toolbar open", () => {
  const { a, open } = setup();
  a.focus();
  a.emit("click", { detail: 0 });
  assert.equal(active, a);
  assert.equal(open(), true);
});

test("a pointer click on a control blurs it and suppresses hover until the next pointerleave", () => {
  const { el, a, flush, timers, open } = setup();
  el.emit("pointerenter");
  a.pointerClick();
  assert.equal(active, null);
  assert.equal(open(), false);
  el.emit("pointerenter"); // still over it: no reopening
  assert.equal(open(), false);
  el.emit("pointerleave");
  assert.equal(timers.length, 0);
  assert.equal(open(), false);
  el.emit("pointerenter");
  assert.equal(open(), true);
  el.emit("pointerleave");
  flush();
  assert.equal(open(), false);
});

test("a pointer click on the handle pins, blurs it, and the next one unpins and collapses", () => {
  const { el, handle, flush, open } = setup();
  el.emit("pointerenter");
  handle.pointerClick();
  assert.equal(active, null);
  assert.equal(open(), true);
  el.emit("pointerleave");
  flush();
  assert.equal(open(), true);
  el.emit("pointerenter");
  handle.pointerClick();
  assert.equal(open(), false);
});

test("a pinned toolbar stays open after a pointer click on a control", () => {
  const { el, handle, a, open } = setup();
  handle.emit("click", { detail: 0 });
  el.emit("pointerenter");
  a.pointerClick();
  assert.equal(open(), true);
});

test("the container never takes a scroll offset, focus included", () => {
  const { box, a, b, end, open } = setup();
  for (const x of [a, b, end]) {
    x.focus();
    assert.equal(box.style.overflow, "clip");
    assert.equal(box.scrollLeft, 0);
  }
  end.blur();
  assert.equal(open(), false);
  assert.equal(box.style.overflow, "clip");
  // The fake's focus does scroll a `hidden` box, so the check above has teeth.
  box.style.overflow = "hidden";
  a.focus();
  assert.equal(box.scrollLeft, 40);
});

test("contains: the toolbar, its handle and its controls, not outside nodes", () => {
  const { tb, el, handle, box, a, end } = setup();
  const n = (x: Fake) => x as unknown as Node;
  for (const x of [el, handle, box, a, end]) assert.equal(tb.contains(n(x)), true);
  assert.equal(tb.contains(n(new Fake("div"))), false);
  assert.equal(tb.contains(null), false);
});

test("each corner: anchors 8 px in, direction from the handle's corner, rows away from the edge", () => {
  const cases: [Corner, Record<string, string>, string, string][] = [
    ["bottom-right", { right: "8px", bottom: "8px", left: "", top: "" }, "row-reverse", "wrap-reverse"],
    ["bottom-left", { left: "8px", bottom: "8px", right: "", top: "" }, "row", "wrap-reverse"],
    ["top-right", { right: "8px", top: "8px", left: "", bottom: "" }, "row-reverse", "wrap"],
    ["top-left", { left: "8px", top: "8px", right: "", bottom: "" }, "row", "wrap"],
  ];
  for (const [corner, anchors, dir, wrap] of cases) {
    const { el, box } = setup(corner);
    for (const [k, v] of Object.entries(anchors)) assert.equal(el.style[k] ?? "", v, `${corner} ${k}`);
    for (const x of [el, box]) {
      assert.equal(x.style.flexDirection, dir, corner);
      assert.equal(x.style.flexWrap, wrap, corner);
    }
  }
});

test("corner() is the saved corner on load and the new one after a drag; onCorner's fn is called once per drop", () => {
  const { tb, down, move, up } = setup("top-left");
  assert.equal(tb.corner(), "top-left");
  const seen: Corner[] = [];
  tb.onCorner((c) => seen.push(c));
  down(20, 20);
  move(700, 500);
  assert.equal(tb.corner(), "top-left", "not mid-drag");
  assert.deepEqual(seen, []);
  up(700, 500);
  assert.equal(tb.corner(), "bottom-right");
  assert.deepEqual(seen, ["bottom-right"]);
  down(700, 500);
  up(700, 500); // a click, not a drop
  assert.deepEqual(seen, ["bottom-right"]);
  down(780, 580);
  move(20, 20);
  up(20, 20);
  assert.equal(tb.corner(), "top-left");
  assert.deepEqual(seen, ["bottom-right", "top-left"]);
});
