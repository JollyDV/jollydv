// The `transport` test's verdicts and `tc` command lines.
import { painted, type Hook } from "./frames.ts";

export type THook = Hook & { transport?: string; notice?: string };
/** The suite's sign-in limit (firstFrame's default) and the 3 s a WebTransport attempt gets before the page falls
 *  back to WebSocket: the blocked-UDP page's whole budget. */
export const SIGN_IN_MS = 30_000;
export const BLOCKED_MS = SIGN_IN_MS + 3_000;
export const WT_PORT = 8443;

/** `null` when the hook shows `want` and painted frames, else the first line of what is wrong. */
export function verdict(j: THook | null | undefined, want: "webtransport" | "websocket"): string | null {
  if (!j) return "no hook";
  if (j.transport !== want) return `transport ${j.transport ?? "unreported"}, wanted ${want}`;
  return painted(j) ? null : "no frame painted";
}

/** The UDP-blocked page: WebSocket, frames within BLOCKED_MS of the load, and no notice. */
export function blockedVerdict(j: THook | null | undefined, elapsedMs: number): string | null {
  const bad = verdict(j, "websocket");
  if (bad) return bad;
  if (elapsedMs > BLOCKED_MS) return `first frame after ${elapsedMs} ms, limit ${BLOCKED_MS} ms`;
  return j?.notice ? `notice "${j.notice}"` : null;
}

/** `tc` arguments (after `sudo -n tc`) that drop outgoing UDP to the WebTransport port on `dev`. */
export const dropUdp = (dev: string): string[][] => [
  ["qdisc", "add", "dev", dev, "root", "handle", "1:", "prio"],
  ["filter", "add", "dev", dev, "parent", "1:", "protocol", "ip", "u32", "match", "ip", "protocol", "17", "0xff",
    "match", "ip", "dport", String(WT_PORT), "0xffff", "action", "drop"],
];
export const undropUdp = (dev: string): string[][] => [["qdisc", "del", "dev", dev, "root"]];

/** The query for a page: `transport=ws` is added unless `query` names a transport or `pin` is false. */
export function withTransport(query: string, pin: boolean): string {
  if (!pin || /[?&]transport=/.test(query)) return query;
  return query + (query.includes("?") ? "&" : "?") + "transport=ws";
}
