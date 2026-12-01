// The transport test's verdicts on recorded hook samples, and its `tc` lines.
import assert from "node:assert/strict";
import { test } from "node:test";
import { BLOCKED_MS, blockedVerdict, dropUdp, undropUdp, verdict, withTransport } from "./transport.ts";

const hook = (transport: string, frames = 5, notice = "") =>
  ({ state: "active", stats: {}, frames, transport, notice });

test("verdict passes the right transport with frames", () => {
  assert.equal(verdict(hook("webtransport"), "webtransport"), null);
  assert.equal(verdict(hook("websocket"), "websocket"), null);
});

test("verdict names the wrong transport, and a missing hook", () => {
  assert.equal(verdict(hook("websocket"), "webtransport"), "transport websocket, wanted webtransport");
  assert.equal(verdict(hook("webtransport"), "websocket"), "transport webtransport, wanted websocket");
  assert.equal(verdict(null, "websocket"), "no hook");
});

test("verdict fails the right transport with no frame painted", () => {
  assert.equal(verdict(hook("webtransport", 0), "webtransport"), "no frame painted");
});

test("blockedVerdict passes WebSocket with frames in time and no notice", () => {
  assert.equal(blockedVerdict(hook("websocket"), BLOCKED_MS), null);
});

test("blockedVerdict fails late frames, a notice and WebTransport", () => {
  assert.match(blockedVerdict(hook("websocket"), BLOCKED_MS + 1)!, /^first frame after/);
  assert.match(blockedVerdict(hook("websocket", 5, "x"), 1000)!, /^notice/);
  assert.match(blockedVerdict(hook("webtransport"), 1000)!, /wanted websocket/);
  assert.equal(blockedVerdict(hook("websocket", 0), 1000), "no frame painted");
});

test("tc lines drop outgoing UDP to 8443 and remove the qdisc", () => {
  const [add, filter] = dropUdp("eth9");
  assert.deepEqual(add, ["qdisc", "add", "dev", "eth9", "root", "handle", "1:", "prio"]);
  assert.ok(filter.join(" ").endsWith("match ip protocol 17 0xff match ip dport 8443 0xffff action drop"));
  assert.deepEqual(undropUdp("eth9"), [["qdisc", "del", "dev", "eth9", "root"]]);
});

test("withTransport pins ws unless asked otherwise", () => {
  assert.equal(withTransport("", true), "?transport=ws");
  assert.equal(withTransport("?codec=vp9", true), "?codec=vp9&transport=ws");
  assert.equal(withTransport("", false), "");
  assert.equal(withTransport("?transport=wt", true), "?transport=wt");
});
