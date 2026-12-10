// The command registry and the key bindings (spec 0101).
//
// `keys.json` items bind command ids to chords. The ids are the ones the server knows
// (`crates/api/src/custom/schema.rs`, COMMANDS); every one of them is registered here and does its
// action, so a binding the server accepts is never a dead key. A person's keys replace the shipped
// ones: unbinding `composer.focus` takes "/" away, rebinding it to "mod+k" moves it.

import { effect, keymap, untracked, windowSize } from "nsh";
import { LAYOUT } from "../ui/tokens";
import { closePanel } from "../screens/Evidence";
import { keyIssues, keys } from "./custom";
import { go } from "./router";
import type { Screen } from "./router";
import { can } from "./session";
import { collapsed, drawerOpen, focusRequest } from "./shell";
import { activeThread, evidence, goAsk, newThread, showEvidence } from "./thread";

/** Starts a new question: an empty thread on Ask, the composer focused. */
export function startNewQuestion(): void {
  newThread();
  go({ screen: "ask", branch: null, thread: null });
  drawerOpen.set(false);
  focusRequest.update((n) => n + 1);
}

/** Takes the keyboard to the composer, opening Ask first when another screen is open. */
export function focusComposer(screen: Screen): void {
  if (screen !== "ask" && screen !== "interview") goAsk();
  setTimeout(() => focusRequest.update((n) => n + 1), 0);
}

function navigate(screen: Screen): void {
  if (screen === "ask") goAsk();
  else if (screen === "settings") go({ screen: "settings", branch: null, section: can("admin") ? "models" : "customise" });
  else go({ screen, branch: null });
  drawerOpen.set(false);
}

/** Opens the evidence of the newest answer that has any, or closes the panel when it is open. */
export function toggleEvidence(): void {
  if (evidence() !== null) {
    closePanel();
    return;
  }
  const turns = activeThread()?.turns ?? [];
  for (let i = turns.length - 1; i >= 0; i--) {
    const t = turns[i];
    if ((t.answer?.citations.length ?? 0) > 0) {
      showEvidence(t.id, null);
      return;
    }
  }
}

export interface Command {
  id: string;
  label: string;
  run: (current: Screen) => void;
}

const nav = (id: Screen, label: string): Command => ({ id: `nav.${id}`, label, run: () => navigate(id) });

/** Every command id the server lets a key chord name. */
export const COMMANDS: Command[] = [
  nav("ask", "Go to Ask"),
  nav("interview", "Go to Interviews"),
  nav("vault", "Go to Vault"),
  nav("questions", "Go to Open questions"),
  nav("conflicts", "Go to Conflicts"),
  nav("ontology", "Go to Ontology"),
  nav("ledger", "Go to Ledger"),
  nav("memory", "Go to Memory"),
  nav("settings", "Go to Settings"),
  { id: "thread.new", label: "New question", run: startNewQuestion },
  { id: "composer.focus", label: "Jump to the composer", run: focusComposer },
  {
    id: "sidebar.toggle",
    label: "Show or hide the sidebar",
    run: () => (windowSize().width < LAYOUT.overlayBelow ? drawerOpen.update((o) => !o) : collapsed.update((c) => !c)),
  },
  { id: "evidence.toggle", label: "Show or hide the evidence", run: toggleEvidence },
];

const byId = new Map(COMMANDS.map((c) => [c.id, c]));

/** The chord of a command as the person sees it (`Ctrl+K` on Windows, `⌘K` on a Mac). */
export function chordOf(id: string): string | null {
  const c = keys()[id];
  return typeof c === "string" ? c : null;
}

/** A server chord as nsh writes it: `?` is typed with Shift. */
export function toNshChord(chord: string): string {
  const parts = chord.split("+");
  const key = parts.pop() ?? "";
  const mods = parts.filter((m) => m !== "");
  if (key === "?") {
    if (!mods.includes("shift")) mods.push("shift");
    return [...mods, "/"].join("+");
  }
  return [...mods, key].join("+");
}

/** Keys with no modifier must not fire while a person types; the rest may. */
const typing = (chord: string): boolean => !/(^|\+)(mod|ctrl|alt|meta)\+/.test(chord);

export function chordLabel(chord: string): string {
  try {
    return keymap.label(toNshChord(chord));
  } catch (_) {
    return chord;
  }
}

let current: () => Screen = () => "ask";

/** Binds the chords in force; call from the shell, which says which screen is open. */
export function installKeys(screen: () => Screen): void {
  current = screen;
  let unbind: (() => void)[] = [];
  effect(() => {
    const map = keys();
    untracked(() => {
      for (const off of unbind) off();
      unbind = [];
      const issues: string[] = [];
      const taken = new Map<string, string>();
      for (const cmd of COMMANDS) {
        const chord = map[cmd.id];
        if (typeof chord !== "string") continue;
        const stroke = toNshChord(chord);
        const prior = taken.get(stroke);
        if (prior) {
          issues.push(`${chord} is bound to both "${byId.get(prior)?.label ?? prior}" and "${cmd.label}"; only the first works.`);
          continue;
        }
        try {
          unbind.push(
            keymap.bind(stroke, () => cmd.run(current()), typing(chord) ? { scope: "app", when: "notEditing" } : { scope: "app", when: "always" }),
          );
          taken.set(stroke, cmd.id);
        } catch (e) {
          issues.push(`${chord} (${cmd.label}) cannot be used here: ${e instanceof Error ? e.message : String(e)}`);
        }
      }
      keyIssues.set(issues);
    });
  });
}
