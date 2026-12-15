// Ask threads. The server owns them (spec 0032/0033): the sidebar's Recent list is
// GET /v1/threads, a thread's address is /t/<id>, and a reload restores the conversation. This
// module keeps the one thread on screen (`current`), its turns with their streamed work and
// answers, and the small per-turn interactions: the capture offer, "this is wrong", ratings.
// Screens render this state; nothing here touches the screen.

import { batch, computed, signal } from "nsh";
import { ApiError, api, describeError, isAborted } from "../api";
import type {
  Answered,
  AskEvent,
  CaptureProposal,
  FileChip,
  HiddenTurn,
  Rating,
  StoredTurn,
  ThreadDetail,
  ThreadFork,
  ThreadOrigin,
  ThreadPerson,
  ThreadRole,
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
}

/** Recent: the server's list, newest activity first. */
export const threads = signal<ThreadSummary[]>([]);
/** The thread on screen, or null for the empty state (a new question starts a thread). */
export const current = signal<Thread | null>(null);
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
let controller: AbortController | null = null;
let run = 0;

export const activeThread = computed(() => current());
export const activeId = computed(() => current()?.id ?? null);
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
  }
}

const TERMINAL = new Set(["clarify", "answer", "unanswered", "noted", "error"]);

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
  };
  return t;
}

function hiddenTurn(h: HiddenTurn): Turn {
  return { ...fresh(""), hidden: true, asker: h.asker, at: h.at, status: "done", stepsOpen: false };
}

