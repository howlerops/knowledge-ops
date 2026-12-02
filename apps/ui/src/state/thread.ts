// Ask threads, kept in memory for this session: each thread is a list of turns, a turn is
// one question with its streamed work and its answer. Screens render this state; nothing
// here touches the screen.

import { batch, computed, signal } from "nsh";
import { api, describeError, isAborted } from "../api";
import type { Answered, AskEvent, HistoryTurn } from "../api";

export interface Step {
  id: number;
  tool: string;
  detail: string;
}

export type TurnStatus = "working" | "done" | "error" | "stopped";

export interface Turn {
  id: number;
  question: string;
  ack: string | null;
  steps: Step[];
  status: TurnStatus;
  answer: Answered | null;
  clarify: string | null;
  /** The server could not answer; `queued` is true when it added the question to the list. */
  unanswered: { text: string; queued: boolean } | null;
  error: string | null;
  /** Milliseconds from asking to the terminal event, once there is one. */
  elapsedMs: number | null;
  /** The step rows are shown (always while working; a choice once finished). */
  stepsOpen: boolean;
}

export interface Thread {
  id: number;
  title: string;
  turns: Turn[];
}

/** At most this many previous turns travel with a question. */
const HISTORY_TURNS = 3;

export const threads = signal<Thread[]>([]);
/** The thread on screen, or null for the empty state (a new question starts a thread). */
export const activeId = signal<number | null>(null);
/** The composer text for Ask. */
export const draft = signal("");
/** Set once a first question has been sent: the composer's hint is for the first time only. */
export const hintSeen = signal(false);
/** Set after a `clarify` event: Ask moves the keyboard focus to the composer. */
export const focusComposer = signal(0);

/** The citation the evidence panel shows: the panel is open while this is not null. */
export const evidence = signal<{ thread: number; turn: number; index: number | null } | null>(null);
/** The citation index highlighted by hovering or focusing a chip. */
export const highlight = signal<{ turn: number; index: number } | null>(null);

let nextThread = 1;
let nextTurn = 1;
let controller: AbortController | null = null;
let run = 0;

export const activeThread = computed(() => threads().find((t) => t.id === activeId()) ?? null);
export const running = computed(() => {
  const t = activeThread();
  const last = t?.turns[t.turns.length - 1];
  return last?.status === "working";
});

function patch(threadId: number, turnId: number, fn: (t: Turn) => Turn): void {
  threads.update((all) =>
    all.map((th) =>
      th.id !== threadId ? th : { ...th, turns: th.turns.map((t) => (t.id === turnId ? fn(t) : t)) },
    ),
  );
}

function fresh(question: string): Turn {
  return {
    id: nextTurn++,
    question,
    ack: null,
    steps: [],
    status: "working",
    answer: null,
    clarify: null,
    unanswered: null,
    error: null,
    elapsedMs: null,
    stepsOpen: true,
  };
}

/** The thread's previous answered turns before `turnId` (all of them when null), newest last. */
function historyFor(thread: Thread, turnId: number | null): HistoryTurn[] {
  const before = turnId === null ? thread.turns : thread.turns.slice(0, thread.turns.findIndex((t) => t.id === turnId));
  return before
    .filter((t) => t.answer !== null)
    .map((t) => ({ question: t.question, answer: t.answer?.text ?? "" }))
    .slice(-HISTORY_TURNS);
}

async function stream(threadId: number, turnId: number, question: string, history: HistoryTurn[]): Promise<void> {
  const mine = ++run;
  const started = Date.now();
  controller?.abort();
  const ctl = new AbortController();
  controller = ctl;
  let terminal = false;
  const finish = (fn: (t: Turn) => Turn) =>
    patch(threadId, turnId, (t) => fn({ ...t, elapsedMs: Date.now() - started }));
  const onEvent = (e: AskEvent) => {
    if (mine !== run) return;
    switch (e.event) {
      case "ack":
        patch(threadId, turnId, (t) => ({ ...t, ack: e.data.text }));
        return;
      case "tool":
        patch(threadId, turnId, (t) => ({
          ...t,
          steps: [...t.steps, { id: t.steps.length, tool: e.data.tool, detail: e.data.detail }],
        }));
        return;
      case "clarify":
        terminal = true;
        batch(() => {
          finish((t) => ({ ...t, status: "done", clarify: e.data.question, stepsOpen: false }));
          focusComposer.update((n) => n + 1);
        });
        return;
      case "answer":
        terminal = true;
        finish((t) => ({ ...t, status: "done", answer: e.data, stepsOpen: false }));
        return;
      case "unanswered":
        terminal = true;
        finish((t) => ({
          ...t,
          status: "done",
          unanswered: { text: e.data.text, queued: e.data.question !== null && e.data.question !== undefined },
          stepsOpen: false,
        }));
        return;
      case "error":
        terminal = true;
        finish((t) => ({ ...t, status: "error", error: `${e.data.error} (${e.data.code})` }));
        return;
    }
  };
  try {
    await api.ask(question, history, onEvent, ctl.signal);
    if (mine === run && !terminal) {
      finish((t) => ({ ...t, status: "error", error: "The stream ended before an answer arrived." }));
    }
  } catch (e) {
    if (mine !== run) return;
    // Everything that arrived stays; the error (or the stop) is added below it.
    if (isAborted(e)) finish((t) => ({ ...t, status: "stopped" }));
    else finish((t) => ({ ...t, status: "error", error: describeError(e) }));
  } finally {
    if (controller === ctl) controller = null;
  }
}

