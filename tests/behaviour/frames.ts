// The suite's first-frame and lossless-tile verdicts over one `window.__jdv`
// snapshot. `frames` and `tiles` are the page's counters: decoded frames painted, lossless tiles drawn.
export type Hook = { state: string; codec?: string; stats?: unknown; frames?: number; tiles?: number };

/** An active session that has reported stats and painted at least one decoded frame. */
export const painted = (j: Hook | null | undefined): boolean =>
  j?.state === "active" && j.stats != null && (j.frames ?? 0) >= 1;

/** At least one lossless tile (the idle refinement) drawn. */
export const tiled = (j: Hook | null | undefined): boolean => (j?.tiles ?? 0) >= 1;
