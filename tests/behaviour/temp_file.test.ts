import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname } from "node:path";
import { test } from "node:test";
import { withTempFile } from "./temp_file.ts";

test("during fn the file exists under the temp directory with that name and bytes", async () => {
  const bytes = Buffer.from([1, 2, 3, 250]);
  await withTempFile("x-2.bin", bytes, async (p) => {
    assert.equal(basename(p), "x-2.bin");
    assert.ok(dirname(dirname(p)) === tmpdir());
    assert.deepEqual(readFileSync(p), bytes);
  });
});

test("after fn the directory is gone, and fn's result is returned", async () => {
  let path = "";
  const r = await withTempFile("a.bin", Buffer.from("a"), (p) => { path = p; return 7; });
  assert.equal(r, 7);
  assert.equal(existsSync(dirname(path)), false);
});

test("the directory is gone when fn throws, and the error passes through", async () => {
  let path = "";
  const err = new Error("boom");
  await assert.rejects(withTempFile("a.bin", Buffer.from("a"), async (p) => { path = p; throw err; }), err);
  assert.equal(existsSync(dirname(path)), false);
});

test("the file is still there while an async fn awaits (the page reads it lazily)", async () => {
  await withTempFile("late.bin", Buffer.from("late"), async (p) => {
    await new Promise((r) => setTimeout(r, 20));
    assert.ok(existsSync(p));
  });
});
