// Screens and their addresses. Each screen has a path that survives reload (reload needs
// a new sign-in, after which the address is honoured). The ontology screen keeps the
// reviewed branch in `?branch=`.

import { signal, UrlScheme } from "nsh";
import type { IconName } from "../ui/Icon";
import { LOCAL_MODS_AVAILABLE } from "../mods/build";

/** `settings` is the admin settings (Models, spec 0038): reached from the account menu, not the sidebar list. */
export type Screen = "ask" | "interview" | "vault" | "questions" | "conflicts" | "ontology" | "ledger" | "memory" | "settings";

export const SCREENS: { id: Exclude<Screen, "settings">; label: string; icon: IconName }[] = [
  { id: "ask", label: "Ask", icon: "chat" },
  { id: "interview", label: "Interviews", icon: "person" },
  { id: "vault", label: "Vault", icon: "folder" },
  { id: "conflicts", label: "Conflicts", icon: "scale" },
  { id: "questions", label: "Open questions", icon: "help" },
  { id: "ontology", label: "Ontology", icon: "branch" },
  { id: "ledger", label: "Ledger", icon: "book" },
  { id: "memory", label: "Memory", icon: "bookmark" },
];

export interface Location {
  screen: Screen;
  branch: string | null;
  /** The server thread open on the Ask screen: its address is `/t/<id>`. */
  thread?: string | null;
  /**
   * The document open in the panel beside the chat (spec 0212): `/t/<thread>?doc=<id>` (or `/ask?doc=<id>` before the
   * thread exists). `/ask/<thread>?doc=<id>` is read as the same address.
   */
  doc?: string | null;
  /**
   * The side chat open beside (or, on a phone, over) the thread (spec 0232): `/t/<thread>?side=<id>`. It takes the
   * document panel's place, so an address names one or the other.
   */
  side?: string | null;
  /** The file open on the Vault screen: its address is `/vault/<id>`. */
  item?: string | null;
  /**
   * Where a video opens (spec 0214): `/vault/<id>?t=<seconds>`, from an answer that cites a moment of it. The player
   * takes it once, seeks there when the video's length is known, and clears it, so a reload does not jump again.
   */
  at?: number | null;
  /** Settings has two parts (spec 0101): the admin's model and organisation settings, and everyone's Customise. */
  section?: "models" | "customise" | "mods" | "members" | null;
}

/**
 * The Files screen's filters as a query (`q=budget&type=pdf`), set by `state/vault.ts`. The Files address is
 * `/vault[/<file>][?<filters>]`: opening or closing a file keeps the list's filters in the address, so back,
 * forward, a reload and a shared link all say both which list and which file (spec 0195).
 */
let vaultQuery: () => string = () => "";

export function setVaultQuery(fn: () => string): void {
  vaultQuery = fn;
}

export function pathFor(loc: Location): string {
  if (loc.screen === "ask") {
    const doc = loc.doc ? `?doc=${encodeURIComponent(loc.doc)}` : "";
    if (loc.thread) {
      const side = loc.side ? `side=${encodeURIComponent(loc.side)}` : "";
      return `/t/${encodeURIComponent(loc.thread)}${doc}${side === "" ? "" : `${doc === "" ? "?" : "&"}${side}`}`;
    }
    if (doc !== "") return `/ask${doc}`;
  }
  if (loc.screen === "vault") {
    const t = loc.item && loc.at != null ? `t=${Math.max(0, Math.floor(loc.at))}` : "";
    const qs = [vaultQuery(), t].filter((x) => x !== "").join("&");
    return `/vault${loc.item ? `/${encodeURIComponent(loc.item)}` : ""}${qs === "" ? "" : `?${qs}`}`;
  }
  if (loc.screen === "settings") return loc.section === "customise" ? "/settings/customise" : loc.section === "members" ? "/settings/members" : loc.section === "mods" && LOCAL_MODS_AVAILABLE ? "/settings/mods" : "/settings/models";
  const base = `/${loc.screen}`;
  return loc.branch ? `${base}?branch=${encodeURIComponent(loc.branch)}` : base;
}

/** One value of a query (`doc=f-1`), decoded; null when it is missing, empty or not decodable. */
function queryValue(query: string, key: string): string | null {
  for (const pair of query.split("&")) {
    const eq = pair.indexOf("=");
    if (eq > 0 && pair.slice(0, eq) === key) {
      try {
        const v = decodeURIComponent(pair.slice(eq + 1)).trim();
        return v === "" ? null : v;
      } catch (_) {
        return null;
      }
    }
  }
  return null;
}

/** A whole number of seconds (`t=760`); null when it is missing or not one. */
function seconds(v: string | null): number | null {
  if (v === null || !/^\d{1,6}$/.test(v)) return null;
  return Number(v);
}

/** Parses a full URL or a path. Unknown paths go to Ask. */
export function parseLocation(url: string | null): Location {
  let rest = (url ?? "/").replace(/^[a-z][a-z0-9+.-]*:\/\/[^/]*/i, "").replace(/#.*$/, "");
  const q = rest.indexOf("?");
  const query = q < 0 ? "" : rest.slice(q + 1);
  if (q >= 0) rest = rest.slice(0, q);
  const parts = rest.replace(/^\/+/, "").split("/");
  const name = parts[0];
  const doc = name === "t" || name === "ask" ? queryValue(query, "doc") : null;
  if ((name === "t" || name === "ask") && parts[1]) {
    let id: string | null = null;
    try {
      id = decodeURIComponent(parts[1]);
    } catch (_) {
      id = null;
    }
    if (id) return { screen: "ask", branch: null, thread: id, doc, side: queryValue(query, "side") };
  }
  if (name === "ask" && doc) return { screen: "ask", branch: null, thread: null, doc };
  if (name === "vault" && parts[1]) {
    let id: string | null = null;
    try {
      id = decodeURIComponent(parts[1]);
    } catch (_) {
      id = null;
    }
    if (id) return { screen: "vault", branch: null, thread: null, item: id, at: seconds(queryValue(query, "t")) };
  }
  const screen: Screen = name === "settings" ? "settings" : (SCREENS.find((s) => s.id === name)?.id ?? "ask");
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
  const section = screen === "settings" ? (parts[1] === "customise" ? "customise" : parts[1] === "members" ? "members" : parts[1] === "mods" && LOCAL_MODS_AVAILABLE ? "mods" : "models") : null;
  return { screen, branch, thread: null, item: null, section };
}

export const location = signal<Location>(parseLocation(UrlScheme.url()));

/** Moves to a screen, adding a browser history entry. */
export function go(next: Location): void {
  location.set(next);
  UrlScheme.setUrl(pathFor(next), { history: "push" });
}

/** Changes only the query of the current entry (the reviewed branch). */
export function setBranch(branch: string | null): void {
  const next = { screen: location().screen, branch, thread: location().thread ?? null };
  location.set(next);
  UrlScheme.setUrl(pathFor(next), { history: "replace" });
}

// The browser's back and forward buttons, and a typed address, move the app's address.
UrlScheme.on("change", ({ url }) => {
  location.set(parseLocation(url));
});

/** Swaps the address without adding a history entry (a thread was just created). */
export function replace(next: Location): void {
  location.set(next);
  UrlScheme.setUrl(pathFor(next), { history: "replace" });
}
