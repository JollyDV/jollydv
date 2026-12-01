// The Windows console's notices: one overlay element, below reconnect.ts's
// (z-index 9), that says why the picture has stopped or why Ctrl+Alt+Del did nothing. It takes no input and
// holds none back (the agent drops input it cannot deliver); text goes through `textContent` only.
import type { ConsoleState } from "./proto.ts";

export type NoticeDoc = Pick<Document, "createElement" | "addEventListener">;
export interface NoticeTimer { set(fn: () => void, ms: number): unknown; clear(id: unknown): void }

/** How long a wait lasts before the notice covers the picture: a shorter one is a switch in progress.
 *  A draft: the same 2,000 ms as the draft bound on a new desktop's first frame, and checked with it. */
export const WAIT_NOTICE_MS = 2000;

/** One sentence per `capture_state` reason. */
export const REASON_TEXT: Readonly<Record<string, string>> = {
  other_desktop: "The console switched to a desktop that JollyDV cannot capture.",
  access_denied: "Windows denied JollyDV access to the console's screen.",
  unsupported: "Windows reported that the console's screen cannot be captured.",
  session_disconnected: "Windows reported that the console session is disconnected.",
  limit: "Windows has no capture of the screen to spare: other programs are using them.",
};
export const OTHER_DESKTOP_TEXT = "The console is on a desktop JollyDV does not follow.";
/** The attention sequence's refusals, one notice each; `confirmed` and `sent` show nothing. */
export const SAS_TEXT: Readonly<Record<string, string>> = {
  unavailable: "Ctrl+Alt+Del was not sent: this Windows installation has no software attention sequence.",
  policy: "Ctrl+Alt+Del was not sent: this machine's policy does not allow it.",
  no_effect: "Ctrl+Alt+Del was sent, and Windows did not respond.",
};
/** Shown for a paste that is not sent; it names no screen (a locked console reads `default`). */
export const PASTE_TEXT = "Paste is not available on this screen: type the text instead.";

const BASE = "color:#fff;font:1.25rem sans-serif;text-align:center;pointer-events:none;z-index:8;";
const COVER = `${BASE}position:fixed;inset:0;display:flex;align-items:center;justify-content:center;background:#000a`;
const BANNER = `${BASE}position:fixed;top:1rem;left:50%;transform:translateX(-50%);padding:.5rem 1rem;background:#000c`;
const HIDDEN = `${BASE}display:none`;

export interface ConsoleNotices {
  /** Each `console_state` from the session's listener; null when a new connection starts. */
  onState(s: ConsoleState | null): void;
  /** Each frame drawn. */
  onFrame(): void;
  /** A paste was not sent: its sentence shows until the next key, click or `console_state`. */
  pasteBlocked(): void;
}

export function createConsoleNotices(doc: NoticeDoc, parent: Pick<HTMLElement, "append">, timer: NoticeTimer): ConsoleNotices {
  const el = doc.createElement("div");
  el.setAttribute("role", "status");
  el.style.cssText = HIDDEN;
  parent.append(el);
  let st: ConsoleState | null = null;
  let wait: unknown; // the pending WAIT_NOTICE_MS timer
  let cover = ""; // the covering sentence, kept until the first frame after `ok`
  let sas = "";
  const render = () => {
    const text = cover || sas;
    el.textContent = text;
    el.style.cssText = cover ? COVER : sas ? BANNER : HIDDEN;
  };
  const waitText = (s: ConsoleState) => (s.desktop === "other" ? OTHER_DESKTOP_TEXT : REASON_TEXT[s.reason ?? ""] ?? REASON_TEXT.other_desktop!);
  const stopWait = () => {
    if (wait !== undefined) timer.clear(wait);
    wait = undefined;
  };
  // The next key or click ends an attention sequence's notice; the event goes on as it was.
  const dismiss = () => void (sas && ((sas = ""), render()));
  doc.addEventListener("keydown", dismiss, true);
  doc.addEventListener("pointerdown", dismiss, true);
  return {
    onState(s) {
      st = s;
      sas = (s?.sas && SAS_TEXT[s.sas]) || "";
      if (!s) {
        stopWait();
        cover = "";
      } else if (s.capture === "waiting") {
        if (cover) cover = waitText(s);
        else if (wait === undefined) {
          wait = timer.set(() => {
            wait = undefined;
            if (st?.capture === "waiting") (cover = waitText(st)), render();
          }, WAIT_NOTICE_MS);
        }
      } else {
        stopWait(); // a wait that ends sooner shows nothing
        if (s.desktop === "other") cover = OTHER_DESKTOP_TEXT;
      }
      render();
    },
    pasteBlocked() {
      sas = PASTE_TEXT;
      render();
    },
    onFrame() {
      if (cover && st?.capture === "ok" && st.desktop !== "other") (cover = ""), render();
    },
  };
}
