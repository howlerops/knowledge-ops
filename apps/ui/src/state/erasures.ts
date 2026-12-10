// What became of the text of erased items (spec 0068, ADR 0014). Erasing makes text unreadable
// at once; the server then removes the old text from stored history (the "purge") within
// `purge_days`, and backups older than that must be allowed to expire. This module only asks the
// server and phrases what it says: it holds ids and times, never the erased text.

import { batch, signal } from "nsh";
import { api, describeError } from "../api";
import type { ErasureList, ErasureRow, Purge } from "../api";

export const erasureList = signal<ErasureList | null>(null);
export const erasuresError = signal<string | null>(null);
export const erasuresLoading = signal(false);

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

/** "6 December 2026": the UTC calendar day of an RFC 3339 instant, or "an unknown day". */
export function dayOf(instant: string | null | undefined): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(instant ?? "");
  if (!m) return "an unknown day";
  const month = Number(m[2]);
  if (month < 1 || month > 12) return "an unknown day";
  return `${Number(m[3])} ${MONTHS[month - 1]} ${m[1]}`;
}

/** The plain sentence for where a purge stands. */
export function purgeSentence(p: Purge): string {
  const due = dayOf(p.due_at);
  if (p.reason !== undefined) {
    // The storage cannot remove it from history at all: never shown as waiting for a job.
    return p.state === "overdue"
      ? `Overdue: this storage cannot remove it from history yet. It was due by ${due}.`
      : `This storage cannot remove it from history yet. Due by ${due}.`;
  }
  if (p.state === "done") return `Removed from stored history on ${dayOf(p.purged_at ?? p.erased_at)}.`;
  if (p.state === "overdue") return `Overdue: this should have been removed from stored history by ${due}.`;
  return `Waiting to be removed from stored history; due by ${due}.`;
}

/** What the person is told about backups and history after erasing, with the server's number of days. */
export function retentionSentence(days: number | null | undefined): string {
  if (days === undefined || days === null || !(days > 0)) return "";
  return `Stored history is purged within ${days} ${days === 1 ? "day" : "days"}, and backups older than that must be allowed to expire.`;
}

/** The sentences added to "Erased." once the server has answered: where the purge stands, and the duty. */
export function followUp(purge: Purge | null | undefined, days: number | null | undefined): string {
  return [purge ? purgeSentence(purge) : "", retentionSentence(days)].filter((s) => s !== "").join(" ");
}

const KIND: Record<ErasureRow["kind"], string> = {
  source: "Source",
  person: "A person's sources",
  file: "File",
  connector: "Connector item",
};

/** The first eight characters of an id, enough to tell rows apart on screen. */
const short = (id: string) => id.slice(0, 8);

/** What was erased, in words and a short id: "File 1a2b3c4d". */
export function whatOf(row: ErasureRow): string {
  const id = row.subject ?? row.sources[0];
  return id ? `${KIND[row.kind]} ${short(id)}` : KIND[row.kind];
}

export async function loadErasures(): Promise<void> {
  if (erasuresLoading()) return;
  erasuresLoading.set(true);
  try {
    const list = await api.erasures();
    batch(() => {
      erasureList.set(list);
      erasuresError.set(null);
    });
  } catch (e) {
    erasuresError.set(describeError(e));
  } finally {
    erasuresLoading.set(false);
  }
}

export function resetErasures(): void {
  batch(() => {
    erasureList.set(null);
    erasuresError.set(null);
    erasuresLoading.set(false);
  });
}
