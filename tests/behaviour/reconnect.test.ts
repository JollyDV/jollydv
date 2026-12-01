// Regression test: the reconnect test once could not fail, because it only waited for an
// `active` session that was already active before the cut. `recovered` must demand a drop first.
import assert from "node:assert/strict";
import { test } from "node:test";
import { recovered } from "./reconnect.ts";

const active = (n: number) => ({ state: "active", stats: `s${n}` });
const down = { state: "closed", stats: "s1" };

test("reconnect needs the session to leave active first (cannot pass on the pre-cut state)", () => {
  assert.equal(recovered([active(1), active(1), active(1)]), false);
  assert.equal(recovered([active(1), active(2)]), false);
});

test("reconnect passes after a drop and a return to active with fresh stats", () => {
  assert.equal(recovered([active(1), down, down, active(2)]), true);
});

test("reconnect fails while still down, or back with the stale pre-cut stats", () => {
  assert.equal(recovered([active(1), down, down]), false);
  assert.equal(recovered([active(1), down, active(1)]), false);
});
