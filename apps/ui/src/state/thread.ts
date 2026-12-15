// Ask threads. The server owns them (spec 0032/0033): the sidebar's Recent list is
// GET /v1/threads, a thread's address is /t/<id>, and a reload restores the conversation. This
// module keeps the thread on screen (`current`), its turns with their streamed work and
// answers, and the small per-turn interactions: the capture offer, "this is wrong", ratings.
// Screens render this state; nothing here touches the screen.
//
// Spec 0230: an answer is a run the server owns (spec 0229), so several threads can answer at once. Each answering
// thread has its own stream and abort controller (`streams`); a thread left while it answers is kept in a cache by id
// and its stream goes on filling it, so opening another thread never stops an answer. `running` and `canAsk` are the
// open thread's own. Stop asks the server to stop the run first. A run this page has no stream for (after a reload, on
// another device) is followed again with `attachRun` (state/runs.ts says when).
//
// Spec 0232: a side chat (spec 0231) open in the panel beside the thread is a second thread held here (`sideThread`). It is
// asked, stopped and followed with the same per-thread streams as the thread on screen, so it can answer while the thread
// answers, and closing the panel keeps its answer coming in the cache like any thread left while it answers. A side chat is
// made on the server by its first question (`ensureThread`). state/sides.ts holds the panel's own state.

import { batch, computed, signal } from "nsh";
import { ApiError, api, describeError, isAborted } from "../api";
import type {
  Answered,
  AskEvent,
  CaptureProposal,
  FileChip,
  FromSide,
  HiddenTurn,
  Rating,
  StoredTurn,
  ThreadDetail,
  ThreadFork,
  ThreadOrigin,
  ThreadPerson,
  ThreadRole,
  ThreadSide,
  ThreadSummary,
  UnansweredReason,
} from "../api";
import { go, location, replace } from "./router";
import { focusRequest } from "./shell";
import { memoryEnabled, refreshMemory } from "./memory";
import type { EditKind } from "../blocks/doc";

export interface Step {
  id: number;
  tool: string;
  detail: string;
}

export type TurnStatus = "working" | "done" | "error" | "stopped";

export interface Capture {
  id: string;
  text: string;
  status: "offered" | "saving" | "saved";
  confidential: boolean;
  error: string | null;
}

export interface Feedback {
  rating: Rating | null;
  /** "Not helpful" opened the optional comment line. */
  commentOpen: boolean;
  comment: string;
  /** The comment was sent. */
  sent: boolean;
  error: string | null;
}

export interface Turn {
  /** Local id, stable for the session. */
  id: number;
  /** The server's id, once it has stored the turn (after the `turn` event). */
  serverId: string | null;
  /** The reader may not see this turn: only who asked and when are known. */
  hidden: boolean;
  /** Person id of the asker (null for a turn asked just now by this person). */
  asker: string | null;
  at: string | null;
  question: string;
  /** The follow-up rewritten to stand alone, when the server did that. */
  standalone: string | null;
  ack: string | null;
  steps: Step[];
  status: TurnStatus;
  answer: Answered | null;
  clarify: string | null;
  /** The server could not answer; `queued` is true when it added the question to the list. */
  unanswered: { text: string; queued: boolean; reason: UnansweredReason | null } | null;
  /** The message stated something and asked nothing. `remembered`: a memory was made from it. */
  noted: { text: string; remembered: boolean } | null;
  error: string | null;
  /**
   * The answer stream broke (the connection dropped, a locked phone) before an answer arrived: the server may have
   * finished and saved it, so it is read from the thread before anything is asked again (spec 0219).
   */
  broken: boolean;
  /** Milliseconds from asking to the terminal event, once there is one. */
  elapsedMs: number | null;
  /** The step rows are shown (always while working; a choice once finished). */
  stepsOpen: boolean;
  capture: Capture | null;
  feedback: Feedback;
  /** Files attached to this question that the reader may see (spec 0052). */
  files: FileChip[];
  /** How many more are attached that the reader may not see. */
  filesHidden: number;
  /**
   * Each file the answer read: its `[A1]` marker (null when the number cannot be told) and name
   * (null: a file this reader may not see).
   */
  fileRefs: { marker: string | null; name: string | null }[];
  /** Spec 0231: this turn brought a side chat back into the conversation (its text is in `noted`); null otherwise. */
  fromSide: FromSide | null;
}

/** A question that asks for a change to a Vault document (spec 0207): its answer offers "Save as the next version". */
export interface ChangeFor {
  id: string;
  name: string;
  edit: EditKind;
  /** The document's version when the change was asked for: the next version is saved on top of it. */
  version: number;
  busy: boolean;
  error: string | null;
  /** The version the answer was saved as. */
  saved: number | null;
}

export interface Thread {
  /** Null until the server has created it (the first question creates it). */
  id: string | null;
  title: string;
  role: ThreadRole;
  people: ThreadPerson[];
  turns: Turn[];
  /** Spec 0228: where the thread was made from (a branch or a new chat from a turn), or null. */
  origin: ThreadOrigin | null;
  /** A new chat from here: the summary it starts from, or null. */
  carried: string | null;
  /** The branches and new chats made from this thread that the reader can open, newest first. */
  forks: ThreadFork[];
  /** Spec 0232: the side chats on this thread's turns that the reader can open, newest activity first. */
  sides: ThreadSide[];
}

/** Recent: the server's list, newest activity first. */
export const threads = signal<ThreadSummary[]>([]);
/** The thread on screen, or null for the empty state (a new question starts a thread). */
export const current = signal<Thread | null>(null);
/**
 * Spec 0232: the side chat open in the panel, or null. Before its first question it has no id: its `origin` names the main
 * conversation and the anchor turn, and the first question makes it on the server.
 */
export const sideThread = signal<Thread | null>(null);
/** Loading the side chat the address names. */
export const sideLoad = signal<"idle" | "loading" | "missing" | "error">("idle");
export const sideLoadError = signal<string | null>(null);
/** The side chat's composer text. */
export const sideDraft = signal("");
/** Said under the side chat's composer: the person has the most answers running at once. */
export const sideNote = signal<string | null>(null);
/** Loading or failing to open a thread by address. */
export const threadLoad = signal<"idle" | "loading" | "missing" | "error">("idle");
export const threadLoadError = signal<string | null>(null);
/** The composer text for Ask. */
export const draft = signal("");
/** Set once a first question has been sent: the composer's hint is for the first time only. */
export const hintSeen = signal(false);

/** Set by "Ask for a change" on a document: the next question asked is about it. */
export const pendingChange = signal<{ id: string; name: string; edit: EditKind; version: number } | null>(null);
/** Which turns asked for a change to which document, by the turn's local id. */
export const changeFor = signal<Record<number, ChangeFor>>({});

/** The citation the evidence panel shows: the panel is open while this is not null. */
export const evidence = signal<{ turn: number; index: number | null } | null>(null);
/** The citation index highlighted by hovering or focusing a chip. */
export const highlight = signal<{ turn: number; index: number } | null>(null);

let nextTurn = 1;
/** Opening or clearing a thread: a load that finishes after another one started is dropped. */
let run = 0;
/** The same for the side chat in the panel (spec 0232), and the side chat being read for it. */
let sideRun = 0;
let loadingSide: string | null = null;
/** Signing out: every stream of before is dropped. */
let epoch = 0;

/** One stream per answering thread: its abort controller and the turn it fills (null while it is being placed). */
interface Live {
  ctl: AbortController;
  turn: number | null;
}
const streams = new Map<string, Live>();
/** The controller of each turn being answered, also before its new thread exists (Stop needs it then). */
const turnCtl = new Map<number, AbortController>();
/** Which stream may still change a turn: "Try again" starts another on the same turn. */
const turnGen = new Map<number, number>();
/** Threads not on screen that are answering: their stream keeps their turns here until it ends. */
const cache = new Map<string, Thread>();

/** The threads with an answer streaming into this page now, by id (Recent says "answering"). */
export const live = signal<Record<string, true>>({});
/**
 * When this page saw each thread's answer end (milliseconds): a Recent row read before then may still say `running`,
 * so it is not believed. Cleared by a list read after it.
 */
