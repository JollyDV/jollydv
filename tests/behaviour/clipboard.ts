// Pure verdict for the clipboard test. `copied` is the remote terminal's
// text, copied back to the local clipboard after two pastes: `old` first, then `fresh`. It passes only when `fresh`
// follows `old`, so a paste of the text written before the latest one fails.
export function pastedInOrder(copied: string, old: string, fresh: string): boolean {
  const i = copied.indexOf(old);
  return i >= 0 && copied.indexOf(fresh, i + old.length) >= 0;
}
