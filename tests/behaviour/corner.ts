// Pure verdict for the toolbar corner. `box` is the toolbar's bounding
// box in CSS px (as Playwright's boundingBox gives it), `view` the window size. The corner is the one whose two
// edges are each `inset` ± `tol` px from the box's matching edges; null when no corner fits.
export interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface View {
  width: number;
  height: number;
}

export type Corner = "top-left" | "top-right" | "bottom-left" | "bottom-right";

export function cornerOf(box: Box, view: View, inset = 8, tol = 2): Corner | null {
  const near = (d: number) => Math.abs(d - inset) <= tol;
  const left = near(box.x);
  const right = near(view.width - (box.x + box.width));
  const top = near(box.y);
  const bottom = near(view.height - (box.y + box.height));
  if (top && left) return "top-left";
  if (top && right) return "top-right";
  if (bottom && left) return "bottom-left";
  if (bottom && right) return "bottom-right";
  return null;
}