export const endedAt = signal<Record<string, number>>({});
/** Said under the composer: the person has the most answers running at once (spec 0230 rule 4). */
export const askNote = signal<string | null>(null);

/** What the runs module wants to hear (state/runs.ts sets it; this module does not import it). */
export interface ThreadHooks {
  /** An answer, a clarifying question, an unanswered note or a noted statement arrived in `thread`. */
  answered?: (thread: string) => void;
  /** A thread opened whose run is working with no stream here, or an ask was refused as already asking. */
  running?: () => void;
  /** Signed out. */
  reset?: () => void;
}
let hooks: ThreadHooks = {};
export function setThreadHooks(h: ThreadHooks): void {
  hooks = h;
}

/** Whether this page follows an answer in `thread` now. */
export function hasStream(thread: string): boolean {
  return streams.has(thread);
}

/** A thread this page holds: the one on screen, or one left while it answers. */
export function threadById(id: string): Thread | null {
  const th = current();
  if (th?.id === id) return th;
  const side = sideThread();
  if (side?.id === id) return side;
  return cache.get(id) ?? null;
}

/** The main conversation of a side chat this page holds, or null for any other thread. */
function parentOfSide(id: string): string | null {
  const o = threadById(id)?.origin ?? null;
  return o !== null && o.kind === "side" ? o.parent : null;
}

function setLive(id: string, on: boolean): void {
  live.update((m) => {
    if (on === (m[id] === true)) return m;
    const next = { ...m };
    if (on) next[id] = true;
    else delete next[id];
    return next;
  });
}

/** A stream starts in `thread` (one at a time per thread). */
function begin(thread: string, l: Live): void {
  streams.set(thread, l);
  setLive(thread, true);
}

/** The stream of `thread` ended: a thread not on screen leaves the cache (the server has what it became). */
function end(thread: string, ctl: AbortController): void {
  if (streams.get(thread)?.ctl !== ctl) return;
  streams.delete(thread);
  cache.delete(thread);
  batch(() => {
    setLive(thread, false);
    endedAt.update((m) => ({ ...m, [thread]: Date.now() }));
  });
}

/** Leaving the thread on screen: one that is answering is kept, so its stream goes on filling it. */
function leave(): void {
  const th = current();
  if (th?.id && streams.has(th.id)) cache.set(th.id, th);
}

export const activeThread = computed(() => current());
export const activeId = computed(() => current()?.id ?? null);
/** The open thread is answering (another thread answering does not count: its composer is free). */
export const running = computed(() => {
  const last = current()?.turns.at(-1);
  return last?.status === "working";
});
/** Viewers can read a thread but not ask in it. */
export const canAsk = computed(() => (current()?.role ?? "owner") !== "viewer");
/** Any answer of the open thread is still being written (Branch from here and New chat from here wait for it). */
export const anyWorking = computed(() => (current()?.turns ?? []).some((t) => t.status === "working"));

export function personName(id: string | null): string {
  if (id === null) return "You";
  return current()?.people.find((p) => p.person === id)?.display_name ?? "Someone";
}

// ---------------------------------------------------------------------------------------
// Turns

function emptyFeedback(rating: Rating | null = null): Feedback {
  return { rating, commentOpen: false, comment: "", sent: false, error: null };
}

function fresh(question: string): Turn {
  return {
    id: nextTurn++,
    serverId: null,
    hidden: false,
    asker: null,
    at: null,
    question,
    standalone: null,
    ack: null,
    steps: [],
    status: "working",
    answer: null,
    clarify: null,
    unanswered: null,
    noted: null,
    error: null,
    broken: false,
    elapsedMs: null,
    stepsOpen: true,
    capture: null,
    feedback: emptyFeedback(),
    files: [],
    filesHidden: 0,
    fileRefs: [],
    fromSide: null,
  };
}

function proposalStatus(s: unknown): string {
  if (typeof s === "string") return s.toLowerCase();
  if (s && typeof s === "object") return (Object.keys(s)[0] ?? "").toLowerCase();
  return "";
}

/** A proposal that is still on offer becomes a card; one already decided shows nothing new. */
function captureOf(p: CaptureProposal): Capture | null {
  const status = proposalStatus(p.status);
  if (status === "dismissed") return null;
  return {
    id: p.id,
    text: p.text,
    status: status === "saved" ? "saved" : "offered",
    confidential: false,
    error: null,
  };
}

/** One server event applied to a turn: the same code for a live stream and a stored turn. */
export function applyEvent(t: Turn, e: AskEvent): Turn {
  switch (e.event) {
    case "ack":
      return { ...t, ack: e.data.text };
    case "tool":
      return { ...t, steps: [...t.steps, { id: t.steps.length, tool: e.data.tool, detail: e.data.detail }] };
    case "clarify":
      return { ...t, status: "done", clarify: e.data.question, stepsOpen: false };
    case "answer":
      return { ...t, status: "done", answer: e.data, stepsOpen: false };
    case "unanswered":
      return {
        ...t,
        status: "done",
        unanswered: {
          text: e.data.text,
          queued: e.data.question !== null && e.data.question !== undefined,
          reason: e.data.reason ?? null,
        },
        stepsOpen: false,
      };
    case "noted":
      // `kind` says what the server did: a preference is remembered about the person.
      return {
        ...t,
        status: "done",
        noted: { text: e.data.text, remembered: e.data.kind === "preference" && memoryEnabled() !== false },
        stepsOpen: false,
      };
    case "error":
      return { ...t, status: "error", error: `${e.data.error} (${e.data.code})` };
    case "turn":
      return {
        ...t,
        serverId: e.data.id,
        at: e.data.at,
        asker: e.data.asker,
        standalone: e.data.standalone_question ?? null,
        capture: t.capture ?? (e.data.capture ? captureOf(e.data.capture) : null),
      };
    case "capture":
      return { ...t, capture: captureOf(e.data) };
    case "stopped":
      return { ...t, status: "stopped" };
    default:
      // An event this build does not know changes nothing.
      return t;
  }
}

const TERMINAL = new Set(["clarify", "answer", "unanswered", "noted", "error", "stopped"]);
/** The terminal events that are a reply the person waits for (an error or a stop is not "an answer ready"). */
const ANSWERED = new Set(["clarify", "answer", "unanswered", "noted"]);

function fromStored(s: StoredTurn): Turn {
  let t: Turn = { ...fresh(s.message), serverId: s.id, asker: s.asker, at: s.at, standalone: s.standalone_question ?? null };
  for (const e of s.steps) t = applyEvent(t, e);
  t = {
    ...t,
    status: t.status === "working" ? "done" : t.status,
    stepsOpen: false,
    capture: s.capture ? captureOf(s.capture) : null,
    feedback: emptyFeedback(s.rating ?? null),
    files: s.attachments?.items ?? [],
    filesHidden: s.attachments?.hidden ?? 0,
    fileRefs: s.attachment_refs ?? [],
    fromSide: s.from_side ?? null,
  };
  // A turn that brought a side chat back has no message: its summary is the outcome, a `noted` step (or the `noted` line).
  if (t.fromSide !== null && t.noted === null && typeof s.noted === "string" && s.noted.trim() !== "") {
    t = { ...t, noted: { text: s.noted, remembered: false } };
  }
  return t;
}

function hiddenTurn(h: HiddenTurn): Turn {
  return { ...fresh(""), hidden: true, asker: h.asker, at: h.at, status: "done", stepsOpen: false };
}

/** Changes one turn, in the thread on screen or in one left while it answers (turn ids are unique in the page). */
function patch(turnId: number, fn: (t: Turn) => Turn): void {
  const th = current();
  if (th !== null && th.turns.some((t) => t.id === turnId)) {
    current.update((c) => (c === null ? c : { ...c, turns: c.turns.map((t) => (t.id === turnId ? fn(t) : t)) }));
    return;
  }
  const side = sideThread();
  if (side !== null && side.turns.some((t) => t.id === turnId)) {
    sideThread.update((c) => (c === null ? c : { ...c, turns: c.turns.map((t) => (t.id === turnId ? fn(t) : t)) }));
    return;
  }
  for (const [id, c] of cache) {
    if (c.turns.some((t) => t.id === turnId)) {
      cache.set(id, { ...c, turns: c.turns.map((t) => (t.id === turnId ? fn(t) : t)) });
      return;
    }
  }
}

