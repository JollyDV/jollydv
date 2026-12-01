// The codec test's cases and verdict: each
// case is a browser, the query its page opens with and the codec it must negotiate. Chrome with no override runs
// first: it is the default case, and a host whose OpenH264 didn't load would give it VP9.
export type Kind = "chrome" | "firefox";

export const CODEC_CASES: readonly (readonly [Kind, string, string])[] = [
  ["chrome", "", "h264"], ["firefox", "", "vp9"], ["chrome", "?codec=h264", "h264"], ["chrome", "?codec=vp9", "vp9"],
];

/** A Windows host's cases: Chrome's, without the VP9 override. The Windows preview is H.264 only, so its agent
 * offers no VP9: `?codec=vp9` gets a welcome choosing VP9 and is then refused `unsupported` at the attach (a
 * planned change moves that to the handshake). */
export const WINDOWS_CODEC_CASES: readonly (readonly [Kind, string, string])[] =
  CODEC_CASES.filter(([kind, , want]) => kind === "chrome" && want !== "vp9");

/** `--host`'s cases: `WINDOWS_CODEC_CASES` for `windows`, else `CODEC_CASES`. */
export const codecCases = (host: string) => (host === "windows" ? WINDOWS_CODEC_CASES : CODEC_CASES);

/** "" when `got` is `want`, else "<kind><query>: negotiated <got>, wanted <want>". */
export const mismatch = (kind: Kind, query: string, want: string, got: string | undefined): string =>
  got === want ? "" : `${kind}${query}: negotiated ${got}, wanted ${want}`;
