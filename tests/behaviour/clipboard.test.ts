// Regression test: Ctrl+V once pasted the text written before the latest one, and a test that
// pastes a single text can't see it. `pastedInOrder` needs the old text and, after it, the new one.
import assert from "node:assert/strict";
import { test } from "node:test";
import { pastedInOrder } from "./clipboard.ts";

const old = "jdv-old-1", fresh = "jdv-new-1";

test("the old text then the new one is in order", () => {
  assert.equal(pastedInOrder(`$ ${old}${fresh}`, old, fresh), true);
  assert.equal(pastedInOrder(`${old}\n${fresh}\n`, old, fresh), true);
});

test("the old text alone is not", () => {
  assert.equal(pastedInOrder(`$ ${old}`, old, fresh), false);
  assert.equal(pastedInOrder(`$ ${old}${old}`, old, fresh), false);
});

test("the new text before the old one is not", () => {
  assert.equal(pastedInOrder(`$ ${fresh}${old}`, old, fresh), false);
});

test("an empty clipboard is not", () => {
  assert.equal(pastedInOrder("", old, fresh), false);
});