/** The thread that holds a turn (on screen, or answering in the cache). */
function threadOfTurn(turnId: number): Thread | null {
  const th = current();
  if (th !== null && th.turns.some((t) => t.id === turnId)) return th;
  const side = sideThread();
  if (side !== null && side.turns.some((t) => t.id === turnId)) return side;
  for (const c of cache.values()) if (c.turns.some((t) => t.id === turnId)) return c;
  return null;
}

function findTurn(turnId: number): Turn | null {
  return threadOfTurn(turnId)?.turns.find((t) => t.id === turnId) ?? null;
}

/** Changes a whole thread by id, on screen or in the cache. */
function patchThread(id: string, fn: (th: Thread) => Thread): void {
  const th = current();
  if (th?.id === id) {
    current.update((c) => (c === null ? c : fn(c)));
    return;
  }
  if (sideThread()?.id === id) {
    sideThread.update((c) => (c === null ? c : fn(c)));
    return;
  }
  const c = cache.get(id);
  if (c) cache.set(id, fn(c));
}

/** The files an answer read, as the panel lists them: the marker when known, and the name (null: not visible). */
export function usedFiles(t: Turn): { marker: string | null; name: string | null }[] {
  if (t.fileRefs.length > 0) return t.fileRefs;
  return (t.answer?.attachments_used ?? []).map((name) => ({ marker: null, name }));
}

export function turnById(id: number): Turn | null {
  return current()?.turns.find((t) => t.id === id) ?? null;
}

// ---------------------------------------------------------------------------------------
// Loading and listing

export async function refreshThreads(): Promise<void> {
  const asked = Date.now();
  try {
    const list = await api.threads();
    batch(() => {
      // A conversation the server has not named yet (its first answer is still being written) keeps the name this page
      // gave it, its first question, rather than going back to "New conversation".
      const had = new Map(threads().map((t) => [t.id, t.title]));
      threads.set(list.map((t) => (t.title === "" && (had.get(t.id) ?? "") !== "" ? { ...t, title: had.get(t.id) ?? "" } : t)));
      // A row read after an answer ended says for itself whether another is running.
      endedAt.update((m) => {
        const kept = Object.entries(m).filter(([, at]) => at > asked);
        return kept.length === Object.keys(m).length ? m : Object.fromEntries(kept);
      });
      // The server names a thread after its first message (and trims it): show that name.
      current.update((th) => {
        const row = th?.id ? list.find((t) => t.id === th.id) : undefined;
        return th && row && row.title !== "" && row.title !== th.title ? { ...th, title: row.title } : th;
      });
    });
  } catch (_) {
    // The list is a convenience; a failure leaves what we had.
  }
}

function fromDetail(d: ThreadDetail): Thread {
  return {
    id: d.id,
    title: d.title,
    role: d.role,
    people: d.people,
    turns: d.turns.map((t) => ("hidden" in t && t.hidden ? hiddenTurn(t) : fromStored(t as StoredTurn))),
    // A server older than spec 0227 sends none of these.
    origin: d.origin ?? null,
    carried: d.carried ?? null,
    forks: d.forks ?? [],
    // A server older than spec 0231 sends none.
    sides: d.sides ?? [],
  };
}

/**
 * A question to ask in a thread as soon as it is open (spec 0228: an edited question is asked in the branch made for it).
 * The thread is opened by its address, so the question waits for the load; one is kept at a time.
 */
let askOnOpen: { thread: string; text: string } | null = null;

export function askWhenOpened(thread: string, text: string): void {
  askOnOpen = { thread, text };
}

/** The question kept for `thread`, taken (it is asked once). */
function takeAskOnOpen(thread: string): string | null {
  if (askOnOpen === null || askOnOpen.thread !== thread) return null;
  const text = askOnOpen.text;
  askOnOpen = null;
  return text;
}

/**
 * Opens a thread from the server (an address, a Recent row). The thread on screen is left, not stopped: one that is
 * answering goes on in the cache. A thread that is answering in this page opens from the cache as it stands.
 */
export async function openThread(id: string): Promise<void> {
  if (current()?.id === id) return;
  // A side chat opens in its main conversation's panel (spec 0232), never as the conversation on screen.
  const known = cache.get(id) ?? (sideThread()?.id === id ? sideThread() : null);
  if (known?.origin?.kind === "side") {
    replace({ screen: "ask", branch: null, thread: known.origin.parent, side: id });
    return;
  }
  leave();
  const mine = ++run;
  const kept = cache.get(id);
  if (kept && streams.has(id)) {
    cache.delete(id);
    batch(() => {
      current.set(kept);
      evidence.set(null);
      threadLoad.set("idle");
      threadLoadError.set(null);
      askNote.set(null);
    });
    return;
  }
  cache.delete(id);
  batch(() => {
    current.set(null);
    evidence.set(null);
    threadLoad.set("loading");
    threadLoadError.set(null);
    askNote.set(null);
  });
  try {
    const d = await api.thread(id);
    if (mine !== run) return;
    if (d.origin?.kind === "side") {
      replace({ screen: "ask", branch: null, thread: d.origin.parent, side: d.id });
      return;
    }
    // An answer followed again while it loaded (spec 0230 rule 3) has its turn in the cache already.
    const attached = cache.get(id);
    batch(() => {
      if (attached && streams.has(id)) {
        cache.delete(id);
        current.set(attached);
      } else current.set(fromDetail(d));
      threadLoad.set("idle");
    });
    const waiting = takeAskOnOpen(id);
    if (waiting !== null) askText(waiting);
    // Its row says an answer of the person's is running here, and this page is not following it: follow it.
    if (d.running === true && !streams.has(id)) hooks.running?.();
  } catch (e) {
    if (mine !== run) return;
    // A thread you are not in does not exist for you: the server answers 404 and so do we.
    batch(() => {
      threadLoad.set(e instanceof ApiError && e.status === 404 ? "missing" : "error");
      threadLoadError.set(describeError(e));
    });
  }
}

/** The address says which thread (or none) the Ask screen shows. */
export function syncThread(id: string | null): void {
  if (id === null) {
    if (current() !== null || threadLoad() !== "idle") clearThread();
    return;
  }
  if (current()?.id === id) return;
  void openThread(id);
}

function clearThread(): void {
  leave();
  run++;
  batch(() => {
    current.set(null);
    evidence.set(null);
    draft.set("");
    pendingFiles.set([]);
    attachNote.set(null);
    askNote.set(null);
    threadLoad.set("idle");
    threadLoadError.set(null);
  });
}

/** Owner only: renames the open thread; the server trims and shortens the title. */
export async function renameCurrent(title: string): Promise<boolean> {
  const id = current()?.id;
  const text = title.trim();
  if (!id || text === "") return false;
  try {
    const done = await api.renameThread(id, text);
    batch(() => {
      current.update((th) => (th && th.id === id ? { ...th, title: done.title } : th));
      threads.update((l) => l.map((t) => (t.id === id ? { ...t, title: done.title, updated_at: done.updated_at } : t)));
      threadAction.set({ error: null });
    });
    return true;
  } catch (e) {
    threadAction.set({ error: describeError(e) });
    return false;
  }
}

/** Owner only: deletes the open thread for everyone, then goes to the empty Ask screen. */
export async function deleteCurrent(): Promise<boolean> {
  const id = current()?.id;
  if (!id) return false;
  try {
    await api.deleteThread(id);
  } catch (e) {
    threadAction.set({ error: describeError(e) });
    return false;
  }
  // An answer still coming in a deleted thread is not followed.
  const l = streams.get(id);
  if (l) {
    l.ctl.abort();
    end(id, l.ctl);
  }
  batch(() => {
    threads.update((l) => l.filter((t) => t.id !== id));
    threadAction.set({ error: null });
  });
  clearThread();
  replace({ screen: "ask", branch: null, thread: null });
  return true;
}

