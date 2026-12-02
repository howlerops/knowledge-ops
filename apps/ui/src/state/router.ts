// Screens and their addresses. Each screen has a path that survives reload (reload needs
// a new sign-in, after which the address is honoured). The ontology screen keeps the
// reviewed branch in `?branch=`.

import { signal, UrlScheme } from "nsh";
import type { IconName } from "../ui/Icon";

export type Screen = "ask" | "interview" | "questions" | "conflicts" | "ontology" | "ledger";

export const SCREENS: { id: Screen; label: string; icon: IconName }[] = [
  { id: "ask", label: "Ask", icon: "chat" },
  { id: "interview", label: "Interviews", icon: "person" },
  { id: "conflicts", label: "Conflicts", icon: "scale" },
  { id: "questions", label: "Open questions", icon: "help" },
  { id: "ontology", label: "Ontology", icon: "branch" },
  { id: "ledger", label: "Ledger", icon: "book" },
];

export interface Location {
  screen: Screen;
  branch: string | null;
}

export function pathFor(loc: Location): string {
  const base = `/${loc.screen}`;
  return loc.branch ? `${base}?branch=${encodeURIComponent(loc.branch)}` : base;
}

/** Parses a full URL or a path. Unknown paths go to Ask. */
export function parseLocation(url: string | null): Location {
  let rest = (url ?? "/").replace(/^[a-z][a-z0-9+.-]*:\/\/[^/]*/i, "").replace(/#.*$/, "");
  const q = rest.indexOf("?");
  const query = q < 0 ? "" : rest.slice(q + 1);
  if (q >= 0) rest = rest.slice(0, q);
  const name = rest.replace(/^\/+/, "").split("/")[0];
  const screen = SCREENS.find((s) => s.id === name)?.id ?? "ask";
  let branch: string | null = null;
  for (const pair of query.split("&")) {
    const eq = pair.indexOf("=");
    if (eq > 0 && pair.slice(0, eq) === "branch") {
      try {
        branch = decodeURIComponent(pair.slice(eq + 1));
      } catch (_) {
        branch = null;
      }
    }
  }
  return { screen, branch };
}

export const location = signal<Location>(parseLocation(UrlScheme.url()));

/** Moves to a screen, adding a browser history entry. */
export function go(next: Location): void {
  location.set(next);
  UrlScheme.setUrl(pathFor(next), { history: "push" });
}

/** Changes only the query of the current entry (the reviewed branch). */
export function setBranch(branch: string | null): void {
  const next = { screen: location().screen, branch };
  location.set(next);
  UrlScheme.setUrl(pathFor(next), { history: "replace" });
}

// The browser's back and forward buttons, and a typed address, move the app's address.
UrlScheme.on("change", ({ url }) => {
  location.set(parseLocation(url));
});
