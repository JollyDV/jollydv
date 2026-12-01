// Pure verdict for the supersede test: the first browser's page,
// which reloads to the sign-in card when superseded (so its `window.__jdv` is gone), and the second's
// `window.__jdv` snapshot 2 s later. It passes only when the first shows the card with the notice and the second
// still holds the session (no take-back).
export type Snap = { state: string; notice?: string };
export type Card = { form: boolean; text: string };

export const NOTICE = "This desktop was opened in another browser window";

export const superseded = (first: Card | null | undefined, second: Snap | null | undefined): boolean =>
  first?.form === true && (first.text ?? "").includes(NOTICE) && second?.state === "active";
