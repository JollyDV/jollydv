// Pure verdict for the resize test. `now` is the picture's size, the first canvas
// in #app, which the page sets from each decoded frame; `want` is the viewport in device pixels. The server rounds
// to even, so 2 px off on either axis still matches. A size equal to `before` (the one recorded before the
// viewport change) is no resize; `before` is null for the mount's own resize.
export interface Size {
  width: number;
  height: number;
}

export const SLACK = 2;

export function resized(before: Size | null, now: Size | null, want: Size): boolean {
  if (!now) return false;
  if (Math.abs(now.width - want.width) > SLACK || Math.abs(now.height - want.height) > SLACK) return false;
  return !before || now.width !== before.width || now.height !== before.height;
}
