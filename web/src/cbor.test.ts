// Tests for cbor.ts: `npm test`. Golden vectors are shared with the Rust tests.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import * as c from "./cbor.ts";

const dir = new URL("../../crates/jdv-proto/tests/vectors/", import.meta.url);
const code = (b: number[]) => {
  try { c.decode(Uint8Array.from(b)); return "ok"; } catch (e) { return (e as c.CborError).code; }
};
// JSON sidecars carry byte strings as arrays of numbers.
const plain = (v: c.Value): unknown =>
  v instanceof Uint8Array ? Array.from(v)
    : Array.isArray(v) ? v.map(plain)
    : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, plain(x)]))
    : v;

test("golden vectors decode to their JSON sidecar and round-trip", () => {
  const names = readdirSync(dir).filter((n) => /^control_.*\.cbor$/.test(n));
  assert.ok(names.length > 10);
  for (const n of names) {
    const bytes = new Uint8Array(readFileSync(new URL(n, dir)));
    const side = JSON.parse(readFileSync(new URL(n.replace(/\.cbor$/, ".json"), dir), "utf8"));
    assert.deepEqual(Buffer.from(side.cbor_b64, "base64"), Buffer.from(bytes), n);
    const v = c.decode(bytes);
    assert.deepEqual(plain(v), side.value, n);
    assert.deepEqual(plain(c.decode(c.encode(v))), side.value, n);
  }
});

test("scalars", () => {
  const rt = (v: c.Value) => c.decode(c.encode(v));
  for (const v of [0, 23, 24, 255, 256, 65535, 65536, 2 ** 32, -1, -24, -25, -40, -(2 ** 40), 59.5, 0.1, 1e300, "", "é", true, false, null]) {
    assert.equal(rt(v), v);
  }
  assert.equal(rt(2n ** 64n - 1n), 2n ** 64n - 1n);
  assert.equal(rt(-(2n ** 63n)), -(2n ** 63n));
  assert.deepEqual(rt(Uint8Array.of(1, 2)), Uint8Array.of(1, 2));
  assert.equal(c.decode(Uint8Array.of(0xf9, 0x3c, 0x00)), 1); // half float
  assert.equal(c.decode(Uint8Array.of(0xf9, 0xc4, 0x00)), -4);
});

test("rejections", () => {
  assert.equal(code([0xa2, 0x61, 0x61, 0x01, 0x61, 0x62, 0x82, 0xf5, 0xf6]), "ok");
  assert.equal(code([]), "truncated");
  assert.equal(code([0x82, 0x01]), "truncated");
  assert.equal(code([0x65, 0x61]), "truncated");
  assert.equal(code([0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]), "truncated");
  assert.equal(code([0x01, 0x02]), "trailing");
  for (const b of [[0x9f, 0xff], [0xbf, 0xff], [0x7f, 0xff], [0x5f, 0xff], [0xff]]) assert.equal(code(b), "indefinite");
  assert.equal(code([0xc1, 0x01]), "tag");
  assert.equal(code([0x81, 0x81, 0x81, 0x81, 0x01]), "ok");
  assert.equal(code([0x81, 0x81, 0x81, 0x81, 0x81, 0x01]), "too_deep");
  assert.equal(code([0x99, 0x01, 0x00, ...new Array(256).fill(0)]), "ok");
  assert.equal(code([0x99, 0x01, 0x01, ...new Array(257).fill(0)]), "too_many_items");
  assert.equal(code([0xb9, 0x01, 0x01]), "too_many_items");
  assert.equal(code([0x79, 0x10, 0x00, ...new Array(4096).fill(0x61)]), "ok");
  assert.equal(code([0x79, 0x10, 0x01, ...new Array(4097).fill(0x61)]), "text_too_long");
  assert.equal(code([0x62, 0xc3, 0x28]), "bad_utf8");
  assert.equal(code([0xa2, 0x61, 0x61, 0x01, 0x61, 0x61, 0x02]), "duplicate_key");
  assert.equal(code([0xa2, 0x01, 0x00, 0x01, 0x00]), "duplicate_key");
  assert.equal(code([0xa1, 0x01, 0xa2, 0x02, 0x00, 0x02, 0x00]), "duplicate_key");
  assert.equal(code([0xa2, 0x01, 0x00, 0x18, 0x01, 0x00]), "duplicate_key");
  assert.equal(code([0xa2, 0x61, 0x61, 0x00, 0x78, 0x01, 0x61, 0x00]), "duplicate_key");
  assert.equal(code([0xa2, 0x01, 0x00, 0x19, 0x00, 0x01, 0x00]), "duplicate_key");
});

test("encoder refuses what the profile rejects", () => {
  assert.throws(() => c.encode("a".repeat(4097)), { code: "text_too_long" });
  assert.throws(() => c.encode([[[[[1]]]]]), { code: "too_deep" });
  assert.throws(() => c.encode(new Array(257).fill(0)), { code: "too_many_items" });
});
