// The About button and its panel: JDV's notice and the links to the source and the licence texts
// that jdvd serves. Not mounted yet. Styles go through `el.style` only
// (csp.test.ts).

/** The notice's lines 1 to 3, word for word as in jdvd's fallback and the licences file: change all three together. */
const NOTICE = [
  "JollyDV",
  "Copyright (C) 2026 the JollyDV authors",
  "JollyDV comes with ABSOLUTELY NO WARRANTY. It is free software: you may share and change it under the Apache "
    + "License, Version 2.0.",
] as const;

/** The notice's line 4 in the page, as two links: both paths are jdvd's own. */
const LINKS = [["Source code", "/source"], ["Licences", "/licenses"]] as const;

export interface About {
  button: HTMLButtonElement;
  panel: HTMLDivElement;
  /** True for the button, the panel and everything in the panel. */
  contains(node: Node | null): boolean;
}

// A page can hold two (the sign-in card's and the toolbar's): each panel needs its own id for `aria-controls`.
let made = 0;

export function createAbout(doc: Pick<Document, "createElement">): About {
  const panel = doc.createElement("div");
  panel.id = `jdv-about-${++made}`;
  panel.className = "jdv-about";
  panel.setAttribute("role", "dialog");
  panel.setAttribute("aria-label", "About JollyDV");
  // Focusable by script and by a click on its text, never by Tab: focus stays inside while it is open, so Escape
  // reaches the listener below.
  panel.tabIndex = -1;
  panel.hidden = true;
  Object.assign(panel.style, {
    position: "fixed", zIndex: "11", top: "50%", left: "50%", transform: "translate(-50%, -50%)",
    width: "calc(100% - 32px)", maxWidth: "32em", maxHeight: "calc(100% - 32px)", overflow: "auto",
    boxSizing: "border-box", padding: "8px 24px 16px", border: "1px solid #6b7280", borderRadius: "8px",
    background: "#fff", color: "#111827", cursor: "default",
  });

  for (const line of NOTICE) {
    const p = doc.createElement("p");
    p.textContent = line;
    panel.append(p);
  }
  const links = doc.createElement("p");
  for (const [text, href] of LINKS) {
    const a = doc.createElement("a");
    a.textContent = text;
    a.href = href;
    a.target = "_blank";
    a.rel = "noopener";
    a.style.marginRight = "16px";
    links.append(a);
  }
  const close = doc.createElement("button");
  close.type = "button";
  close.textContent = "Close";
  panel.append(links, close);

  const button = doc.createElement("button");
  button.type = "button";
  button.textContent = "About";
  button.setAttribute("aria-expanded", "false");
  button.setAttribute("aria-controls", panel.id);

  // The state lives here: `hidden` reads back as more than a boolean in the DOM's types.
  let open = false;
  // Opening moves focus into the panel (shown first: a hidden element takes no focus), so Escape, which goes to
  // the focused element, reaches the panel. Closing gives focus back to the About button.
  const set = (now: boolean) => {
    open = now;
    panel.hidden = !open;
    button.setAttribute("aria-expanded", String(open));
    (open ? panel : button).focus();
  };

  button.addEventListener("click", () => set(!open));
  close.addEventListener("click", () => set(false));
  panel.addEventListener("keydown", (e) => {
    if (e.key === "Escape") set(false);
  });

  return {
    button,
    panel,
    contains: (node) => button.contains(node) || panel.contains(node),
  };
}