/** An error from renaming or deleting, shown in the thread header. */
export const threadAction = signal<{ error: string | null }>({ error: null });

/** Reloads who is in the thread (after sharing). */
export async function reloadPeople(): Promise<void> {
  const id = current()?.id;
  if (!id) return;
  const d = await api.thread(id);
  current.update((th) => (th && th.id === id ? { ...th, people: d.people, role: d.role } : th));
  void refreshThreads();
}

/** Ask goes to the open thread's address (or to the empty state). */
export function goAsk(): void {
  go({ screen: "ask", branch: null, thread: current()?.id ?? null });
}

// ---------------------------------------------------------------------------------------
// Asking

/**
 * The server's thread for the turn being asked: the open one's, or a new one made for its first question. Null when the
 * person left the new conversation before it existed (the question is then not asked).
 */
async function ensureThread(turnId: number, title: string): Promise<string | null> {
  const th = threadOfTurn(turnId);
  if (th === null) return null;
  if (th.id) return th.id;
  if (th.origin?.kind === "side") return ensureSide(turnId, th.origin);
  const made = await api.createThread();
  const row = { ...made, title: made.title || title };
  if (!(current()?.turns.some((t) => t.id === turnId) ?? false)) {
    threads.update((l) => [row, ...l.filter((x) => x.id !== made.id)]);
    return null;
  }
  batch(() => {
    current.update((c) => (c ? { ...c, id: made.id, title: made.title || title } : c));
    threads.update((l) => [row, ...l.filter((x) => x.id !== made.id)]);
  });
  // A document open in the panel beside the chat stays open (spec 0212).
  const doc = location().screen === "ask" ? (location().doc ?? null) : null;
  replace({ screen: "ask", branch: null, thread: made.id, doc });
  return made.id;
}

/**
 * Spec 0232: a side chat is made on the server by its first question. The main conversation lists it at once (its chip shows
 * under the anchor turn) and the address names it. Null when the panel was closed meanwhile (the question is then not asked;
 * the empty side chat stays listed).
 */
async function ensureSide(turnId: number, origin: ThreadOrigin): Promise<string | null> {
  const made = await api.openSide(origin.parent, origin.turn);
  const row: ThreadSide = { id: made.id, turn: origin.turn, title: made.title, turns: 0, updated_at: made.updated_at, running: false };
  patchThread(origin.parent, (p) => ({ ...p, sides: [row, ...p.sides.filter((x) => x.id !== made.id)] }));
  const side = sideThread();
  if (side === null || side.id !== null || !side.turns.some((t) => t.id === turnId)) return null;
  sideThread.update((c) => (c !== null && c.id === null ? { ...c, id: made.id, title: made.title, role: made.role, origin: made.origin } : c));
  const l = location();
  if (l.screen === "ask" && l.thread === origin.parent && !l.side) replace({ screen: "ask", branch: null, thread: origin.parent, side: made.id });
  return made.id;
}

/** What the person gets back when the server refuses to start an answer because of how many are running. */
export function limitLine(e: ApiError): string {
  const n = Number(/(\d+)/.exec(e.message)?.[1] ?? Object.keys(live()).length);
  if (n === 1) return "1 answer is already running. Wait for it to finish.";
  return `${n > 0 ? n : "Several"} answers are already running. Wait for one to finish.`;
}

/** The server refused to start the answer: 429 `too_many_running`, or 409 `already_asking` (a run this page missed). */
function isLimit(e: unknown): e is ApiError {
  return e instanceof ApiError && ((e.status === 429 && e.code === "too_many_running") || (e.status === 409 && e.code === "already_asking"));
}

/**
 * Applies one stream's events to its turn. `terminal` is set once the turn has its end. The same for an ask and for a run
 * followed again: only the stream that `alive` says is still the turn's own changes it.
 */
function follower(turnId: number, thread: string, started: number, out: { terminal: boolean }, alive: () => boolean): (e: AskEvent) => void {
  const finish = (fn: (t: Turn) => Turn) => patch(turnId, (t) => fn({ ...t, elapsedMs: Date.now() - started }));
  return (e: AskEvent) => {
    if (!alive()) return;
    if (TERMINAL.has(e.event)) {
      out.terminal = true;
      batch(() => {
        finish((t) => applyEvent(t, e));
        if (e.event === "clarify" && current()?.id === thread) focusRequest.update((n) => n + 1);
      });
      if (e.event === "noted" && e.data.kind === "preference") void checkRemembered(turnId);
      // The side chat open in the panel is on screen too: its answer needs no notice.
      if (ANSWERED.has(e.event) && sideThread()?.id !== thread) hooks.answered?.(thread);
      return;
    }
    patch(turnId, (t) => applyEvent(t, e));
    if (e.event === "turn") dropDuplicate(turnId, e.data.id);
  };
}

/** A turn followed again whose stored copy the thread already shows (read meanwhile) is shown once. */
function dropDuplicate(turnId: number, serverId: string): void {
  const th = threadOfTurn(turnId);
  if (!th?.id || !th.turns.some((t) => t.id !== turnId && t.serverId === serverId)) return;
  patchThread(th.id, (x) => ({ ...x, turns: x.turns.filter((t) => t.id !== turnId) }));
}

/**
 * Asks `message` as the turn `turnId` and follows the answer. `refused` is called instead when the server will not start
 * it because of how many answers are running (the caller puts the question back).
 */
async function stream(turnId: number, message: string, attach: string[] = [], refused?: (e: ApiError) => void): Promise<void> {
  const mineEpoch = epoch;
  const gen = (turnGen.get(turnId) ?? 0) + 1;
  turnGen.set(turnId, gen);
  const alive = () => mineEpoch === epoch && turnGen.get(turnId) === gen;
  const started = Date.now();
  const ctl = new AbortController();
  turnCtl.set(turnId, ctl);
  const out = { terminal: false };
  let thread: string | null = null;
  try {
    const id = await ensureThread(turnId, message);
    if (!alive() || id === null) return;
    // Stop pressed while the new conversation was being made: nothing is asked.
    if (ctl.signal.aborted) {
      patch(turnId, (t) => (t.status === "working" ? { ...t, status: "stopped", elapsedMs: Date.now() - started } : t));
      return;
    }
    thread = id;
    begin(id, { ctl, turn: turnId });
    await api.askThread(id, message, follower(turnId, id, started, out, alive), ctl.signal, attach);
    if (!alive()) return;
    if (!out.terminal) {
      patch(turnId, (t) => ({ ...t, status: "error", error: "The connection dropped before the answer finished.", broken: true, elapsedMs: Date.now() - started }));
      void recoverTurn(turnId);
    }
    if ((findTurn(turnId)?.answer?.attachments_used ?? []).length > 0) void refreshFileRefs(turnId, id);
  } catch (e) {
    if (!alive()) return;
    // Everything that arrived stays; the error (or the stop) is added below it.
    if (isAborted(e)) patch(turnId, (t) => (t.status === "working" ? { ...t, status: "stopped", elapsedMs: Date.now() - started } : t));
    else if (isLimit(e) && refused) {
      refused(e);
      if (e.code === "already_asking") hooks.running?.();
    } else {
      // The question reached the server once the thread exists: the answer may be saved there even though the
      // stream broke (spec 0219). A refusal (4xx) was not answered, so there is nothing to read back.
      const reached = e instanceof ApiError && (e.status === 0 || e.status >= 500) && thread !== null;
      patch(turnId, (t) => ({ ...t, status: "error", error: describeError(e), broken: reached, elapsedMs: Date.now() - started }));
      if (reached) void recoverTurn(turnId);
    }
  } finally {
    if (turnCtl.get(turnId) === ctl) turnCtl.delete(turnId);
    if (thread !== null) {
      const parent = parentOfSide(thread);
      end(thread, ctl);
      // The row says what the answer became (its title, its newest turn) once this page no longer counts it as live.
      if (mineEpoch === epoch) {
        void refreshThreads();
        // A side chat's chip counts its turns: the main conversation's rows are read again.
        if (parent !== null) void refreshSides(parent);
      }
    }
  }
}

