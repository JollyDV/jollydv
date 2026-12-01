// Toolbar geometry and the saved corner, no DOM.
export type Corner = "top-left" | "top-right" | "bottom-left" | "bottom-right";

export const INSET = 8;
export const HANDLE = 32;
export const DRAG_PX = 5;

const STORAGE_KEY = "jdv.toolbar.corner";
const CORNERS: readonly string[] = ["top-left", "top-right", "bottom-left", "bottom-right"];

export const isDrag = (dx: number, dy: number): boolean => Math.abs(dx) >= DRAG_PX || Math.abs(dy) >= DRAG_PX;

const clamp = (v: number, lo: number, hi: number): number => Math.min(Math.max(v, lo), hi);

export const nearestCorner = (x: number, y: number, w: number, h: number): Corner => {
  const cx = clamp(x, 0, w);
  const cy = clamp(y, 0, h);
  const v = cy < h / 2 ? "top" : "bottom";
  const hz = cx < w / 2 ? "left" : "right";
  return `${v}-${hz}` as Corner;
};

/** The handle's top-left for a pointer at (x, y): on the nearest edge, INSET in, centred and clamped along it. */
export const edgePoint = (x: number, y: number, w: number, h: number): { x: number; y: number } => {
  const cx = clamp(x, 0, w);
  const cy = clamp(y, 0, h);
  const along = (p: number, size: number): number => Math.max(INSET, Math.min(p - HANDLE / 2, size - INSET - HANDLE));
  const dists: [string, number][] = [
    ["bottom", h - cy],
    ["right", w - cx],
    ["top", cy],
    ["left", cx],
  ];
  let best = dists[0]!;
  for (const d of dists) if (d[1] < best[1]) best = d;
  switch (best[0]) {
    case "bottom":
      return { x: along(cx, w), y: Math.max(INSET, h - INSET - HANDLE) };
    case "right":
      return { x: Math.max(INSET, w - INSET - HANDLE), y: along(cy, h) };
    case "top":
      return { x: along(cx, w), y: INSET };
    default:
      return { x: INSET, y: along(cy, h) };
  }
};

export const loadCorner = (get: () => Storage): Corner => {
  try {
    const v = get().getItem(STORAGE_KEY);
    return v !== null && CORNERS.includes(v) ? (v as Corner) : "bottom-right";
  } catch {
    return "bottom-right";
  }
};

export const saveCorner = (get: () => Storage, c: Corner): void => {
  try {
    get().setItem(STORAGE_KEY, c);
  } catch {
    // ignored: the corner is just not remembered
  }
};
