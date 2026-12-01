// Regression test: the codec test once opened Chrome only with
// `?codec=h264` and `?codec=vp9`, so nothing showed that Chrome with no override gets H.264. `CODEC_CASES` now runs
// Chrome's default first; `mismatch` is the test's verdict over one case.
import assert from "node:assert/strict";
import { test } from "node:test";
import { CODEC_CASES, WINDOWS_CODEC_CASES, codecCases, mismatch } from "./codec.ts";

test("the cases are Chrome default h264, Firefox default vp9, then Chrome's two overrides, in that order", () => {
  assert.deepEqual(CODEC_CASES, [
    ["chrome", "", "h264"], ["firefox", "", "vp9"], ["chrome", "?codec=h264", "h264"], ["chrome", "?codec=vp9", "vp9"],
  ]);
});

// The Windows preview is H.264 only, so a Windows host runs Chrome's H.264 cases alone.
test("a Windows host's cases are Chrome's default and ?codec=h264, both h264; Linux keeps all four", () => {
  assert.deepEqual(WINDOWS_CODEC_CASES, [["chrome", "", "h264"], ["chrome", "?codec=h264", "h264"]]);
  assert.equal(codecCases("windows"), WINDOWS_CODEC_CASES);
  assert.equal(codecCases("linux"), CODEC_CASES);
  assert.ok(WINDOWS_CODEC_CASES.every(([, query, want]) => want === "h264" && !query.includes("vp9")));
});

test("mismatch is empty when the negotiated codec is the wanted one", () => {
  assert.equal(mismatch("chrome", "", "h264", "h264"), "");
  assert.equal(mismatch("chrome", "?codec=vp9", "vp9", "vp9"), "");
});

test("mismatch names the browser, query, negotiated and wanted codecs", () => {
  assert.equal(mismatch("chrome", "", "h264", "vp9"), "chrome: negotiated vp9, wanted h264");
  assert.equal(mismatch("chrome", "?codec=h264", "h264", "vp9"), "chrome?codec=h264: negotiated vp9, wanted h264");
  assert.equal(mismatch("firefox", "", "vp9", undefined), "firefox: negotiated undefined, wanted vp9");
});
