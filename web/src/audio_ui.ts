// The Sound control. One toolbar button whose pressed state is the
// preference in `localStorage` `jdv.sound`. Text is set with `textContent`, styles through `el.style` (CSP).
import { audioRequestMessage } from "./proto.ts";

export interface SoundEl {
  textContent: string | null;
  type: string;
  className: string;
  title: string;
  disabled: boolean;
  style: object; // the control sets no style; an HTMLButtonElement fits
  setAttribute(name: string, value: string): void;
  addEventListener(t: string, f: () => void): void;
}
export interface SoundDoc<E extends SoundEl = SoundEl> { createElement(tag: string): E }
export interface SoundPrefs { getItem(k: string): string | null; setItem(k: string, v: string): void }
/** The slice of the player (audio.ts) the control uses. */
export interface SoundPlayer {
  unlock(): void;
  stop(): void;
  running(): boolean;
  onRunning(cb: (running: boolean) => void): void;
}
export interface SoundOptions {
  prefs: SoundPrefs;
  player: SoundPlayer;
  /** Sends one framed control message. */
  send: (msg: Uint8Array) => void;
  /** `welcome` carried `audio` and the browser can play it. */
  offered: boolean;
}

const KEY = "jdv.sound";

export function createSound<E extends SoundEl>(doc: SoundDoc<E>, o: SoundOptions) {
  const el = doc.createElement("button");
  el.type = "button";
  el.className = "jdv-sound";
  el.textContent = "Sound";
  el.setAttribute("aria-label", "Sound");
  el.disabled = !o.offered;

  // `on` when absent or unreadable.
  let pref = true;
  try { pref = o.prefs.getItem(KEY) !== "off"; } catch { /* unreadable reads as on */ }
  let state: string | undefined;
  // What the server was last asked: audio is off at every attach.
  let sent = false;

  const title = () => {
    if (!o.offered) return "Sound is off on this host";
    if (!o.player.running()) return "Click to turn sound on";
    if (state === "none") return "This desktop has no sound service";
    if (state === "shed") return "Sound paused on a slow connection";
    return "";
  };
  const update = () => {
    el.setAttribute("aria-pressed", String(pref));
    el.title = title();
    if (!o.offered) return;
    const want = pref && o.player.running();
    if (want === sent) return;
    sent = want;
    if (!want) o.player.stop();
    o.send(audioRequestMessage(want));
  };
  el.addEventListener("click", () => {
    if (!o.offered) return;
    pref = !pref;
    try { o.prefs.setItem(KEY, pref ? "on" : "off"); } catch { /* not stored */ }
    if (pref) o.player.unlock();
    update();
  });
  o.player.onRunning(update);
  update();

  return {
    el,
    /** `stats.audio`: the host's audio state. */
    onStats(audio: string | undefined): void {
      state = audio;
      update();
    },
    /** A new attach: the server's audio is off again, so ask again. */
    onAttach(): void {
      sent = false;
      update();
    },
    /** A user gesture: unlock the context when sound is wanted. */
    gesture(): void {
      if (o.offered && pref) o.player.unlock();
    },
  };
}
