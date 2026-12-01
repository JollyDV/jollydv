// Page-load pacing: jdvd allows 240 TLS handshakes a minute per source (60 in
// earlier builds), and a page load opens up to about 6 connections. At most 6 loads fall in any 60 s
// (6 x 6 = 36), which stays under the old 60 too, so the suite also passes against an earlier build.
const LOADS = 6;
const WINDOW_MS = 60_000;

/** The ms to wait at `now` before another page load, given the times of the earlier loads; `scale` shrinks the 60 s. */
export function pace(loads: readonly number[], now: number, scale = 1): number {
  const window = WINDOW_MS * scale;
  const recent = loads.filter((t) => t > now - window).sort((a, b) => a - b);
  if (recent.length < LOADS) return 0;
  return Math.max(0, recent[recent.length - LOADS] + window - now);
}