function patch(turnId: number, fn: (t: Turn) => Turn): void {
  current.update((th) => (th === null ? th : { ...th, turns: th.turns.map((t) => (t.id === turnId ? fn(t) : t)) }));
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
  try {
    const list = await api.threads();
    batch(() => {
      threads.set(list);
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

/** Opens a thread from the server (an address, a Recent row). */
export async function openThread(id: string): Promise<void> {
  if (current()?.id === id) return;
  controller?.abort();
  const mine = ++run;
  batch(() => {
    current.set(null);
    evidence.set(null);
    threadLoad.set("loading");
    threadLoadError.set(null);
  });
  try {
    const d = await api.thread(id);
    if (mine !== run) return;
    batch(() => {
      current.set(fromDetail(d));
      threadLoad.set("idle");
    });
    const waiting = takeAskOnOpen(id);
    if (waiting !== null) askText(waiting);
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
  controller?.abort();
  run++;
  batch(() => {
    current.set(null);
    evidence.set(null);
    draft.set("");
    pendingFiles.set([]);
    attachNote.set(null);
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

async function ensureThread(title: string): Promise<string> {
  const th = current();
  if (th?.id) return th.id;
  const made = await api.createThread();
  batch(() => {
    current.update((c) => (c ? { ...c, id: made.id, title: made.title || title } : c));
    threads.update((l) => [{ ...made, title: made.title || title }, ...l.filter((x) => x.id !== made.id)]);
  });
  // A document open in the panel beside the chat stays open (spec 0212).
  const doc = location().screen === "ask" ? (location().doc ?? null) : null;
  replace({ screen: "ask", branch: null, thread: made.id, doc });
  return made.id;
}

async function stream(turnId: number, message: string, attach: string[] = []): Promise<void> {
  const mine = ++run;
  const started = Date.now();
  controller?.abort();
  const ctl = new AbortController();
  controller = ctl;
  let terminal = false;
  const finish = (fn: (t: Turn) => Turn) => patch(turnId, (t) => fn({ ...t, elapsedMs: Date.now() - started }));
  const onEvent = (e: AskEvent) => {
    if (mine !== run) return;
    if (TERMINAL.has(e.event)) {
      terminal = true;
      batch(() => {
        finish((t) => applyEvent(t, e));
        if (e.event === "clarify") focusRequest.update((n) => n + 1);
      });
      if (e.event === "noted" && e.data.kind === "preference") void checkRemembered(turnId);
      return;
    }
    patch(turnId, (t) => applyEvent(t, e));
  };
  try {
    const id = await ensureThread(message);
    if (mine !== run) return;
    await api.askThread(id, message, onEvent, ctl.signal, attach);
    if (mine === run && !terminal) {
      finish((t) => ({ ...t, status: "error", error: "The connection dropped before the answer finished.", broken: true }));
      void recoverTurn(turnId);
    }
    if (mine === run) {
      void refreshThreads();
      if ((turnById(turnId)?.answer?.attachments_used ?? []).length > 0) void refreshFileRefs(turnId, id);
    }
  } catch (e) {
    if (mine !== run) return;
    // Everything that arrived stays; the error (or the stop) is added below it.
    if (isAborted(e)) finish((t) => ({ ...t, status: "stopped" }));
    else {
      // The question reached the server once the thread exists: the answer may be saved there even though the
      // stream broke (spec 0219). A refusal (4xx) was not answered, so there is nothing to read back.
      const reached = e instanceof ApiError && (e.status === 0 || e.status >= 500) && current()?.id != null;
      finish((t) => ({ ...t, status: "error", error: describeError(e), broken: reached }));
      if (reached) void recoverTurn(turnId);
    }
  } finally {
    if (controller === ctl) controller = null;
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
        ? { id: null, title: q, role: "owner", people: [], turns: [turn], origin: null, carried: null, forks: [] }
        : { ...th, turns: [...th.turns, turn] },
    );
    if (fromComposer) {
      draft.set("");
      pendingFiles.set([]);
      attachNote.set(null);
    }
    hintSeen.set(true);
    evidence.set(null);
  });
  const change = fromComposer ? pendingChange() : null;
  if (change !== null) {
    batch(() => {
      changeFor.update((m) => ({ ...m, [turn.id]: { ...change, busy: false, error: null, saved: null } }));
      pendingChange.set(null);
    });
  }
  void stream(turn.id, q, attach);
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
    void stream(turnId, turn.question, turn.files.map((f) => f.id));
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
  const taken = new Set((current()?.turns ?? []).map((x) => x.serverId).filter((x): x is string => x !== null));
  const finished = (x: StoredTurn) => x.steps.some((e) => TERMINAL.has(e.event));
  for (let i = stored.length - 1; i >= 0; i--) {
    const x = stored[i];
    if (!taken.has(x.id) && x.message === t.question && finished(x)) return x;
  }
  return null;
}

/**
 * Reads the open thread from the server and, if the broken turn was saved there, shows the saved answer in its place.
 * True when it did. A failure (still offline, nothing saved yet) leaves the turn as it was.
 */
export async function recoverTurn(turnId: number): Promise<boolean> {
  const threadId = current()?.id ?? null;
  const t = turnById(turnId);
  if (threadId === null || !t || !t.broken || recovering.has(turnId)) return false;
  recovering.add(turnId);
  try {
    const d = await api.thread(threadId);
    const now = turnById(turnId);
    if (current()?.id !== threadId || !now || !now.broken) return false;
    const stored = savedFor(d, now);
    if (stored === null) return false;
    const saved = fromStored(stored);
    patch(turnId, (x) => ({ ...saved, id: x.id, elapsedMs: x.elapsedMs }));
    void refreshThreads();
    return true;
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
  const t = turnById(turnId);
  if (!t || t.status !== "working" || !t.broken) return;
  batch(() => {
    patch(turnId, (x) => ({ ...fresh(x.question), id: x.id, files: x.files, filesHidden: x.filesHidden }));
    evidence.set(null);
  });
  void stream(turnId, t.question, t.files.map((f) => f.id));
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

/** The Stop button: aborts the request. What already arrived stays on screen. */
export function stop(): void {
  controller?.abort();
}

export function toggleSteps(turnId: number): void {
  patch(turnId, (x) => ({ ...x, stepsOpen: !x.stepsOpen }));
}

/** "New question": back to the empty state. The running stream, if any, is stopped. */
export function newThread(): void {
  clearThread();
}

export function resetThreads(): void {
  controller?.abort();
  run++;
  askOnOpen = null;
  batch(() => {
    threads.set([]);
    current.set(null);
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
  });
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