// --- Following a run again (spec 0230 rule 3) -----------------------------------------------------------------

/** How often one broken turn is followed again before it is left to Try again. */
const MAX_REATTACH = 3;
const reattached = new Map<number, number>();

/** The turn of `thread` a run asking `message` belongs to: one asked here whose stream broke or was lost. */
function waitingTurn(thread: string, message: string): number | null {
  const th = threadById(thread);
  if (th === null) return null;
  for (let i = th.turns.length - 1; i >= 0; i--) {
    const t = th.turns[i];
    if (t.hidden || t.serverId !== null) continue;
    if (t.question.trim() === message.trim() && (t.status === "working" || (t.status === "error" && t.broken))) return t.id;
  }
  return null;
}

/** A turn at the end of `thread` (on screen or in the cache). */
function addTurn(thread: string, turn: Turn): boolean {
  if (threadById(thread) === null) return false;
  patchThread(thread, (th) => ({ ...th, turns: [...th.turns, turn] }));
  return true;
}

/**
 * Follows the person's working run in `thread` that this page has no stream for (a reload, another device, a stream that
 * broke): the question and the steps so far are shown in a turn, then the rest as it comes. `reuse` is the turn to fill
 * (a broken one); otherwise one that waits for this question is found, or one is added. A 404 means it finished and was
 * dropped: the thread is read again.
 */
export async function attachRun(thread: string, message: string, reuse: number | null = null): Promise<void> {
  if (streams.has(thread)) return;
  const mineEpoch = epoch;
  const ctl = new AbortController();
  const slot: Live = { ctl, turn: null };
  begin(thread, slot);
  const alive = () => mineEpoch === epoch && streams.get(thread)?.ctl === ctl;
  let turnId: number | null = null;
  let added = false;
  let before: Turn | null = null;
  try {
    if (threadById(thread) === null) {
      // Not loaded here: read it, and keep it in the cache while the answer comes (opening it takes it from there).
      const d = await api.thread(thread);
      if (!alive()) return;
      if (threadById(thread) === null) cache.set(thread, fromDetail(d));
    }
    turnId = reuse ?? waitingTurn(thread, message);
    if (turnId !== null) {
      before = findTurn(turnId);
      patch(turnId, (t) => ({ ...fresh(t.question), id: t.id, files: t.files, filesHidden: t.filesHidden }));
    } else {
      const t = fresh(message);
      if (!addTurn(thread, t)) return;
      turnId = t.id;
      added = true;
    }
    slot.turn = turnId;
    const id = turnId;
    const gen = (turnGen.get(id) ?? 0) + 1;
    turnGen.set(id, gen);
    turnCtl.set(id, ctl);
    const out = { terminal: false };
    const started = Date.now();
    await api.followRun(thread, follower(id, thread, started, out, () => alive() && turnGen.get(id) === gen), ctl.signal);
    if (!alive()) return;
    if (!out.terminal) {
      patch(id, (t) => ({ ...t, status: "error", error: "The connection dropped before the answer finished.", broken: true }));
      void recoverTurn(id);
    }
  } catch (e) {
    if (!alive() || turnId === null) return;
    const id = turnId;
    if (isAborted(e)) {
      patch(id, (t) => (t.status === "working" ? { ...t, status: "stopped" } : t));
    } else if (e instanceof ApiError && e.status === 404) {
      // It finished and is no longer kept: what it became is read from the thread.
      if (added) patchThread(thread, (th) => ({ ...th, turns: th.turns.filter((t) => t.id !== id) }));
      else if (before !== null) {
        const was = before;
        patch(id, () => (was.status === "working" ? { ...was, status: "error" } : was));
      }
      end(thread, ctl);
      if (current()?.id === thread) void refreshOpenThread();
    } else {
      const reached = !(e instanceof ApiError) || e.status === 0 || e.status >= 500;
      patch(id, (t) => ({ ...t, status: "error", error: describeError(e), broken: reached }));
      if (reached) void recoverTurn(id);
    }
  } finally {
    if (turnId !== null && turnCtl.get(turnId) === ctl) turnCtl.delete(turnId);
    const parent = parentOfSide(thread);
    end(thread, ctl);
    if (mineEpoch === epoch) {
      void refreshThreads();
      if (parent !== null) void refreshSides(parent);
    }
  }
}

/**
 * A preference is remembered unless the person has switched memory off (the server still calls
 * it a preference then). With the inline worker the memory exists before the stream ends, so
 * there is nothing to poll: one look at the switch, and the Memory list is brought up to date.
 */
async function checkRemembered(turnId: number): Promise<void> {
  let enabled = memoryEnabled();
  if (enabled === null) {
    // The switch has not been read yet (signing in is still loading it).
    try {
      enabled = await api.memoryEnabled();
    } catch (_) {
      enabled = false; // cannot tell: do not promise
    }
  }
  if (enabled === false) {
    patch(turnId, (t) => (t.noted ? { ...t, noted: { ...t.noted, remembered: false } } : t));
  } else {
    void refreshMemory();
  }
}

/**
 * After an answer that read attached files, the server's own account of them: which `[A1]` is
 * which file, and which files this reader may see. One read of the thread; a failure leaves the
 * names the answer carried.
 */
async function refreshFileRefs(turnId: number, thread: string): Promise<void> {
  const serverId = turnById(turnId)?.serverId;
  if (!serverId) return;
  try {
    const d = await api.thread(thread);
    const stored = d.turns.find((t) => !("hidden" in t && t.hidden) && (t as StoredTurn).id === serverId) as StoredTurn | undefined;
    if (stored === undefined) return;
    patch(turnId, (t) => ({
      ...t,
      files: stored.attachments?.items ?? t.files,
      filesHidden: stored.attachments?.hidden ?? t.filesHidden,
      fileRefs: stored.attachment_refs ?? t.fileRefs,
    }));
  } catch (_) {
    // The names the answer carried stay.
  }
}

// --- Files attached to the question being written (spec 0052) -------------------------------------

/** The files chosen for the next question: from the Vault, or just uploaded. */
export const pendingFiles = signal<FileChip[]>([]);
/** Said under the composer: an upload that failed, a file already attached. */
export const attachNote = signal<string | null>(null);
export const attachBusy = signal(false);
const MAX_ATTACH = 10;

export function addPending(chip: FileChip): void {
  if (pendingFiles().some((f) => f.id === chip.id)) {
    attachNote.set(`${chip.name} is already attached to this question.`);
    return;
  }
  if (pendingFiles().length >= MAX_ATTACH) {
    attachNote.set(`At most ${MAX_ATTACH} files can go with one question.`);
    return;
  }
  batch(() => {
    pendingFiles.update((l) => [...l, chip]);
    attachNote.set(null);
  });
}

export function removePending(id: string): void {
  pendingFiles.update((l) => l.filter((f) => f.id !== id));
}

/** Asks the composer's text: a new turn at the end of the open thread (or a new thread). */
export function ask(): void {
  submit(draft().trim(), true);
}

/**
 * Asks `text` as a new turn without touching the composer: what the person was writing there, and the files they chose
 * for it, stay for their own question (spec 0228: an edited question asked in a branch or a new chat).
 */
export function askText(text: string): void {
  submit(text.trim(), false);
}

