// The JollyDV toolbar, collapsed and expanded, dragged and snapped.
// Styles go through `el.style` only (csp.test.ts); the state lives here, not in
// `:hover`.
import {
  edgePoint, HANDLE, INSET, isDrag, loadCorner, nearestCorner, saveCorner, type Corner,
} from "./toolbar_geom.ts";

export const COLLAPSE_MS = 300;

export interface ToolbarOptions {
  /** The last control, farthest from the handle (sign-out). */
  end: HTMLElement;
  /** The window, read on each move and release, so a resize during a drag is followed. */
  view: Pick<Window, "innerWidth" | "innerHeight">;
  /** Returns `localStorage` and may throw (`loadCorner`'s `get`): the corner is read once here and saved on each drop. */
  prefs: () => Storage;
  setTimeout: (fn: () => void, ms: number) => unknown;
}

export interface Toolbar {
  el: HTMLDivElement;
  handle: HTMLButtonElement;
  /** Appends controls in order, before `end`. */
  add(...els: HTMLElement[]): void;
  contains(node: Node | null): boolean;
  /** The corner the toolbar sits in: the saved one on load, the new one after each drop. */
  corner(): Corner;
  /** Calls `fn` with the new corner after each drop. */
  onCorner(fn: (c: Corner) => void): void;
}

/** Anchors, direction and wrap for a corner: the handle sits in the corner, rows grow away from the edge. */
export function place(el: HTMLElement, box: HTMLElement, corner: Corner): void {
  const [v, h] = corner.split("-") as ["top" | "bottom", "left" | "right"];
  const s = el.style;
  s.top = v === "top" ? `${INSET}px` : "";
  s.bottom = v === "bottom" ? `${INSET}px` : "";
  s.left = h === "left" ? `${INSET}px` : "";
  s.right = h === "right" ? `${INSET}px` : "";
  for (const x of [el, box]) {
    x.style.flexDirection = h === "right" ? "row-reverse" : "row";
    x.style.flexWrap = v === "bottom" ? "wrap-reverse" : "wrap";
  }
}

export function createToolbar(doc: Pick<Document, "createElement">, opts: ToolbarOptions): Toolbar {
  const el = doc.createElement("div");
  el.className = "jdv-toolbar";
  el.setAttribute("role", "toolbar");
  el.setAttribute("aria-label", "JollyDV");
  Object.assign(el.style, {
    position: "fixed", zIndex: "10", display: "flex", alignItems: "flex-start", gap: "4px",
    maxWidth: `calc(100vw - ${2 * INSET}px)`, cursor: "default", transition: "opacity 150ms",
  });

  const handle = doc.createElement("button");
  handle.type = "button";
  handle.textContent = "JDV";
  handle.setAttribute("aria-label", "JollyDV toolbar");
  Object.assign(handle.style, {
    width: `${HANDLE}px`, height: `${HANDLE}px`, flex: "none", padding: "0", boxSizing: "border-box",
    cursor: "grab", touchAction: "none",
  });

  // `clip`, not `hidden`: a clip container can't be scrolled, by focus or by script.
  const box = doc.createElement("div");
  Object.assign(box.style, { display: "flex", gap: "4px", overflow: "clip", minWidth: "0" });
  box.append(opts.end);
  el.append(handle, box);
  let current = loadCorner(opts.prefs);
  const listeners: ((c: Corner) => void)[] = [];
  place(el, box, current);

  let pinned = false;
  let focused = false;
  let hovered = false;
  let suppressed = false;
  let leaveGen = 0;
  let focusedEl: HTMLElement | null = null;
  // One press at a time: its pointer, start and last point. `dragged` marks the click that ends a drag.
  let press: { id: number; x0: number; y0: number; x: number; y: number } | null = null;
  let dragging = false;
  let dragged = false;
  const update = () => {
    const open = (pinned || focused || (hovered && !suppressed)) && !dragging;
    el.style.opacity = open ? "1" : "0.5";
    box.style.width = open ? "" : "0";
    handle.setAttribute("aria-expanded", String(open));
  };

  handle.addEventListener("click", (e) => {
    if (dragged && e.detail > 0) return; // the click that ends a drag; keyboard activation always toggles
    pinned = !pinned;
    update();
  });
  // A pointer click on any control (the handle included) takes focus off it and keeps hover from reopening the
  // toolbar until the pointer leaves. Keyboard activation (`detail` 0) keeps both.
  el.addEventListener("click", (e) => {
    if (e.detail <= 0) return;
    suppressed = true;
    focusedEl?.blur();
    update();
  });
  el.addEventListener("focusin", (e) => {
    focused = true;
    focusedEl = e.target as HTMLElement;
    update();
  });
  el.addEventListener("focusout", (e) => {
    focused = el.contains(e.relatedTarget as Node | null);
    if (!focused) focusedEl = null;
    update();
  });
  el.addEventListener("pointerenter", () => {
    leaveGen++;
    hovered = true;
    update();
  });
  el.addEventListener("pointerleave", () => {
    const gen = ++leaveGen;
    if (suppressed) {
      suppressed = false;
      hovered = false;
      update();
      return;
    }
    opts.setTimeout(() => {
      if (gen !== leaveGen) return;
      hovered = false;
      update();
    }, COLLAPSE_MS);
  });

  const ours = (e: PointerEvent) => press !== null && e.pointerId === press.id;
  // Ends the press. After a drag the toolbar snaps to the corner nearest (x, y), saves it, and stays collapsed as
  // after a pointer click on a control: focus off, hover suppressed until the pointer leaves.
  const finish = (x: number, y: number) => {
    const { id } = press!;
    press = null;
    if (dragging) {
      dragging = false;
      dragged = true;
      const corner = nearestCorner(x, y, opts.view.innerWidth, opts.view.innerHeight);
      place(el, box, corner);
      saveCorner(opts.prefs, corner);
      current = corner;
      handle.style.cursor = "grab";
      suppressed = true;
      focusedEl?.blur();
      update();
      for (const fn of listeners) fn(corner);
    }
    if (handle.hasPointerCapture(id)) handle.releasePointerCapture(id);
  };
  handle.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || press) return;
    handle.setPointerCapture(e.pointerId);
    press = { id: e.pointerId, x0: e.clientX, y0: e.clientY, x: e.clientX, y: e.clientY };
    dragged = false;
  });
  handle.addEventListener("pointermove", (e) => {
    if (!ours(e)) return;
    const p = press!;
    p.x = e.clientX;
    p.y = e.clientY;
    if (!dragging) {
      if (!isDrag(p.x - p.x0, p.y - p.y0)) return;
      dragging = true;
      handle.style.cursor = "grabbing";
      update();
    }
    // Laid out as top-left (handle first, no anchors right or bottom) so `left`/`top` place the handle itself.
    const pt = edgePoint(p.x, p.y, opts.view.innerWidth, opts.view.innerHeight);
    place(el, box, "top-left");
    el.style.left = `${pt.x}px`;
    el.style.top = `${pt.y}px`;
  });
  handle.addEventListener("pointerup", (e) => {
    if (ours(e)) finish(e.clientX, e.clientY);
  });
  // A cancel or a lost capture is a release at the last point; before the threshold it ends the press, no change.
  for (const t of ["pointercancel", "lostpointercapture"] as const) {
    handle.addEventListener(t, (e) => {
      if (ours(e)) finish(press!.x, press!.y);
    });
  }
  update();

  return {
    el,
    handle,
    add: (...els) => opts.end.before(...els),
    contains: (node) => el.contains(node),
    corner: () => current,
    onCorner: (fn) => void listeners.push(fn),
  };
}
