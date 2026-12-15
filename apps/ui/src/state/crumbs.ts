// What the desktop header's breadcrumb says: workspace, screen, and the thing open in it
// (a conversation, a file, a branch). Read from the state the screens already keep.

import { computed } from "nsh";
import { detail } from "./vault";
import { location, SCREENS } from "./router";
import { me } from "./session";
import { activeThread } from "./thread";

export interface Crumb {
  label: string;
  /** Where pressing it goes (`null` for the last one: the place you are). */
  screen: "ask" | "interview" | "vault" | "questions" | "conflicts" | "ontology" | "ledger" | "memory" | "settings" | null;
}

export const screenLabel = (id: string, section?: string | null): string => {
  if (id === "settings") return section === "customise" ? "Customise" : section === "members" ? "Members" : section === "mods" ? "Mods" : "Settings";
  return SCREENS.find((s) => s.id === id)?.label ?? "Ask";
};

export const crumbs = computed<Crumb[]>(() => {
  const l = location();
  const out: Crumb[] = [];
  const m = me();
  if (m) out.push({ label: m.tenant.name, screen: "ask" });
  const label = screenLabel(l.screen, l.section);
  let leaf: string | null = null;
  if (l.screen === "ask") {
    const t = activeThread();
    leaf = t && (t.turns.length > 0 || t.id !== null) ? t.title || "New conversation" : null;
  } else if (l.screen === "vault" && l.item) {
    leaf = detail()?.id === l.item ? detail()!.name : "File";
  } else if (l.screen === "ontology" && l.branch) {
    leaf = l.branch;
  }
  out.push({ label, screen: leaf === null ? null : l.screen });
  if (leaf !== null) out.push({ label: leaf, screen: null });
  return out;
});
