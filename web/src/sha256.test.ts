import { test } from "node:test";
import assert from "node:assert/strict";
import { randomBytes, randomInt } from "node:crypto";
import { Sha256 } from "./sha256.ts";

const hex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
const enc = (s: string) => new TextEncoder().encode(s);

test("NIST empty", () => {
  assert.equal(hex(new Sha256().digest()), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
});

test("NIST abc", () => {
  const h = new Sha256();
  h.update(enc("abc"));
  assert.equal(hex(h.digest()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
});

test("NIST two-block message", () => {
  const h = new Sha256();
  h.update(enc("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"));
  assert.equal(hex(h.digest()), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
});

test("NIST one million a", () => {
  const h = new Sha256();
  const chunk = enc("a".repeat(1000));
  for (let i = 0; i < 1000; i++) h.update(chunk);
  assert.equal(hex(h.digest()), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
});

test("random inputs split at random points match crypto.subtle", async () => {
  for (let i = 0; i < 200; i++) {
    const data = new Uint8Array(randomBytes(randomInt(0, 600)));
    const h = new Sha256();
    let pos = 0;
    while (pos < data.length) {
      const n = randomInt(0, Math.min(150, data.length - pos) + 1);
      h.update(data.subarray(pos, pos + n));
      pos += n;
    }
    const want = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
    assert.equal(hex(h.digest()), hex(want));
  }
});
