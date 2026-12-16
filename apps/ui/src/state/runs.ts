// Spec 0230: conversations that answer in parallel, as the shell shows them.
//
// thread.ts follows each answer (one stream per thread). This module says when to follow again a run this page has no
// stream for (signing in, coming back to the tab after a while, opening a thread whose run is working), what Recent says
// about each row (answering, a new answer since the person last opened it), and tells the person when an answer is ready
// in a thread that is not on screen. When each thread was last opened is kept on the device, per person.
//
// thread.ts does not import this module; it calls the hooks set here. This module does not import the session (it is
// started from the shell, which has the person).

import { computed, signal, Storage } from "nsh";
import { api } from "../api";
import type { ThreadSummary } from "../api";
import { toast } from "../ui/Toast";
import { rowTitle, threadTitle } from "./forks";
import { onResume } from "./net";
import { go, location } from "./router";
import { activeId, attachRun, endedAt, hasStream, live, setThreadHooks, threadById, threads } from "./thread";

/** Coming back to the tab after this long follows again the runs this page lost (as session.ts reads the thread again). */
const RESUME_AFTER_MS = 30_000;
/** At most this many threads' last-open times are kept on the device; the oldest go first. */
const MAX_SEEN = 300;
const KEY = (person: string) => `ko.last-open.${person}`;

let person: string | null = null;
let loaded = false;
let resumeOff: (() => void) | null = null;

/**
 * The newest turn the person has seen in each thread, by thread id: the `at` of the newest turn shown while it was open,
 * or "" for a thread opened before it had any. A thread missing here was never opened on this device.
 */
const seen = signal<Record<string, string>>({});

/** `a` is after `b` ("" is before everything). */
function later(a: string, b: string): boolean {
  if (b === "") return true;
  const x = Date.parse(a);
  const y = Date.parse(b);
  return Number.isNaN(x) || Number.isNaN(y) ? a > b : x > y;
}

function newest(a: string | undefined, b: string | undefined): string | undefined {
  if (a === undefined) return b;
  if (b === undefined) return a;
  return later(a, b) ? a : b;
}

function trimmed(m: Record<string, string>): Record<string, string> {
  const entries = Object.entries(m);
  if (entries.length <= MAX_SEEN) return m;
  entries.sort(([, a], [, b]) => (a === b ? 0 : later(a, b) ? -1 : 1));
  return Object.fromEntries(entries.slice(0, MAX_SEEN));
}

function save(): void {
  if (person === null || !loaded) return;
  const p = person;
  void Storage.setItem(KEY(p), JSON.stringify(trimmed(seen()))).catch(() => undefined);
}

async function load(p: string): Promise<void> {
  let stored: Record<string, string> = {};
  try {
    const raw = await Storage.getItem(KEY(p));
    if (raw) {
      const parsed = JSON.parse(raw) as unknown;
      if (parsed !== null && typeof parsed === "object") {
        for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) if (typeof v === "string") stored[k] = v;
      }
    }
  } catch (_) {
    stored = {};
  }
  if (person !== p) return;
  // What was opened while the device read its copy counts too.
  seen.update((m) => {
    const next: Record<string, string> = { ...stored };
    for (const [k, v] of Object.entries(m)) next[k] = newest(next[k], v) ?? v;
    return next;
  });
  loaded = true;
  save();
}

/** The thread `id` is open and shows turns up to `at` (null: none yet). Called by the Ask screen. */
export function markSeen(id: string, at: string | null): void {
  const was = seen()[id];
  const next = at ?? "";
  if (was !== undefined && (next === "" || !later(next, was))) return;
  seen.update((m) => ({ ...m, [id]: next }));
  save();
}

/** The thread on the Ask screen now, if any. */
function onScreen(): string | null {
  return location().screen === "ask" ? activeId() : null;
}

/** An answer of the person's is being written in this row's thread (here, or on the server for another page). */
export function answering(row: ThreadSummary): boolean {
  if (live()[row.id] === true) return true;
  // A row read before this page saw its answer end may still say running.
  return row.running === true && endedAt()[row.id] === undefined;
}

/** The row has a turn newer than the last time the person opened it on this device. */
export function newAnswer(row: ThreadSummary): boolean {
  if (!row.last_turn_at || answering(row) || onScreen() === row.id) return false;
  const s = seen()[row.id];
  return s !== undefined && later(row.last_turn_at, s);
}

/** What a Recent row is called: its title, and whether it is answering or has a new answer. */
export function recentLabel(row: ThreadSummary): string {
  const state = answering(row) ? ", answering" : newAnswer(row) ? ", new answer" : "";
  return `Recent: ${rowTitle(row)}${state}`;
}

/** The rows answering now, in Recent's order (spec 0230 rule 7 puts them first when there are two or more). */
export const workingRows = computed(() => threads().filter(answering));
/** Some row has a new answer (the phone's More tab shows a dot). */
export const anyNewAnswer = computed(() => threads().some(newAnswer));

/** An answer arrived in `thread`: said with a toast unless that thread is on screen (one at a time, the latest). */
function notice(thread: string): void {
  if (onScreen() === thread) return;
  const th = threadById(thread);
  const row = threads().find((t) => t.id === thread);
  const title = th !== null ? threadTitle(th) : row ? rowTitle(row) : "your question";
  toast({
    title: `Answer ready: ${title}`,
    kind: "success",
    tag: "answer-ready",
    duration: 8000,
    action: { label: "Open", onPress: () => go({ screen: "ask", branch: null, thread }) },
  });
}

let reading = false;
let again = false;

/**
 * Follows every working run of the person's that this page has no stream for (spec 0230 rule 3): GET /v1/runs, then each
 * one's stream. A failure leaves things as they were (the next return to the tab tries again).
 */
export function reattach(): void {
  if (person === null) return;
  if (reading) {
    again = true;
    return;
  }
  reading = true;
  const p = person;
  void (async () => {
    try {
      const runs = await api.runs();
      if (person !== p) return;
      for (const r of runs) if (r.state === "working" && !hasStream(r.thread)) void attachRun(r.thread, r.message);
    } catch (_) {
      // Nothing to follow, or no answer from the server: what is on screen stays.
    } finally {
      reading = false;
      if (again) {
        again = false;
        reattach();
      }
    }
  })();
}

/**
 * Starts this module for the signed-in person (the shell calls it once per sign-in): reads when each thread was last
 * opened, listens to thread.ts, and follows again the runs this page has no stream for.
 */
export function installRuns(p: string | null): void {
  if (p === person) return;
  person = p;
  loaded = false;
  seen.set({});
  if (p === null) return;
  setThreadHooks({
    answered: notice,
    running: reattach,
    reset: () => {
      person = null;
      loaded = false;
      seen.set({});
    },
  });
  resumeOff ??= onResume((awayMs) => {
    if (awayMs >= RESUME_AFTER_MS) reattach();
  });
  void load(p);
  reattach();
}
