// Tests for audio_ui.ts: a fake document, player and storage.
import { test } from "node:test";
import assert from "node:assert/strict";
import { audioRequestMessage } from "./proto.ts";
import { createSound, type SoundDoc, type SoundEl, type SoundPrefs } from "./audio_ui.ts";

class Fake implements SoundEl {
  textContent: string | null = "";
  type = "";
  className = "";
  title = "";
  disabled = false;
  style: Record<string, string> = {};
  attrs: Record<string, string> = {};
  handlers: (() => void)[] = [];
  setAttribute(n: string, v: string) { this.attrs[n] = v; }
  addEventListener(_t: string, f: () => void) { this.handlers.push(f); }
  click() { this.handlers.forEach((f) => f()); }
}
const doc: SoundDoc = { createElement: () => new Fake() };

const setup = (opts: { offered?: boolean; stored?: string | null; throwing?: boolean } = {}) => {
  const store = new Map<string, string>();
  if (opts.stored) store.set("jdv.sound", opts.stored);
  const prefs: SoundPrefs = {
    getItem: (k) => { if (opts.throwing) throw new Error("denied"); return store.get(k) ?? null; },
    setItem: (k, v) => { if (opts.throwing) throw new Error("denied"); store.set(k, v); },
  };
  const calls: string[] = [];
  const sent: Uint8Array[] = [];
  let run = false;
  let watcher: (r: boolean) => void = () => {};
  const player = {
    unlock: () => calls.push("unlock"),
    stop: () => calls.push("stop"),
    running: () => run,
    onRunning: (cb: (r: boolean) => void) => { watcher = cb; },
  };
  const s = createSound(doc, { prefs, player, send: (m) => sent.push(m), offered: opts.offered ?? true });
  const el = s.el as Fake;
  const setRun = (r: boolean) => { run = r; watcher(r); };
  return { s, el, store, calls, sent, setRun };
};
const eq = (m: Uint8Array, on: boolean) => assert.deepEqual(m, audioRequestMessage(on));

test("the control is a Sound button, pressed by default", () => {
  const { el } = setup();
  assert.equal(el.type, "button");
  assert.equal(el.className, "jdv-sound");
  assert.equal(el.textContent, "Sound");
  assert.equal(el.attrs["aria-label"], "Sound");
  assert.equal(el.attrs["aria-pressed"], "true");
});

test("a stored off reads as unpressed; a throwing storage reads as on", () => {
  assert.equal(setup({ stored: "off" }).el.attrs["aria-pressed"], "false");
  const t = setup({ throwing: true });
  assert.equal(t.el.attrs["aria-pressed"], "true");
  t.el.click(); // the throwing setItem does not break the toggle
  assert.equal(t.el.attrs["aria-pressed"], "false");
});

test("titles", () => {
  const { s, el, setRun } = setup();
  assert.equal(el.title, "Click to turn sound on");
  setRun(true);
  assert.equal(el.title, "");
  s.onStats("none");
  assert.equal(el.title, "This desktop has no sound service");
  s.onStats("shed");
  assert.equal(el.title, "Sound paused on a slow connection");
  s.onStats("ok");
  assert.equal(el.title, "");
  setRun(false);
  assert.equal(el.title, "Click to turn sound on");
});

test("one request per change", () => {
  const { el, sent, calls, setRun } = setup();
  assert.equal(sent.length, 0);
  setRun(true);
  setRun(true);
  assert.equal(sent.length, 1);
  eq(sent[0]!, true);
  el.click(); // off
  assert.equal(el.attrs["aria-pressed"], "false");
  assert.equal(sent.length, 2);
  eq(sent[1]!, false);
  assert.deepEqual(calls, ["stop"]);
  el.click(); // on again
  assert.deepEqual(calls, ["stop", "unlock"]);
  assert.equal(sent.length, 3);
  eq(sent[2]!, true);
  setRun(false);
  assert.equal(sent.length, 4);
  eq(sent[3]!, false);
  assert.equal(calls.at(-1), "stop");
});

test("a click stores the preference and unlocks when turning on", () => {
  const { el, store, calls } = setup({ stored: "off" });
  el.click();
  assert.equal(store.get("jdv.sound"), "on");
  assert.deepEqual(calls, ["unlock"]);
});

test("the request is repeated after an attach", () => {
  const { s, sent, setRun } = setup();
  setRun(true);
  s.onAttach();
  assert.equal(sent.length, 2);
  eq(sent[1]!, true);
});

test("gesture unlocks only when sound is wanted", () => {
  const a = setup();
  a.s.gesture();
  assert.deepEqual(a.calls, ["unlock"]);
  const b = setup({ stored: "off" });
  b.s.gesture();
  assert.deepEqual(b.calls, []);
});

test("not offered: disabled, titled, and nothing sent", () => {
  const { s, el, sent, calls, setRun } = setup({ offered: false });
  assert.equal(el.disabled, true);
  assert.equal(el.title, "Sound is off on this host");
  el.click();
  setRun(true);
  s.onAttach();
  s.gesture();
  assert.equal(sent.length, 0);
  assert.deepEqual(calls, []);
});
