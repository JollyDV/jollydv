// Which transport the page tries. Pure apart from the injected `fetch`; main.ts wires it into the reconnect step.

/** From the `WebTransport` constructor to `auth_ok`. */
export const WT_BUDGET_MS = 3000;
/** How long `GET /transports` may take before the page uses WebSocket. */
export const TRANSPORTS_TIMEOUT_MS = 2000;

const MAX_BODY = 1024;
const MAX_HASHES = 2;
const HASH_RE = /^[A-Za-z0-9_-]{43}$/;

/** `/transports`' body (protocol §3.1): `null` when jdvd's listener is off. */
export type Transports = { webtransport: null | { cert_sha256: string[] } };
export type Choice = "ws" | "wt" | "wt-only";
export type Fetch = (url: string, init?: RequestInit) => Promise<Response>;

export interface ChoiceInput {
  /** `location.search`. */
  search: string;
  /** Whether the browser defines `WebTransport`. */
  hasWebTransport: boolean;
  /** `navigator.vendor`. */
  vendor: string;
  /** What `fetchTransports` returned (`null`: no usable answer). */
  advertised: Transports | null;
  /** A WebTransport attempt has failed since the page loaded. */
  failed: boolean;
}

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** `/transports`' body, or `null` for anything but protocol §3.1's two shapes in at most 1 KiB. */
export function parseTransports(text: string): Transports | null {
  if (text.length > MAX_BODY || new TextEncoder().encode(text).length > MAX_BODY) return null;
  let v: unknown;
  try { v = JSON.parse(text); } catch { return null; }
  if (!isObject(v) || !("webtransport" in v)) return null;
  const wt = v.webtransport;
  if (wt === null) return { webtransport: null };
  if (!isObject(wt)) return null;
  const hashes = wt.cert_sha256;
  if (!Array.isArray(hashes) || hashes.length > MAX_HASHES) return null;
  if (!hashes.every((h) => typeof h === "string" && HASH_RE.test(h))) return null;
  return { webtransport: { cert_sha256: [...hashes] } };
}

/** `GET <origin>/transports`, uncached; `null` on any failure or after `timeoutMs`. */
export async function fetchTransports(
  fetch: Fetch, origin: string, timeoutMs = TRANSPORTS_TIMEOUT_MS,
): Promise<Transports | null> {
  const ctl = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;
  // The timer settles the race even if `fetch` or the body read ignores the abort.
  const timeout = new Promise<null>((resolve) => {
    timer = setTimeout(() => { ctl.abort(); resolve(null); }, timeoutMs);
  });
  const get = (async () => {
    const res = await fetch(`${origin}/transports`, { cache: "no-store", signal: ctl.signal });
    return res.ok ? parseTransports(await res.text()) : null;
  })().catch(() => null);
  try {
    return await Promise.race([get, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

/** `?transport=` decides first; else WebTransport only when every condition holds. */
export function choose({ search, hasWebTransport, vendor, advertised, failed }: ChoiceInput): Choice {
  const forced = new URLSearchParams(search).get("transport");
  if (forced === "ws") return "ws";
  if (forced === "wt") return "wt-only";
  if (!hasWebTransport || vendor.startsWith("Apple") || failed) return "ws";
  return advertised?.webtransport ? "wt" : "ws";
}
