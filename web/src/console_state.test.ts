import { test } from "node:test";
import assert from "node:assert/strict";
import {
  OTHER_DESKTOP_TEXT, PASTE_TEXT, REASON_TEXT, SAS_TEXT, WAIT_NOTICE_MS, createConsoleNotices, type NoticeDoc,
} from "./console_state.ts";
import type { ConsoleState } from "./proto.ts";

class FakeEl {
  style = { cssText: "" };
  attrs: Record<string, string> = {};
  textContent = "";
  setAttribute(k: string, v: string) { this.attrs[k] = v; }
}

function setup() {
  const listeners: [string, (e: Event) => void][] = [];
  const doc = {
    createElement: () => new FakeEl(),
    addEventListener: (t: string, fn: (e: Event) => void) => void listeners.push([t, fn]),
  };
  const parent: FakeEl[] = [];
  let now = 0;
  const timers: { at: number; fn: () => void; ms: number; live: boolean }[] = [];
  const timer = {
    set: (fn: () => void, ms: number) => (timers.push({ at: now + ms, fn, ms, live: true }), timers.length - 1),
    clear: (id: unknown) => void (timers[id as number]!.live = false),
  };
  const n = createConsoleNotices(doc as unknown as NoticeDoc, { append: (e: FakeEl) => void parent.push(e) } as unknown as HTMLElement, timer);
  const el = parent[0]!;
  const advance = (ms: number) => {
    now += ms;
    for (const t of timers) if (t.live && t.at <= now) (t.live = false), t.fn();
  };
  // An event whose default must not be prevented and whose propagation must not stop: input is never held back.
  const fire = (type: string) => {
    const e = { type, preventDefault: () => assert.fail("held back"), stopPropagation: () => assert.fail("held back") };
    for (const [t, fn] of listeners) if (t === type) fn(e as unknown as Event);
  };
  const shown = () => (el.style.cssText.includes("display:none") ? "" : el.textContent);
  return { n, el, parent, advance, fire, shown, timers };
}

const waiting = (reason: string, desktop: ConsoleState["desktop"] = "default"): ConsoleState => ({ desktop, capture: "waiting", reason });
const ok = (desktop: ConsoleState["desktop"] = "default"): ConsoleState => ({ desktop, capture: "ok" });

test("one overlay element, below the reconnect overlay, that takes no input", () => {
  const t = setup();
  assert.equal(t.parent.length, 1);
  assert.equal(t.el.attrs.role, "status");
  t.n.onState({ desktop: "default", capture: "ok", sas: "policy" });
  assert.match(t.el.style.cssText, /z-index:8/);
  assert.match(t.el.style.cssText, /pointer-events:none/);
});

test("a_wait_of_1999_ms_shows_nothing", () => {
  const t = setup();
  t.n.onState(waiting("access_denied"));
  t.advance(1999);
  assert.equal(t.shown(), "");
  t.n.onState(ok()); // the wait ended sooner: a switch in progress
  t.advance(10_000);
  t.n.onFrame();
  assert.equal(t.shown(), "");
});

test("a_wait_of_2000_ms_shows_the_reason", () => {
  assert.equal(WAIT_NOTICE_MS, 2000);
  for (const reason of Object.keys(REASON_TEXT)) {
    const t = setup();
    t.n.onState(waiting(reason));
    t.advance(1000);
    t.n.onState(waiting(reason)); // a repeated state does not restart the wait
    t.advance(1000);
    assert.equal(t.shown(), REASON_TEXT[reason]);
    assert.match(t.el.style.cssText, /inset:0/); // it covers the picture
  }
  assert.equal(new Set(Object.values(REASON_TEXT)).size, 5);
});

test("the_first_frame_after_ok_removes_it", () => {
  const t = setup();
  t.n.onState(waiting("limit"));
  t.advance(2000);
  t.n.onFrame(); // a frame while waiting is not one after ok
  assert.equal(t.shown(), REASON_TEXT.limit);
  t.n.onState(ok());
  assert.equal(t.shown(), REASON_TEXT.limit); // the last picture is still the old one
  t.n.onFrame();
  assert.equal(t.shown(), "");
  t.n.onState(waiting("limit")); // a new wait waits again
  t.advance(1999);
  assert.equal(t.shown(), "");
});

test("each_refused_sequence_has_its_own_sentence", () => {
  const refused = ["unavailable", "policy", "no_effect"] as const;
  assert.equal(new Set(refused.map((s) => SAS_TEXT[s])).size, 3);
  for (const [i, end] of ["keydown", "pointerdown", "console_state"].entries()) {
    const t = setup();
    const sas = refused[i]!;
    t.n.onState({ desktop: "default", capture: "ok", sas });
    assert.equal(t.shown(), SAS_TEXT[sas]);
    t.fire("keyup"); // not a key press
    assert.equal(t.shown(), SAS_TEXT[sas]);
    if (end === "console_state") t.n.onState(ok());
    else t.fire(end);
    assert.equal(t.shown(), "", end);
  }
});

test("confirmed_shows_nothing", () => {
  for (const sas of ["confirmed", "sent"] as const) {
    const t = setup();
    t.n.onState({ desktop: "secure", capture: "ok", sas });
    assert.equal(t.shown(), "");
  }
});

test("other_desktop_is_named", () => {
  const t = setup();
  t.n.onState(waiting("other_desktop", "other"));
  t.advance(1999);
  assert.equal(t.shown(), "");
  t.advance(1);
  assert.equal(t.shown(), OTHER_DESKTOP_TEXT);
  assert.match(OTHER_DESKTOP_TEXT, /JollyDV does not follow/);
  const u = setup();
  u.n.onState(ok("other")); // nothing to wait for: no picture comes from that desktop
  assert.equal(u.shown(), OTHER_DESKTOP_TEXT);
  u.n.onState(ok());
  u.n.onFrame();
  assert.equal(u.shown(), "");
});

test("a_null_state_shows_nothing", () => {
  const t = setup();
  t.n.onState(null);
  t.n.onFrame();
  t.advance(5000);
  assert.equal(t.shown(), "");
  t.n.onState(waiting("unsupported"));
  t.advance(2000);
  t.n.onState(null); // a new connection starts again from null
  assert.equal(t.shown(), "");
  t.n.onState(waiting("unsupported"));
  t.advance(1000);
  t.n.onState(null);
  t.advance(5000); // the pending wait was cancelled
  assert.equal(t.shown(), "");
});

test("a_blocked_paste_shows_its_sentence_until_the_next_key", () => {
  const t = setup();
  t.n.pasteBlocked();
  assert.equal(t.shown(), PASTE_TEXT);
  t.fire("keydown");
  assert.equal(t.shown(), "");
});