/** Asks the composer's text: a new turn at the end of the active thread (or a new thread). */
export function ask(): void {
  const q = draft().trim();
  if (q === "" || running()) return;
  let thread = activeThread();
  const history = thread ? historyFor(thread, null) : [];
  const turn = fresh(q);
  batch(() => {
    if (thread === null) {
      const created: Thread = { id: nextThread++, title: q, turns: [turn] };
      threads.update((all) => [...all, created]);
      activeId.set(created.id);
      thread = created;
    } else {
      const id = thread.id;
      threads.update((all) => all.map((th) => (th.id === id ? { ...th, turns: [...th.turns, turn] } : th)));
    }
    draft.set("");
    hintSeen.set(true);
    evidence.set(null);
  });
  if (thread) void stream(thread.id, turn.id, q, history);
}

/** Asks a turn's question again in place (Try again, Ask again): its content is replaced. */
export function reask(turnId: number): void {
  const thread = activeThread();
  if (thread === null || running()) return;
  const turn = thread.turns.find((t) => t.id === turnId);
  if (!turn) return;
  const history = historyFor(thread, turnId);
  batch(() => {
    patch(thread.id, turnId, (t) => ({ ...fresh(t.question), id: t.id }));
    evidence.set(null);
  });
  void stream(thread.id, turnId, turn.question, history);
}

/** The Stop button: aborts the request. What already arrived stays on screen. */
export function stop(): void {
  controller?.abort();
}

export function toggleSteps(turnId: number): void {
  const t = activeThread();
  if (t) patch(t.id, turnId, (x) => ({ ...x, stepsOpen: !x.stepsOpen }));
}

/** "New question": back to the empty state. The running stream, if any, is stopped. */
export function newThread(): void {
  controller?.abort();
  run++;
  batch(() => {
    activeId.set(null);
    evidence.set(null);
    draft.set("");
  });
}

export function openThread(id: number): void {
  if (id === activeId()) return;
  controller?.abort();
  run++;
  batch(() => {
    // A stream that was cut off by switching is marked stopped rather than left "working".
    threads.update((all) =>
      all.map((th) => ({
        ...th,
        turns: th.turns.map((t) => (t.status === "working" ? { ...t, status: "stopped" as const } : t)),
      })),
    );
    activeId.set(id);
    evidence.set(null);
  });
}

export function resetThreads(): void {
  controller?.abort();
  run++;
  batch(() => {
    threads.set([]);
    activeId.set(null);
    draft.set("");
    hintSeen.set(false);
    evidence.set(null);
  });
}

/** Opens the evidence panel at a citation (null opens it at the top). */
export function showEvidence(turnId: number, index: number | null): void {
  const t = activeThread();
  if (t) evidence.set({ thread: t.id, turn: turnId, index });
}

export function closeEvidence(): void {
  evidence.set(null);
}

/** "High confidence" from 0.75, "Medium" from 0.45, "Low" below. */
export function confidenceWords(c: number): string {
  return c >= 0.75 ? "High confidence" : c >= 0.45 ? "Medium confidence" : "Low confidence";
}

/** One line for the finished work: "Searched, read 1 summary, checked for disagreements · 4.2 s". */
export function summarise(steps: Step[], elapsedMs: number | null): string {
  const has = (tool: string) => steps.some((s) => s.tool === tool);
  const packs = steps.filter((s) => s.tool === "load_pack").length;
  const parts: string[] = [];
  if (has("search")) parts.push("Searched");
  if (packs > 0) parts.push(`read ${packs} ${packs === 1 ? "summary" : "summaries"}`);
  if (has("walk_graph")) parts.push("followed connections");
  if (has("check_conflicts")) parts.push("checked for disagreements");
  let line = parts.length > 0 ? parts.join(", ") : "Worked on it";
  if (parts.length > 0 && parts[0] !== "Searched") line = line.charAt(0).toUpperCase() + line.slice(1);
  return elapsedMs === null ? line : `${line} · ${(elapsedMs / 1000).toFixed(1)} s`;
}

/** The human label of a server tool. Unknown tools show their own name. */
export function stepLabel(tool: string): string {
  switch (tool) {
    case "search":
      return "Searching what's recorded";
    case "load_pack":
      return "Reading the summary";
    case "walk_graph":
      return "Following connections";
    case "check_conflicts":
      return "Checking for disagreements";
    case "compose":
      return "Writing the answer";
    default:
      return tool;
  }
}
