// Regression test: superseding a session was once proven only by unit tests
// with fakes. `superseded` is the end-to-end test's verdict over the two browsers' `window.__jdv` snapshots.
import assert from "node:assert/strict";
import { test } from "node:test";
import { superseded } from "./supersede.ts";

const gone = { form: true, text: "Sign in\nThis desktop was opened in another browser window" };
const active = { state: "active", notice: "" };

test("supersede passes when the first shows the sign-in card with the notice and the second is active", () => {
  assert.equal(superseded(gone, active), true);
});

test("supersede fails without the form or with another notice on the first", () => {
  assert.equal(superseded({ ...gone, form: false }, active), false);
  assert.equal(superseded({ form: true, text: "Sign in\nDisconnected: link" }, active), false);
  assert.equal(superseded({ form: true, text: "" }, active), false);
});

test("supersede fails when the second is not active (the first took the session back)", () => {
  assert.equal(superseded(gone, { state: "superseded", notice: "superseded: elsewhere" }), false);
  assert.equal(superseded(gone, { state: "closed" }), false);
});

test("supersede fails when either snapshot is missing", () => {
  assert.equal(superseded(null, active), false);
  assert.equal(superseded(gone, null), false);
  assert.equal(superseded(undefined, undefined), false);
});
