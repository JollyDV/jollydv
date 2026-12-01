// Pure verdict for the reconnect test. Samples are `window.__jdv` snapshots taken in
// order from before the link cut. It passes only when the session left `active` and later came back with stats
// that differ from the last pre-cut ones: being active before the cut proves nothing.
export interface Sample {
  state: string;
  stats: string;
}

export function recovered(samples: Sample[]): boolean {
  const first = samples.findIndex((s) => s.state === "active");
  if (first < 0) return false;
  const before = samples[first].stats;
  const drop = samples.findIndex((s, i) => i > first && s.state !== "active");
  if (drop < 0) return false;
  return samples.slice(drop).some((s) => s.state === "active" && s.stats !== before);
}