function submit(q: string, fromComposer: boolean): void {
  if (q === "" || running() || !canAsk()) return;
  const files = fromComposer ? pendingFiles() : [];
  const turn = { ...fresh(q), files };
  const attach = files.map((f) => f.id);
  batch(() => {
    current.update((th) =>
      th === null
        ? { id: null, title: q, role: "owner", people: [], turns: [turn], origin: null, carried: null, forks: [], sides: [] }
        : { ...th, turns: [...th.turns, turn] },
    );
    if (fromComposer) {
      draft.set("");
      pendingFiles.set([]);
      attachNote.set(null);
    }
    hintSeen.set(true);
    evidence.set(null);
    askNote.set(null);
  });
  const change = fromComposer ? pendingChange() : null;
  if (change !== null) {
    batch(() => {
      changeFor.update((m) => ({ ...m, [turn.id]: { ...change, busy: false, error: null, saved: null } }));
      pendingChange.set(null);
    });
  }
  void stream(turn.id, q, attach, (e) => refusedAsk(turn.id, q, files, e));
}

/**
 * The server would not start the answer: the person has the most answers running at once (spec 0230 rule 4). The turn
 * goes and the question goes back to the composer, with the line under it; if the composer has something else in it
 * meanwhile, the turn stays and says why instead.
 */
function refusedAsk(turnId: number, q: string, files: FileChip[], e: ApiError): void {
  const line = limitLine(e);
  const th = threadOfTurn(turnId);
  const onScreen = th !== null && th === current();
  if (!onScreen || draft().trim() !== "" || pendingFiles().length > 0) {
    patch(turnId, (t) => ({ ...t, status: "error", error: line, broken: false }));
    return;
  }
  batch(() => {
    current.update((c) => {
      if (c === null) return c;
      const turns = c.turns.filter((t) => t.id !== turnId);
      // A new conversation that never got its thread is the empty Ask screen again.
      return turns.length === 0 && c.id === null ? null : { ...c, turns };
    });
    changeFor.update((m) => {
      if (!(turnId in m)) return m;
      const next = { ...m };
      delete next[turnId];
      return next;
    });
    draft.set(q);
    pendingFiles.set(files);
    askNote.set(line);
  });
}

/** A turn asked again (Try again) that the server would not start: it says why, and Try again stays. */
function refusedAgain(turnId: number, e: ApiError): void {
  patch(turnId, (t) => ({ ...t, status: "error", error: limitLine(e), broken: false }));
}

/**
 * "Try again" replaces a failed or stopped turn in place; "Ask again" on a finished answer
 * asks the same question as a new turn (the server keeps both).
 */
export function reask(turnId: number): void {
  const th = current();
  if (th === null || running() || !canAsk()) return;
  const turn = th.turns.find((t) => t.id === turnId);
  if (!turn) return;
  if (turn.status === "error" || turn.status === "stopped") {
    if (turn.broken) {
      void recoverThenAsk(turnId);
      return;
    }
    batch(() => {
      patch(turnId, (t) => ({ ...fresh(t.question), id: t.id, files: t.files, filesHidden: t.filesHidden }));
      evidence.set(null);
    });
    void stream(turnId, turn.question, turn.files.map((f) => f.id), (e) => refusedAgain(turnId, e));
    return;
  }
  draft.set(turn.question);
  ask();
}

// --- A broken stream, read back from the server (spec 0219) ---------------------------------------------------

const recovering = new Set<number>();

/** The stored turn a broken local turn became: the same server id, or the last saved turn that asked the same words. */
function savedFor(d: ThreadDetail, t: Turn): StoredTurn | null {
  const stored = d.turns.filter((x) => !("hidden" in x && x.hidden)) as StoredTurn[];
  if (t.serverId !== null) return stored.find((x) => x.id === t.serverId) ?? null;
  const taken = new Set((threadById(d.id)?.turns ?? []).map((x) => x.serverId).filter((x): x is string => x !== null));
  const finished = (x: StoredTurn) => x.steps.some((e) => TERMINAL.has(e.event));
  for (let i = stored.length - 1; i >= 0; i--) {
    const x = stored[i];
    if (!taken.has(x.id) && x.message === t.question && finished(x)) return x;
  }
  return null;
}

/**
 * Reads the turn's thread from the server and, if the broken turn was saved there, shows the saved answer in its place.
 * If its run is still working on the server, the answer is followed again instead (spec 0230 rule 3). True when either
 * happened. A failure (still offline, nothing saved yet) leaves the turn as it was.
 */
export async function recoverTurn(turnId: number): Promise<boolean> {
  const threadId = threadOfTurn(turnId)?.id ?? null;
  const t = findTurn(turnId);
  if (threadId === null || !t || !t.broken || recovering.has(turnId)) return false;
  recovering.add(turnId);
  try {
    const d = await api.thread(threadId);
    const now = findTurn(turnId);
    if (threadOfTurn(turnId)?.id !== threadId || !now || !now.broken) return false;
    const stored = savedFor(d, now);
    if (stored !== null) {
      const saved = fromStored(stored);
      patch(turnId, (x) => ({ ...saved, id: x.id, elapsedMs: x.elapsedMs }));
      void refreshThreads();
      return true;
    }
    if (d.running === true && !streams.has(threadId)) {
      const n = (reattached.get(turnId) ?? 0) + 1;
      if (n > MAX_REATTACH) return false;
      reattached.set(turnId, n);
      void attachRun(threadId, now.question, turnId);
      return true;
    }
    return false;
  } catch (_) {
    return false;
  } finally {
    recovering.delete(turnId);
  }
}

/** "Try again" on a turn whose stream broke: the saved answer if the server has one, else the question again. */
async function recoverThenAsk(turnId: number): Promise<void> {
  patch(turnId, (t) => ({ ...t, status: "working", error: null }));
  if (await recoverTurn(turnId)) return;
  const t = findTurn(turnId);
  if (!t || t.status !== "working" || !t.broken) return;
  batch(() => {
    patch(turnId, (x) => ({ ...fresh(x.question), id: x.id, files: x.files, filesHidden: x.filesHidden }));
    evidence.set(null);
  });
  void stream(turnId, t.question, t.files.map((f) => f.id), (e) => refusedAgain(turnId, e));
}

/** Every turn of the open thread whose stream broke is read back (the person came back to the tab). */
export function recoverBroken(): void {
  for (const t of current()?.turns ?? []) if (t.broken && t.status === "error") void recoverTurn(t.id);
}

/**
 * The person came back after a while: the open thread is read again when nothing is running, so answers given and
 * turns asked meanwhile (by someone it is shared with) show. Turns kept on screen keep their local ids.
 */
export async function refreshOpenThread(): Promise<void> {
  const th = current();
  if (!th?.id || running()) return;
  const id = th.id;
  try {
    const d = await api.thread(id);
    const now = current();
    if (now?.id !== id || running() || now.turns.length > d.turns.length) return;
    const next = fromDetail(d);
    current.set({
      ...next,
      // A turn already on screen stays as it is (what is open on it stays put); new and recovered ones come from the server.
      turns: next.turns.map((t, i) => {
        const old = now.turns[i];
        if (!old) return t;
        if (old.serverId !== null && old.serverId === t.serverId) return old;
        return { ...t, id: old.id };
      }),
    });
  } catch (_) {
    // What is on screen stays.
  }
}

// --- A question kept while the person signs in again (spec 0219) ---------------------------------------------

interface Held {
  person: string;
  text: string;
  files: FileChip[];
}
let held: Held | null = null;

/** What is kept for whom, if anything (for tests of this module and the sign-in card). */
export const heldQuestion = (): { person: string; text: string; files: number } | null =>
  held === null ? null : { person: held.person, text: held.text, files: held.files.length };

/**
 * The session ended: keep, in memory only, what the person was asking (the composer's text, or the question that
 * was being sent when the server refused it) and its attached files, for that person.
 */
export function holdForSignIn(person: string): void {
  let text = draft();
  let files = pendingFiles();
  const last = current()?.turns.at(-1);
  if (text.trim() === "" && last && !last.hidden && last.asker === null && last.serverId === null && (last.status === "working" || last.status === "error")) {
    text = last.question;
    files = last.files;
  }
  held = text.trim() === "" && files.length === 0 ? null : { person, text, files };
}

/** After signing in: the kept question comes back to the composer for the same person; anyone else never sees it. */
export function restoreHeld(person: string): void {
  const h = held;
  held = null;
  if (h === null || h.person !== person) return;
  batch(() => {
    draft.set(h.text);
    pendingFiles.set(h.files);
    attachNote.set("Your question was kept. Send it when you're ready.");
  });
}

