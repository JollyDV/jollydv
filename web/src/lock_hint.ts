// A brief hint at the first pointer locks of a page load: how to reach the toolbar.
// Text through `textContent` only; it takes no input and sits beside the toolbar's handle, not over the desktop.

export type LockHintDoc = Pick<Document, "createElement" | "addEventListener" | "pointerLockElement"> & {
  defaultView?: { innerHeight: number } | null;
};
export interface HintTimer { set(fn: () => void, ms: number): unknown; clear(id: unknown): void }

export const HINT_LOCKS = 3;
export const HINT_MS = 3000;

export function createLockHint(
  doc: LockHintDoc,
  canvas: HTMLElement,
  toolbarEl: HTMLElement,
  timer: HintTimer,
  keyboardLocked: () => boolean,
): void {
  let shown = 0;
  let current: { el: HTMLElement; id: unknown } | undefined;
  const hide = () => {
    if (!current) return;
    timer.clear(current.id);
    current.el.remove();
    current = undefined;
  };
  doc.addEventListener("pointerlockchange", () => {
    if (doc.pointerLockElement !== canvas) return hide();
    if (current || shown >= HINT_LOCKS) return;
    shown++;
    const el = doc.createElement("div");
    el.textContent = `${keyboardLocked() ? "Hold" : "Press"} Esc to reach the toolbar`;
    el.setAttribute("role", "status");
    // Below the toolbar's handle, or above it when the toolbar sits in a bottom corner; the toolbar is fixed, so
    // this anchors to it.
    const low = toolbarEl.getBoundingClientRect().top > (doc.defaultView?.innerHeight ?? Infinity) / 2;
    Object.assign(el.style, {
      position: "absolute", left: "0", [low ? "bottom" : "top"]: "100%", whiteSpace: "nowrap", pointerEvents: "none",
      padding: "2px 6px", background: "rgba(0,0,0,0.7)", color: "#fff", font: "12px sans-serif",
    });
    toolbarEl.append(el);
    current = { el, id: timer.set(hide, HINT_MS) };
  });
}
