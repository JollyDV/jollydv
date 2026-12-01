import { test } from "node:test";
import assert from "node:assert/strict";
import {
  choose, fetchTransports, parseTransports, TRANSPORTS_TIMEOUT_MS, WT_BUDGET_MS,
  type ChoiceInput, type Transports,
} from "./transport_choice.ts";

const HASH = "A".repeat(42) + "_";
const ON: Transports = { webtransport: { cert_sha256: [HASH] } };
const OFF: Transports = { webtransport: null };
const BASE: ChoiceInput = { search: "", hasWebTransport: true, vendor: "Google Inc.", advertised: ON, failed: false };

test("constants", () => {
  assert.equal(WT_BUDGET_MS, 3000);
  assert.equal(TRANSPORTS_TIMEOUT_MS, 2000);
});

test("choose_table", () => {
  const rows: [string, Partial<ChoiceInput>, string][] = [
    ["all hold", {}, "wt"],
    ["empty hash list", { advertised: { webtransport: { cert_sha256: [] } } }, "wt"],
    ["?transport=ws", { search: "?transport=ws" }, "ws"],
    ["?transport=wt", { search: "?transport=wt" }, "wt-only"],
    ["no WebTransport", { hasWebTransport: false }, "ws"],
    ["Safari", { vendor: "Apple Computer, Inc." }, "ws"],
    ["no /transports answer", { advertised: null }, "ws"],
    ["listener off", { advertised: OFF }, "ws"],
    ["failed since load", { failed: true }, "ws"],
    ["other query", { search: "?codec=h264&transport=xx" }, "wt"],
    // The two overrides win over every other input.
    ["ws override, otherwise wt", { search: "?a=1&transport=ws" }, "ws"],
    ["wt override, nothing else holds",
      { search: "?transport=wt", hasWebTransport: false, vendor: "Apple Computer, Inc.", advertised: null, failed: true },
      "wt-only"],
    ["wt override, listener off", { search: "?transport=wt", advertised: OFF }, "wt-only"],
  ];
  for (const [name, over, want] of rows) assert.equal(choose({ ...BASE, ...over }), want, name);
});

test("parse_accepts", () => {
  assert.deepEqual(parseTransports('{"webtransport": null}'), OFF);
  assert.deepEqual(parseTransports(JSON.stringify(ON)), ON);
  const two = { webtransport: { cert_sha256: [HASH, "-".repeat(43)] } };
  assert.deepEqual(parseTransports(JSON.stringify(two)), two);
  assert.deepEqual(parseTransports('{"webtransport":{"cert_sha256":[]}}'), { webtransport: { cert_sha256: [] } });
});

test("parse_rejects", () => {
  const wt = (cert_sha256: unknown) => JSON.stringify({ webtransport: { cert_sha256 } });
  const bad: [string, string][] = [
    ["three hashes", wt([HASH, HASH, HASH])],
    ["42-character hash", wt(["A".repeat(42)])],
    ["44-character hash", wt(["A".repeat(44)])],
    ["padding", wt(["A".repeat(42) + "="])],
    ["standard base64", wt(["A".repeat(42) + "+"])],
    ["not a string", wt([7])],
    ["not an array", wt(HASH)],
    ["2 KiB body", '{"webtransport": null}' + " ".repeat(2048)],
    ["an array", "[]"],
    ["a number", "1"],
    ["null", "null"],
    ["not JSON", "{"],
    ["no webtransport key", "{}"],
    ["webtransport a string", '{"webtransport": "on"}'],
    ["webtransport an array", '{"webtransport": []}'],
    ["no cert_sha256", '{"webtransport": {}}'],
  ];
  for (const [name, body] of bad) assert.equal(parseTransports(body), null, name);
});

test("fetch_asks_for_transports_uncached", async () => {
  const calls: [string, RequestInit | undefined][] = [];
  const f = async (url: string, init?: RequestInit) => {
    calls.push([url, init]);
    return new Response(JSON.stringify(ON), { status: 200 });
  };
  assert.deepEqual(await fetchTransports(f, "https://h:8443"), ON);
  assert.equal(calls.length, 1);
  assert.equal(calls[0][0], "https://h:8443/transports");
  assert.equal(calls[0][1]?.cache, "no-store");
});

test("fetch_failures_are_null", async () => {
  assert.equal(await fetchTransports(async () => { throw new TypeError("net"); }, "https://h"), null);
  assert.equal(await fetchTransports(async () => new Response("{}", { status: 404 }), "https://h"), null);
  assert.equal(await fetchTransports(async () => new Response("nope", { status: 200 }), "https://h"), null);
});

test("fetch_timeout_is_null", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let signal: AbortSignal | undefined;
  // A fetch that never settles and ignores its signal: the timer alone must end the wait.
  const f = (_url: string, init?: RequestInit) => { signal = init?.signal ?? undefined; return new Promise<Response>(() => {}); };
  let done = false;
  const p = fetchTransports(f, "https://h").then((v) => { done = true; return v; });
  t.mock.timers.tick(TRANSPORTS_TIMEOUT_MS - 1);
  await Promise.resolve();
  assert.equal(done, false);
  t.mock.timers.tick(1);
  assert.equal(await p, null);
  assert.equal(signal?.aborted, true);
});

test("off_never_asks_for_webtransport", async () => {
  const f = async () => new Response('{"webtransport": null}', { status: 200 });
  const advertised = await fetchTransports(f, "https://h");
  assert.deepEqual(advertised, OFF);
  assert.equal(choose({ ...BASE, advertised }), "ws");
});