/** Signing out forgets the kept question. */
export function dropHeld(): void {
  held = null;
}

/**
 * The Stop button (spec 0230 rule 2): asks the server to stop the run, then closes the stream here. What already arrived
 * stays on screen and the turn says it was stopped. When the server answers that the answer is already being saved
 * (409 `finishing`), the stream is left open and the answer arrives.
 */
export async function stop(): Promise<void> {
  await stopLast(current());
}

/** Stop in the side chat's panel: the same as Stop in the thread on screen (spec 0232). */
export async function stopSide(): Promise<void> {
  await stopLast(sideThread());
}

async function stopLast(th: Thread | null): Promise<void> {
  const last = th?.turns.at(-1);
  if (!th || !last || last.status !== "working") return;
  const turnId = last.id;
  const id = th.id;
  if (id !== null && streams.has(id)) {
    try {
      await api.stopThread(id);
    } catch (e) {
      if (e instanceof ApiError && e.status === 409 && e.code === "finishing") return;
      // Anything else (offline, no run there any more): the stream here is closed all the same.
    }
  }
  const ctl = turnCtl.get(turnId) ?? (id !== null ? streams.get(id)?.ctl : undefined);
  ctl?.abort();
}

export function toggleSteps(turnId: number): void {
  patch(turnId, (x) => ({ ...x, stepsOpen: !x.stepsOpen }));
}

/** "New question": back to the empty state. The running stream, if any, is stopped. */
export function newThread(): void {
  clearThread();
}

export function resetThreads(): void {
  // Signing out: every stream stops here (the server keeps the runs; the next sign-in follows them again).
  epoch++;
  for (const l of streams.values()) l.ctl.abort();
  for (const c of turnCtl.values()) c.abort();
  streams.clear();
  turnCtl.clear();
  turnGen.clear();
  cache.clear();
  reattached.clear();
  hooks.reset?.();
  run++;
  sideRun++;
  askOnOpen = null;
  batch(() => {
    threads.set([]);
    current.set(null);
    sideThread.set(null);
    sideLoad.set("idle");
    sideLoadError.set(null);
    sideDraft.set("");
    sideNote.set(null);
    draft.set("");
    hintSeen.set(false);
    evidence.set(null);
    threadLoad.set("idle");
    threadLoadError.set(null);
    corrections.set({});
    pendingFiles.set([]);
    attachNote.set(null);
    changeFor.set({});
    pendingChange.set(null);
    live.set({});
    endedAt.set({});
    askNote.set(null);
  });
}

// ---------------------------------------------------------------------------------------
// Side chats (spec 0232): the one open in the panel

/** The side chat in the panel is answering (the thread on screen answering does not count: each has its own composer). */
export const sideRunning = computed(() => sideThread()?.turns.at(-1)?.status === "working");
/** Viewers of the main conversation read its side chats but do not ask in them. */
export const canAskSide = computed(() => {
  const s = sideThread();
  return s !== null && s.role !== "viewer";
});

/** The side chat in the panel is put away: one that is answering is kept, so its answer keeps coming (spec 0230). */
function leaveSide(): void {
  const s = sideThread();
  if (s?.id && streams.has(s.id)) cache.set(s.id, s);
}

/** Closes the panel's side chat (its answer, if one is coming, goes on in the cache). */
export function dropSide(): void {
  leaveSide();
  sideRun++;
  batch(() => {
    sideThread.set(null);
    sideLoad.set("idle");
    sideLoadError.set(null);
    sideDraft.set("");
    sideNote.set(null);
  });
}

/**
 * A new side chat on the turn `anchor` of the thread on screen, shown at once: it is made on the server by its first
 * question. Its audience and roles are the main conversation's.
 */
export function startSide(anchor: Turn): void {
  const th = current();
  if (!th?.id || anchor.serverId === null) return;
  const index = th.turns.findIndex((t) => t.id === anchor.id);
  leaveSide();
  sideRun++;
  batch(() => {
    sideThread.set({
      id: null,
      title: "",
      role: th.role,
      people: th.people,
      turns: [],
      origin: { kind: "side", parent: th.id ?? "", turn: anchor.serverId ?? "", at_index: Math.max(0, index), parent_title: th.title },
      carried: null,
      forks: [],
      sides: [],
    });
    sideLoad.set("idle");
    sideLoadError.set(null);
    sideDraft.set("");
    sideNote.set(null);
  });
}

/**
 * Opens the side chat `id` in the panel (an address, a chip). One that is answering in this page opens from the cache as it
 * stands; otherwise it is read from the server, and a run of the person's working there is followed again.
 */
export async function loadSide(id: string): Promise<void> {
  if (sideThread()?.id === id) return;
  if (sideLoad() === "loading" && loadingSide === id) return;
  leaveSide();
  const mine = ++sideRun;
  const kept = cache.get(id);
  if (kept && streams.has(id)) {
    cache.delete(id);
    batch(() => {
      sideThread.set(kept);
      sideLoad.set("idle");
      sideLoadError.set(null);
      sideNote.set(null);
    });
    return;
  }
  cache.delete(id);
  loadingSide = id;
  batch(() => {
    sideThread.set(null);
    sideLoad.set("loading");
    sideLoadError.set(null);
    sideDraft.set("");
    sideNote.set(null);
  });
  try {
    const d = await api.thread(id);
    if (mine !== sideRun) return;
    const origin = d.origin ?? null;
    if (origin === null || origin.kind !== "side") {
      // Not a side chat: there is nothing to show in the panel.
      batch(() => {
        sideLoad.set("missing");
        sideLoadError.set(null);
      });
      return;
    }
    const attached = cache.get(id);
    batch(() => {
      if (attached && streams.has(id)) {
        cache.delete(id);
        sideThread.set(attached);
      } else sideThread.set(fromDetail(d));
      sideLoad.set("idle");
    });
    // The address names another conversation: the side chat's own main conversation is the one on screen.
    const l = location();
    if (l.screen === "ask" && l.thread !== origin.parent) replace({ screen: "ask", branch: null, thread: origin.parent, side: id });
    if (d.running === true && !streams.has(id)) hooks.running?.();
  } catch (e) {
    if (mine !== sideRun) return;
    batch(() => {
      sideLoad.set(e instanceof ApiError && e.status === 404 ? "missing" : "error");
      sideLoadError.set(describeError(e));
    });
  } finally {
    if (loadingSide === id) loadingSide = null;
  }
}

/** Asks the side chat's composer text in the panel's side chat (made on the server by its first question). */
export function askSide(): void {
  const s = sideThread();
  const q = sideDraft().trim();
  if (s === null || q === "" || sideRunning() || !canAskSide()) return;
  const turn = fresh(q);
  batch(() => {
    sideThread.update((c) => (c === null ? c : { ...c, turns: [...c.turns, turn] }));
    sideDraft.set("");
    sideNote.set(null);
  });
  void stream(turn.id, q, [], (e) => refusedSide(turn.id, q, e));
}

/** The server would not start the side chat's answer (the most answers at once): the question goes back to its composer. */
function refusedSide(turnId: number, q: string, e: ApiError): void {
  const line = limitLine(e);
  const s = sideThread();
  if (s === null || !s.turns.some((t) => t.id === turnId) || sideDraft().trim() !== "") {
    patch(turnId, (t) => ({ ...t, status: "error", error: line, broken: false }));
    return;
  }
  batch(() => {
    sideThread.update((c) => (c === null ? c : { ...c, turns: c.turns.filter((t) => t.id !== turnId) }));
    sideDraft.set(q);
    sideNote.set(line);
  });
}

/** "Try again" on a side chat's turn that failed or was stopped: asked again in place. */
export function reaskSide(turnId: number): void {
  const s = sideThread();
  if (s === null || sideRunning() || !canAskSide()) return;
  const turn = s.turns.find((t) => t.id === turnId);
  if (!turn || (turn.status !== "error" && turn.status !== "stopped")) return;
  if (turn.broken) {
    void recoverThenAsk(turnId);
    return;
  }
  patch(turnId, (t) => ({ ...fresh(t.question), id: t.id }));
  void stream(turnId, turn.question, [], (e) => refusedAgain(turnId, e));
}

