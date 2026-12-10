// Two mods written by hand against the contract (spec 0120). They are used by the tests, and by the app
// while there is no engine (`STUB_EXAMPLE_MODS`). Each is a plain function from `kops` to an instance.

import type { Kops } from "./gate";
import type { ModInstance } from "./manager";
import { StubEngine } from "./stub";

export const SEARCH_PANEL_MANIFEST = {
  name: "quick-search",
  version: "1.0.0",
  author: "Example Author",
  entry: "quick-search.js",
  place: "panel",
  title: "Quick search",
  capabilities: ["search"],
} as const;

/** A panel with a field and a button; it searches the knowledge and lists the titles. */
export function quickSearch(kops: Kops): ModInstance {
  let query = "";
  let status = "Type something and press Search.";
  let hits: { id: string; title: string }[] = [];
  return {
    view() {
      return {
        type: "column",
        class: "bg-surface border-border rounded-card",
        children: [
          { type: "heading", text: "Quick search", class: "text-text" },
          { type: "input", label: "Search the knowledge", value: query, on: { change: "query-changed", submit: "run-search" } },
          { type: "button", text: "Search", label: "Search", on: { press: "run-search" } },
          { type: "text", text: status, class: "text-text-2 text-meta" },
          { type: "list", children: hits.map((h) => ({ type: "text", text: h.title, class: "text-text text-ui" })) },
        ],
      };
    },
    handlers: {
      "query-changed": (e) => {
        query = e.value ?? "";
      },
      "run-search": async (e) => {
        if (e.value !== undefined) query = e.value;
        if (query.trim() === "") {
          status = "Type something first.";
          return;
        }
        try {
          const found = (await kops.search(query, { limit: 5 })) as { id: string; title: string }[];
          hits = found.map((h) => ({ id: h.id, title: h.title }));
          status = hits.length === 0 ? "Nothing found." : `${hits.length} found.`;
        } catch (e2) {
          status = `Search failed: ${e2 instanceof Error ? e2.message : String(e2)}`;
        }
      },
    },
  };
}

export const SAVE_NOTE_COMMAND_MANIFEST = {
  name: "weekly-reminder",
  version: "1.0.0",
  author: "Example Author",
  entry: "weekly-reminder.js",
  place: "command",
  title: "Save a weekly reminder",
  capabilities: ["save_note"],
} as const;

/** A command that saves one note to the person's memory. */
export function weeklyReminder(kops: Kops): ModInstance {
  return {
    async run() {
      await kops.saveNote("Weekly: review the open conflicts and the open questions.");
    },
  };
}

/** The stub engine with both examples, for the app (`STUB_EXAMPLE_MODS`) and for tests. */
export function exampleEngine(): StubEngine {
  return new StubEngine().register(SEARCH_PANEL_MANIFEST, quickSearch).register(SAVE_NOTE_COMMAND_MANIFEST, weeklyReminder);
}
