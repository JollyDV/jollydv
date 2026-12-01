import { test } from "node:test";
import assert from "node:assert/strict";
import { createLockHint, type LockHintDoc } from "./lock_hint.ts";

class FakeEl {
  style: Record<string, string> = {};
  attrs: Record<string, string> = {};
  children: FakeEl[] = [];
  parent?: FakeEl;
  textContent = "";
  setAttribute(k: string, v: string) { this.attrs[k] = v; }
  append(c: FakeEl) { c.parent = this; this.children.push(c); }
  remove() {
    if (this.parent) this.parent.children = this.parent.children.filter((c) => c !== this);
    this.parent = undefined;
  }
  getBoundingClientRect() { return { top: 0 }; }
}

function setup(keyboardLocked = false) {
  const listeners: (() => void)[] = [];
  const canvas = new FakeEl();
  const bar = new FakeEl();
  const doc = {
    pointerLockElement: null as unknown,
    createElement: () => new FakeEl(),
    addEventListener: (_t: string, fn: () => void) => void listeners.push(fn),
  };
  const timers: { fn: () => void; ms: number; live: boolean }[] = [];
  const timer = {
    set: (fn: () => void, ms: number) => (timers.push({ fn, ms, live: true }), timers.length - 1),
    clear: (id: unknown) => void (timers[id as number]!.live = false),
  };
  createLockHint(doc as unknown as LockHintDoc, canvas as unknown as HTMLElement, bar as unknown as HTMLElement, timer, () => keyboardLocked);
  const lock = () => { doc.pointerLockElement = canvas; listeners.forEach((f) => f()); };
  const unlock = () => { doc.pointerLockElement = null; listeners.forEach((f) => f()); };
  return { bar, lock, unlock, timers };
}

test("a lock shows the Esc text, as a status that takes no input", () => {
  const t = setup();
  t.lock();
  const el = t.bar.children[0]!;
  assert.equal(el.textContent, "Press Esc to reach the toolbar");
  assert.equal(el.attrs.role, "status");
  assert.equal(el.style.pointerEvents, "none");
});

test("an unlock removes it", () => {
  const t = setup();
  t.lock();
  t.unlock();
  assert.equal(t.bar.children.length, 0);
});

test("3000 ms removes it", () => {
  const t = setup();
  t.lock();
  assert.equal(t.timers[0]!.ms, 3000);
  t.timers[0]!.fn();
  assert.equal(t.bar.children.length, 0);
});

test("the 4th lock shows nothing", () => {
  const t = setup();
  for (let i = 0; i < 3; i++) (t.lock(), t.unlock());
  t.lock();
  assert.equal(t.bar.children.length, 0);
});

test("the wording is Hold while the keyboard is locked", () => {
  const t = setup(true);
  t.lock();
  assert.equal(t.bar.children[0]!.textContent, "Hold Esc to reach the toolbar");
});

test("the hint never uses innerHTML", () => {
  const t = setup();
  t.lock();
  assert.equal("innerHTML" in t.bar.children[0]!, false);
});