/** The side chats of `parent` are read again (their chips count turns and say which are answering). */
export async function refreshSides(parent: string): Promise<void> {
  if (threadById(parent) === null) return;
  try {
    const d = await api.thread(parent);
    patchThread(parent, (th) => ({ ...th, sides: d.sides ?? th.sides }));
  } catch (_) {
    // The chips keep what they had.
  }
}

/** A turn the server stored in `thread` outside an ask (Bring back, spec 0232) goes at its end, once. */
export function addStoredTurn(thread: string, stored: StoredTurn): void {
  patchThread(thread, (th) => (th.turns.some((t) => t.serverId === stored.id) ? th : { ...th, turns: [...th.turns, fromStored(stored)] }));
  void refreshThreads();
}

// ---------------------------------------------------------------------------------------
// Evidence

/** Opens the evidence panel at a citation (null opens it at the top). */
export function showEvidence(turnId: number, index: number | null): void {
  evidence.set({ turn: turnId, index });
}

export function closeEvidence(): void {
  evidence.set(null);
}

// ---------------------------------------------------------------------------------------
// Capture offer

export function toggleCaptureConfidential(turnId: number): void {
  patch(turnId, (t) => (t.capture ? { ...t, capture: { ...t.capture, confidential: !t.capture.confidential } } : t));
}

export async function saveCapture(turnId: number): Promise<void> {
  const cap = turnById(turnId)?.capture;
  if (!cap || cap.status !== "offered") return;
  patch(turnId, (t) => (t.capture ? { ...t, capture: { ...t.capture, status: "saving", error: null } } : t));
  try {
    await api.saveCapture(cap.id, cap.confidential);
    patch(turnId, (t) => (t.capture ? { ...t, capture: { ...t.capture, status: "saved" } } : t));
  } catch (e) {
    patch(turnId, (t) =>
      t.capture ? { ...t, capture: { ...t.capture, status: "offered", error: describeError(e) } } : t,
    );
  }
}

export async function dismissCapture(turnId: number): Promise<void> {
  const cap = turnById(turnId)?.capture;
  if (!cap || cap.status !== "offered") return;
  try {
    await api.dismissCapture(cap.id);
    patch(turnId, (t) => ({ ...t, capture: null }));
  } catch (e) {
    patch(turnId, (t) => (t.capture ? { ...t, capture: { ...t.capture, error: describeError(e) } } : t));
  }
}

// ---------------------------------------------------------------------------------------
// "This is wrong"

export interface Correction {
  /** Where the form is open: under the source cards, or inside the evidence panel. */
  open: "cards" | "panel" | null;
  text: string;
  confidential: boolean;
  busy: boolean;
  error: string | null;
  done: boolean;
}

/** Keyed `turn:citation`. */
export const corrections = signal<Record<string, Correction>>({});
export const corrKey = (turn: number, index: number) => `${turn}:${index}`;
const blank: Correction = { open: null, text: "", confidential: false, busy: false, error: null, done: false };
export const correctionFor = (turn: number, index: number): Correction => corrections()[corrKey(turn, index)] ?? blank;

function setCorrection(turn: number, index: number, fn: (c: Correction) => Correction): void {
  const k = corrKey(turn, index);
  corrections.update((m) => ({ ...m, [k]: fn(m[k] ?? blank) }));
}

export function openCorrection(turn: number, index: number, where: "cards" | "panel"): void {
  setCorrection(turn, index, (c) => ({ ...c, open: where, error: null }));
}

export function closeCorrection(turn: number, index: number): void {
  setCorrection(turn, index, (c) => ({ ...c, open: null, error: null }));
}

export function editCorrection(turn: number, index: number, patchFields: Partial<Pick<Correction, "text" | "confidential">>): void {
  setCorrection(turn, index, (c) => ({ ...c, ...patchFields }));
}

export async function submitCorrection(turnId: number, index: number): Promise<void> {
  const turn = turnById(turnId);
  const cite = turn?.answer?.citations.find((c) => c.index === index);
  const c = correctionFor(turnId, index);
  if (!turn || !cite || c.busy || c.text.trim() === "") return;
  if (turn.serverId === null) {
    setCorrection(turnId, index, (x) => ({ ...x, error: "This answer is still being saved. Try again in a moment." }));
    return;
  }
  setCorrection(turnId, index, (x) => ({ ...x, busy: true, error: null }));
  try {
    await api.correct(turn.serverId, cite.claim, c.text.trim(), c.confidential);
    setCorrection(turnId, index, (x) => ({ ...x, busy: false, done: true, open: null }));
  } catch (e) {
    setCorrection(turnId, index, (x) => ({ ...x, busy: false, error: describeError(e) }));
  }
}

// ---------------------------------------------------------------------------------------
// Helpful / not helpful

export async function rateTurn(turnId: number, rating: Rating): Promise<void> {
  const turn = turnById(turnId);
  if (!turn || turn.serverId === null || turn.feedback.rating === rating) return;
  const prev = turn.feedback;
  patch(turnId, (t) => ({
    ...t,
    feedback: { ...t.feedback, rating, error: null, sent: false, commentOpen: rating === "not_helpful" },
  }));
  try {
    await api.rate(turn.serverId, rating);
  } catch (e) {
    patch(turnId, (t) => ({ ...t, feedback: { ...prev, error: describeError(e) } }));
  }
}

export function editComment(turnId: number, comment: string): void {
  patch(turnId, (t) => ({ ...t, feedback: { ...t.feedback, comment } }));
}

export async function sendComment(turnId: number): Promise<void> {
  const turn = turnById(turnId);
  if (!turn || turn.serverId === null || turn.feedback.rating === null) return;
  const text = turn.feedback.comment.trim();
  if (text === "") {
    patch(turnId, (t) => ({ ...t, feedback: { ...t.feedback, commentOpen: false } }));
    return;
  }
  try {
    await api.rate(turn.serverId, turn.feedback.rating, text);
    patch(turnId, (t) => ({ ...t, feedback: { ...t.feedback, sent: true, commentOpen: false, error: null } }));
  } catch (e) {
    patch(turnId, (t) => ({ ...t, feedback: { ...t.feedback, error: describeError(e) } }));
  }
}

// ---------------------------------------------------------------------------------------
// Words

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

/**
 * The part of a step's detail worth a second line: what is specific to it. The server words a detail as a sentence of its
 * own ("Loading the summary for Tallyworks", "Following related knowledge"); the title above it already says the same
 * thing in fewer words, so the sentence is cut down to what it adds ("Tallyworks"), and a sentence that adds nothing
 * ("Writing the answer" under "Writing the answer") is dropped. Null: nothing to show.
 */
export function stepDetail(tool: string, detail: string): string | null {
  let d = detail.trim().replace(/\s+/g, " ");
  if (d === "") return null;
  const add = (prefix: RegExp) => {
    d = d.replace(prefix, "").trim();
  };
  switch (tool) {
    case "load_pack":
      add(/^(loading|reading) the summary (for|of) /i);
      break;
    case "search":
      add(/^searching( what's recorded)?( for)? /i);
      break;
    case "walk_graph":
      add(/^following (related knowledge|connections)\.?$/i);
      break;
    case "check_conflicts":
      add(/^checking for (open )?disagreements\.?$/i);
      break;
    case "compose":
      add(/^writing the answer\.?$/i);
      break;
    default:
      break;
  }
  if (d === "") return null;
  // Whatever is left must not repeat the title.
  const words = (x: string) => x.toLowerCase().replace(/[^a-z0-9 ]/g, "").split(" ").filter(Boolean);
  const title = new Set(words(stepLabel(tool)));
  const rest = words(d);
  if (rest.length > 0 && rest.every((w) => title.has(w))) return null;
  return d.charAt(0).toUpperCase() + d.slice(1);
}
