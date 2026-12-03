// Erasing a source (spec 0048): `DELETE /v1/sources/{id}`. Its text and its key are destroyed and
// the statements that rest on it are withdrawn. It cannot be undone, so it is asked twice.

import { batch, signal } from "nsh";
import { api, ApiError, describeError } from "../api";
import type { Erased } from "../api";
import { followUp } from "./erasures";
import { refreshConflicts } from "./shell";

/** The source whose confirmation is open, or null. */
export const eraseAsk = signal<string | null>(null);
export const erasing = signal<string | null>(null);
/** What happened to each source this session: a sentence, or the reason it was refused. */
export const eraseOutcome = signal<Record<string, { ok: boolean; text: string }>>({});

/** The first eight characters of an id, enough to tell sources apart on screen. */
export const shortId = (id: string) => id.slice(0, 8);

export function askErase(source: string): void {
  eraseAsk.set(source);
}

export function keepSource(): void {
  eraseAsk.set(null);
}

function sentence(retracted: number, already: boolean): string {
  if (already) return "This source was already erased.";
  if (retracted === 0) return "Erased. No statement rested on it alone.";
  return `Erased. ${retracted} ${retracted === 1 ? "statement was" : "statements were"} withdrawn because they rested on it.`;
}

/** The confirmation: what was withdrawn, where the removal from stored history stands, and the backup duty. */
function confirmation(r: Erased): string {
  return [sentence(r.retracted_claims.length, r.already_erased), followUp(r.purge, r.purge_days)].filter((s) => s !== "").join(" ");
}

export async function eraseSource(source: string): Promise<void> {
  if (erasing() !== null) return;
  erasing.set(source);
  try {
    const r = await api.eraseSource(source);
    batch(() => {
      eraseOutcome.update((o) => ({ ...o, [source]: { ok: true, text: confirmation(r) } }));
      eraseAsk.set(null);
    });
    void refreshConflicts();
  } catch (e) {
    const text =
      e instanceof ApiError && e.status === 404
        ? "You can erase a source you wrote. An admin can erase any source."
        : describeError(e);
    batch(() => {
      eraseOutcome.update((o) => ({ ...o, [source]: { ok: false, text } }));
      eraseAsk.set(null);
    });
  } finally {
    erasing.set(null);
  }
}

export function resetErase(): void {
  batch(() => {
    eraseAsk.set(null);
    erasing.set(null);
    eraseOutcome.set({});
  });
}
