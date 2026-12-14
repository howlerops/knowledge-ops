// Documents in the Vault, made from answers and edited in the app (spec 0207, routes of spec 0205).
//
// Two things live here. The save sheet: an answer, a block, or "New document" becomes a Vault document (`POST
// /v1/files/documents`, with the thread and message it came from). The open document: its text, the person's unsaved draft,
// an explicit "Save version" that sends the version it started from, the 409 `version_conflict` flow, the list of versions,
// reading, comparing and restoring one. The server decides every right (who may edit, what is kept); this module asks and
// says what the server answered.

import { batch, computed, signal, Storage } from "nsh";
import { api, ApiError, describeError } from "../api";
import type { Citation, DocKind, FileDetail, VersionRow, VersionText } from "../api";
import { answerAsMarkdown, blocksOf, tableToCsv } from "../blocks/model";
import type { Block, ChartBlock, TableBlock } from "../blocks/model";
import { chartText, editKindOf, emptyText } from "../blocks/doc";
import type { EditKind } from "../blocks/doc";
import { blockMarkdownWithSources, chartWithSources, markdownWithSources, tableWithSources } from "../blocks/sources";
import type { SourceRef } from "../blocks/sources";
import { toast } from "../ui/Toast";
import { chipOf, detail, items, loadDetail, loadList, openFile, placements } from "./vault";
import { go, location } from "./router";
import { focusRequest } from "./shell";
import {
  addPending,
  ask,
  canAsk,
  changeFor,
  current,
  draft as composerDraft,
  newThread,
  pendingChange,
  pendingFiles,
  running,
  turnById,
} from "./thread";
import type { ChangeFor, Turn } from "./thread";

// --- Names ---------------------------------------------------------------------------------------------

/** A name for a document from the question it answers: no question mark, at most 60 characters, cut at a word. */
export function suggestName(question: string, fallback = "Answer"): string {
  const t = question
    .replace(/\s+/g, " ")
    .replace(/[?!.\s]+$/, "")
    .trim();
  if (t === "") return fallback;
  if (t.length <= 60) return t;
  const cut = t.slice(0, 60);
  const at = cut.lastIndexOf(" ");
  return (at > 30 ? cut.slice(0, at) : cut).trim();
}

// --- The save sheet -------------------------------------------------------------------------------------

export interface SaveDraft {
  /** What is being saved: the whole answer, one block, or a new empty document. */
  source: "answer" | "block" | "new";
  turn: number | null;
  blockId: string | null;
  kind: DocKind;
  /** Text of the document. For a new document it is filled from the chosen kind. */
  text: string;
  name: string;
  placement: string;
  note: string;
  busy: boolean;
  error: string | null;
  origin: { thread: string; message: string } | null;
  /** The sheet says what is saved ("The whole answer", "A table"). */
  what: string;
}

export const saveDraft = signal<SaveDraft | null>(null);

// --- Saved chips (spec 0212, item 2) ----------------------------------------------------------------------
//
// "Saved in the Vault: name" on an answer comes from the server, never from this session's memory: on opening a thread,
// `GET /v1/files?origin_thread=<id>` lists the documents made from it that this person may read, each with the message it
// came from. After a reload, on another device, or once a document is erased (it is no longer listed), the chips are what
// the server says.

/** A document made from an answer of the open thread. */
export interface SavedDoc {
  id: string;
  name: string;
  /** The server's id of the answer (turn) it was made from. */
  message: string;
  kind: DocKind | null;
}

export const savedDocs = signal<{ thread: string | null; items: SavedDoc[] }>({ thread: null, items: [] });
let savedRun = 0;
/** At most this many pages of 200 are read for one thread (a thread with more documents shows the first ones). */
const SAVED_PAGES = 5;

/** Reads the documents made from a thread (null: none open). A failure keeps what was shown. */
export async function loadSavedDocs(thread: string | null): Promise<void> {
  const mine = ++savedRun;
  if (thread === null) {
    savedDocs.set({ thread: null, items: [] });
    return;
  }
  if (savedDocs().thread !== thread) savedDocs.set({ thread, items: [] });
  try {
    const out: SavedDoc[] = [];
    let cursor: string | null = null;
    for (let page = 0; page < SAVED_PAGES; page++) {
      const p = await api.files({ originThread: thread, sort: "oldest", limit: 200, cursor });
      for (const it of p.items) {
        const o = it.origin;
        // The server names the origin only for a thread this person can read; a row of another thread is not this one's.
        if (o && o.thread === thread && !out.some((x) => x.id === it.id)) out.push({ id: it.id, name: it.name, message: o.message, kind: it.kind ?? null });
      }
      if (!p.next_cursor) break;
      cursor = p.next_cursor;
    }
    if (mine !== savedRun) return;
    savedDocs.set({ thread, items: out });
  } catch (_) {
    // No vault, or the list could not be read: the chips are left as they were.
  }
}

/** The documents made from one answer, by the server's id of the turn. */
export function savedFor(message: string | null): SavedDoc[] {
  if (message === null) return [];
  return savedDocs().items.filter((d) => d.message === message);
}

function originOf(turn: number): { thread: string; message: string } | null {
  const t = turnById(turn);
  const th = current()?.id;
  return t?.serverId && th ? { thread: th, message: t.serverId } : null;
}

export function openSaveAnswer(turn: number): void {
  const t = turnById(turn);
  if (!t?.answer) return;
  saveDraft.set({
    source: "answer",
    turn,
    blockId: null,
    kind: "markdown",
    text: markdownWithSources(answerAsMarkdown(t.answer.text), t.answer.citations),
    name: suggestName(t.question),
    placement: "personal",
    note: "",
    busy: false,
    error: null,
    origin: originOf(turn),
    what: "The whole answer, as a Markdown document",
  });
}

/**
 * A block as a document: a table as CSV, a chart as its JSON, figures and steps as Markdown. With the answer's citations
 * (spec 0212) a chart keeps its `cite` arrays and a `sources` list, a table a trailing "Sources" column and Markdown a
 * "Sources" list: what each number pointed to, so the document still says where its numbers came from.
 */
export function blockDocument(b: Block, citations: Citation[] = []): { kind: DocKind; text: string; what: string } {
  switch (b.type) {
    case "table":
      return { kind: "table", text: tableWithSources(b as TableBlock, citations), what: "This table, as a table document (CSV)" };
    case "chart":
      return { kind: "chart", text: chartWithSources(b as ChartBlock, citations), what: "This chart, as a chart document" };
    case "figures":
      return { kind: "markdown", text: blockMarkdownWithSources(b, citations), what: "These figures, as a Markdown document" };
    case "steps":
      return { kind: "markdown", text: blockMarkdownWithSources(b, citations), what: "These steps, as a Markdown document" };
  }
}

export function openSaveBlock(turn: number, b: Block): void {
  const t = turnById(turn);
  if (!t) return;
  const doc = blockDocument(b, t.answer?.citations ?? []);
  saveDraft.set({
    source: "block",
    turn,
    blockId: b.id || b.type,
    kind: doc.kind,
    text: doc.text,
    name: b.title && b.title.trim() !== "" ? suggestName(b.title) : suggestName(t.question),
    placement: "personal",
    note: "",
    busy: false,
    error: null,
    origin: originOf(turn),
    what: doc.what,
  });
}

/** "New document" in the Vault: an empty Markdown, table or chart document. */
export function openNewDocument(): void {
  saveDraft.set({
    source: "new",
    turn: null,
    blockId: null,
    kind: "markdown",
    text: emptyText("markdown"),
    name: "",
    placement: "personal",
    note: "",
    busy: false,
    error: null,
    origin: null,
    what: "An empty document",
  });
}

export function patchSave(p: Partial<SaveDraft>): void {
  saveDraft.update((d) => (d === null ? d : { ...d, ...p }));
}

export function chooseNewKind(kind: DocKind): void {
  patchSave({ kind, text: emptyText(kind) });
}

export function closeSave(): void {
  saveDraft.set(null);
}

/** Where a saved document can go: only the person, or a team. */
export function savePlacements(): { id: string; label: string }[] {
  return placements().filter((p) => p.id === "personal" || p.id.startsWith("team:"));
}

export async function confirmSave(): Promise<void> {
  const d = saveDraft();
  if (d === null || d.busy) return;
  if (d.name.trim() === "") {
    patchSave({ error: "Give the document a name." });
    return;
  }
  patchSave({ busy: true, error: null });
  try {
    const made = await api.createDocument({
      name: d.name.trim(),
      kind: d.kind,
      text: d.text,
      placement: d.placement,
      ...(d.note.trim() !== "" ? { note: d.note.trim() } : {}),
      ...(d.origin ? { origin: d.origin } : {}),
    });
    batch(() => {
      // The server's own row, until the list is read again: the same thing the next read of the list says.
      const o = made.origin ?? d.origin;
      if (o && savedDocs().thread === o.thread && !savedDocs().items.some((x) => x.id === made.id)) {
        savedDocs.update((s) => ({ ...s, items: [...s.items, { id: made.id, name: made.name, message: o.message, kind: made.kind ?? d.kind }] }));
      }
      saveDraft.set(null);
    });
    toast({ title: "Saved to the Vault", description: made.name, kind: "success" });
    if (d.origin) void loadSavedDocs(d.origin.thread);
    if (items() !== null) void loadList();
    if (d.source === "new") openFile(made.id);
  } catch (e) {
    patchSave({ busy: false, error: saveRefusal(e) });
  }
}

function saveRefusal(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.code === "unknown_origin") return `${e.message}. You can still save it without the link to the conversation.`;
    if (e.status === 501) return "This workspace has no file vault set up.";
  }
  return describeError(e);
}

// --- The open document ------------------------------------------------------------------------------------

/** A text file a person's browser can show for a version: what is read, and the row that goes with it. */
export interface Viewing {
  row: VersionRow;
  text: string;
  /** "version" is one of this document's versions; "theirs" is what someone saved meanwhile. */
  why: "version" | "theirs";
  compare: boolean;
}

export interface OpenDoc {
  id: string;
  name: string;
  mime: string;
  edit: EditKind;
  kind: DocKind | null;
  version: number;
  editable: boolean;
  /** Why it cannot be edited here, in words (empty when it can). */
  why: string;
  origin: { thread: string; message: string } | null;
  /** The text of version `version`, and what the person is editing. */
  base: string;
  draft: string;
  note: string;
  saving: boolean;
  error: string | null;
  notice: string | null;
  /** Someone else saved a newer version. `theirs` is that version once the person asks to see it. */
  conflict: { current: number; theirs: VersionText | null; loading: boolean } | null;
  versions: VersionRow[] | null;
  versionsOpen: boolean;
  versionsError: string | null;
  viewing: Viewing | null;
  busyVersion: number | null;
}

export const openDoc = signal<OpenDoc | null>(null);
/** The item of the open document (its name, rights, the chip that attaches it to a question). */
export const docDetail = signal<FileDetail | null>(null);

/** Whether this item is shown as a document: written in the app, or an uploaded text file the server says may be edited. */
export function isDocument(d: FileDetail): boolean {
  return d.kind != null || d.editable === true;
}

export function whyNot(d: FileDetail, edit: EditKind | null): string {
  if (d.editable === true) return "";
  if (edit === null) return "This file is not text (a PDF, an image or an office file), so it cannot be edited here. Only Markdown, plain text and CSV files can.";
  return "Only the person who made this document, or an admin, can edit it.";
}

// A draft is kept per person, per document and per version it started from, in memory and in the device's storage, so a
// sheet closed by accident, or a session that ends by itself, does not lose it. It is the person's: another person signed
// in on the same device never sees it, and signing out removes every draft from the device (spec 0219). Storage can be
// missing or refuse: every use is guarded and the page works without it.
const drafts = new Map<string, { version: number; text: string }>();
/** Every document draft's key starts with this; the person and the item follow. */
const DRAFT_PREFIX = "ko.doc-draft.";
/** Whose drafts are read and written: the person signed in, or nobody (then nothing is kept on the device). */
let draftOwner: string | null = null;
const KEY = (id: string): string | null => (draftOwner === null ? null : `${DRAFT_PREFIX}${draftOwner}.${id}`);
const DRAFT_LIMIT = 400_000;

/** The person whose drafts are kept (set on signing in, null on signing out). */
export function setDraftOwner(person: string | null): void {
  if (person !== draftOwner) drafts.clear();
  draftOwner = person;
}

/** Removes every document draft from the device, whoever wrote it, and from memory (signing out). */
export async function forgetAllDrafts(): Promise<void> {
  drafts.clear();
  try {
    const keys = await Storage.keys();
    await Promise.all(keys.filter((k) => k.startsWith(DRAFT_PREFIX)).map((k) => Storage.removeItem(k).catch(() => undefined)));
  } catch (_) {
    // no storage: nothing was kept there
  }
}

/** Storage.setItem / removeItem on this person's key, if there is a person; a refusal changes nothing here. */
function store(id: string, value: string | null): void {
  const k = KEY(id);
  if (k === null) return;
  try {
    void (value === null ? Storage.removeItem(k) : Storage.setItem(k, value)).catch(() => undefined);
  } catch (_) {
    // no storage
  }
}

function keepDraft(id: string, version: number, text: string, base: string): void {
  if (text === base) {
    drafts.delete(id);
    store(id, null);
    return;
  }
  drafts.set(id, { version, text });
  if (text.length > DRAFT_LIMIT) return;
  // A refusal leaves the copy in memory.
  store(id, JSON.stringify({ version, text }));
}

function forgetDraft(id: string): void {
  drafts.delete(id);
  store(id, null);
}

async function readDraft(id: string): Promise<{ version: number; text: string } | null> {
  const mem = drafts.get(id);
  if (mem) return mem;
  const k = KEY(id);
  if (k === null) return null;
  try {
    const raw = await Storage.getItem(k);
    if (!raw) return null;
    const v = JSON.parse(raw) as { version?: unknown; text?: unknown };
    if (typeof v.version === "number" && typeof v.text === "string") return { version: v.version, text: v.text };
  } catch (_) {
    // unreadable: no draft
  }
  return null;
}

let loadRun = 0;

/** Opens the document the Vault screen has loaded: its text, its version, and a draft kept from before. */
export async function loadDoc(d: FileDetail): Promise<void> {
  const mine = ++loadRun;
  const edit = editKindOf(d);
  if (edit === null) {
    openDoc.set(null);
    return;
  }
  try {
    const t = await api.fileText(d.id);
    if (mine !== loadRun) return;
    const base = t.text ?? "";
    const version = t.version ?? d.version ?? 1;
    const editable = (t.editable ?? d.editable) === true;
    const kept = editable ? await readDraft(d.id) : null;
    if (mine !== loadRun) return;
    const restored = kept !== null && kept.version === version && !sameText(edit, kept.text, base);
    if (kept !== null && !restored) forgetDraft(d.id);
    docDetail.set(d);
    openDoc.set({
      id: d.id,
      name: d.name,
      mime: d.mime,
      edit,
      kind: (t.kind ?? d.kind ?? null) as DocKind | null,
      version,
      editable,
      why: editable ? "" : whyNot({ ...d, editable }, edit),
      origin: t.origin ?? d.origin ?? null,
      base,
      draft: restored ? (kept as { text: string }).text : base,
      note: "",
      saving: false,
      error: null,
      notice: restored ? "Your unsaved changes from before were kept." : null,
      conflict: null,
      versions: null,
      versionsOpen: false,
      versionsError: null,
      viewing: null,
      busyVersion: null,
    });
  } catch (e) {
    if (mine !== loadRun) return;
    openDoc.set(null);
    toast({ title: "The document could not be opened", description: describeError(e), kind: "error" });
  }
}

export function closeDoc(): void {
  loadRun++;
  batch(() => {
    openDoc.set(null);
    docDetail.set(null);
  });
}

function patchDoc(p: Partial<OpenDoc>): void {
  openDoc.update((d) => (d === null ? d : { ...d, ...p }));
}

/**
 * Whether two texts are the same document. The Markdown editor writes a text back in its own form (a trailing line break is
 * dropped, `[1]` becomes `\\[1\\]`), so a text that only differs that way is not an edit and is not "unsaved".
 */
export function sameText(edit: EditKind, a: string, b: string): boolean {
  if (a === b) return true;
  if (edit === "markdown") {
    const plain = (t: string) => t.replace(/\\(?=[\\`*_{}[\]()#+\-.!|<>~])/g, "").trim();
    return plain(a) === plain(b);
  }
  if (edit === "plain") return a.trim() === b.trim();
  return false;
}

export const unsaved = (d: OpenDoc | null): boolean => d !== null && !sameText(d.edit, d.draft, d.base);

/** The editor changed the text. */
export function setDraft(text: string): void {
  const d = openDoc();
  if (d === null || !d.editable || sameText(d.edit, text, d.draft)) return;
  patchDoc({ draft: text, error: null, notice: null });
  keepDraft(d.id, d.version, text, d.base);
}

export function setNote(note: string): void {
  patchDoc({ note });
}

/** Throws away the edits since the last saved version. */
export function revertDraft(): void {
  const d = openDoc();
  if (d === null) return;
  forgetDraft(d.id);
  patchDoc({ draft: d.base, error: null, notice: "Your changes were dropped." });
}

function currentOf(e: unknown): number | null {
  if (!(e instanceof ApiError) || e.status !== 409 || e.code !== "version_conflict") return null;
  const n = (e.details as { current?: unknown } | undefined)?.current;
  return typeof n === "number" ? n : null;
}

function savedWords(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.code === "not_editable") return "This file cannot be edited here: only the person who made it or an admin can, and only text files.";
    if (e.code === "not_ready") return "The file's text has not been read yet. Try again in a moment.";
    if (e.code === "invalid_chart") return "The chart is not valid: its text must be one chart.";
    if (e.code === "note_too_long") return "The note is too long: at most 200 characters.";
    if (e.status === 403 || e.status === 404) return "You cannot save changes to this document. It may have been erased, or it is not yours.";
  }
  return describeError(e);
}

/** After a save or a restore: the server's item says which version this is. */
async function savedAs(id: string, version: number, text: string, note: string): Promise<void> {
  forgetDraft(id);
  patchDoc({ version, base: text, draft: text, note: "", saving: false, error: null, conflict: null, viewing: null, notice: note });
  const d = openDoc();
  if (d?.versions) void loadVersions(true);
  void refreshDetail(id);
  if (items() !== null) void loadList();
}

/** The item changed (a new version): the Vault's page reads it again, the panel's copy too. */
async function refreshDetail(id: string): Promise<void> {
  if (detail()?.id === id) await loadDetail(id, true);
  try {
    const d = await api.file(id);
    if (docDetail()?.id === id) docDetail.set(d);
  } catch (_) {
    // the copy kept is good enough for a name and a chip
  }
}

/** "Save version": the text as the next version, from the version the edit started at. */
export async function saveVersion(): Promise<void> {
  const d = openDoc();
  if (d === null || d.saving || !d.editable || !unsaved(d)) return;
  patchDoc({ saving: true, error: null });
  const text = d.draft;
  try {
    const out = await api.saveFileText(d.id, text, d.version, d.note.trim() === "" ? undefined : d.note.trim());
    await savedAs(d.id, out.version ?? d.version + 1, text, `Saved as version ${out.version ?? d.version + 1}.`);
    toast({ title: "Version saved", description: `Version ${out.version ?? d.version + 1}`, kind: "success" });
  } catch (e) {
    const cur = currentOf(e);
    if (cur !== null) patchDoc({ saving: false, conflict: { current: cur, theirs: null, loading: false } });
    else patchDoc({ saving: false, error: savedWords(e) });
  }
}

/** 409: reads the version someone saved meanwhile, to see it beside the draft. */
export async function seeTheirs(): Promise<void> {
  const d = openDoc();
  if (d === null || d.conflict === null) return;
  patchDoc({ conflict: { ...d.conflict, loading: true } });
  try {
    const v = await api.fileVersion(d.id, d.conflict.current);
    const c = openDoc()?.conflict;
    if (c) patchDoc({ conflict: { ...c, theirs: v, loading: false }, viewing: { row: v, text: v.text, why: "theirs", compare: true } });
  } catch (e) {
    const c = openDoc()?.conflict;
    if (c) patchDoc({ conflict: { ...c, loading: false }, error: e instanceof ApiError && e.code === "version_gone" ? "That version is no longer kept." : describeError(e) });
  }
}

/** 409: "Save mine as the next version": the same text, sent again on the version someone else saved. */
export async function saveMineOnTop(): Promise<void> {
  const d = openDoc();
  if (d === null || d.conflict === null || d.saving) return;
  patchDoc({ saving: true, error: null });
  const text = d.draft;
  try {
    const out = await api.saveFileText(d.id, text, d.conflict.current, d.note.trim() === "" ? undefined : d.note.trim());
    await savedAs(d.id, out.version ?? d.conflict.current + 1, text, `Saved as version ${out.version ?? d.conflict.current + 1}, on top of the version someone else saved.`);
    toast({ title: "Version saved", description: `Version ${out.version ?? d.conflict.current + 1}`, kind: "success" });
  } catch (e) {
    const cur = currentOf(e);
    if (cur !== null) patchDoc({ saving: false, conflict: { current: cur, theirs: null, loading: false }, viewing: null });
    else patchDoc({ saving: false, error: savedWords(e) });
  }
}

/** 409: "Discard mine": reads the document again and drops the draft. */
export async function discardMine(): Promise<void> {
  const d = openDoc();
  const det = docDetail();
  if (d === null) return;
  forgetDraft(d.id);
  if (det !== null && det.id === d.id) await loadDoc(det);
  else patchDoc({ draft: d.base, conflict: null });
  patchDoc({ notice: "Your changes were dropped. This is the latest version." });
}

// --- Versions ---------------------------------------------------------------------------------------------

export async function loadVersions(quiet = false): Promise<void> {
  const d = openDoc();
  if (d === null) return;
  if (!quiet) patchDoc({ versionsError: null });
  try {
    const rows = await api.fileVersions(d.id);
    if (openDoc()?.id === d.id) patchDoc(quiet ? { versions: rows } : { versions: rows, versionsError: null });
  } catch (e) {
    if (openDoc()?.id === d.id) patchDoc({ versionsError: describeError(e) });
  }
}

export function toggleVersions(): void {
  const d = openDoc();
  if (d === null) return;
  const open = !d.versionsOpen;
  patchDoc({ versionsOpen: open, ...(open ? {} : { viewing: null }) });
  if (open && d.versions === null) void loadVersions();
}

/** Opens a version read-only, optionally against the current one. */
export async function viewVersion(row: VersionRow, compare: boolean): Promise<void> {
  const d = openDoc();
  if (d === null) return;
  patchDoc({ busyVersion: row.n, error: null, versionsError: null });
  try {
    const v = await api.fileVersion(d.id, row.n);
    patchDoc({ viewing: { row: v, text: v.text, why: "version", compare }, busyVersion: null });
  } catch (e) {
    const gone = e instanceof ApiError && e.status === 410;
    patchDoc({
      busyVersion: null,
      versionsError: gone ? `Version ${row.n} is no longer kept: only the most recent versions are.` : describeError(e),
    });
    if (gone) void loadVersions(true);
  }
}

export function closeViewing(): void {
  patchDoc({ viewing: null });
}

/** Makes an old version the newest: a new version with the old text (history is never rewritten). */
export async function restore(n: number): Promise<void> {
  const d = openDoc();
  if (d === null || d.busyVersion !== null) return;
  patchDoc({ busyVersion: n, versionsError: null, error: null });
  try {
    const out = await api.restoreFileVersion(d.id, n, d.version);
    const t = await api.fileText(d.id);
    const newest = out.version ?? t.version ?? d.version + 1;
    forgetDraft(d.id);
    patchDoc({
      version: newest,
      base: t.text ?? "",
      draft: t.text ?? "",
      busyVersion: null,
      viewing: null,
      conflict: null,
      notice: `Version ${n} was restored as version ${newest}.`,
    });
    void loadVersions(true);
    void refreshDetail(d.id);
    if (items() !== null) void loadList();
    toast({ title: `Version ${n} restored`, kind: "success" });
  } catch (e) {
    const cur = currentOf(e);
    if (cur !== null) patchDoc({ busyVersion: null, conflict: { current: cur, theirs: null, loading: false } });
    else {
      const gone = e instanceof ApiError && e.status === 410;
      patchDoc({ busyVersion: null, versionsError: gone ? `Version ${n} is no longer kept.` : savedWords(e) });
    }
  }
}

// --- Ask about a document ------------------------------------------------------------------------------------

/** Starts a new conversation with this document attached. `instruction` is the change asked for ("" to only ask about it). */
export function askAboutDocument(instruction: string): void {
  const d = openDoc();
  const det = docDetail();
  if (d === null || det === null || det.id !== d.id) return;
  newThread();
  addPending(chipOf(det));
  if (instruction.trim() === "") {
    composerDraft.set(`Tell me about "${d.name}": `);
    pendingChange.set(null);
  } else {
    composerDraft.set(changeQuestion(d, instruction));
    pendingChange.set({ id: d.id, name: d.name, edit: d.edit, version: d.version });
  }
  go({ screen: "ask", branch: null, thread: null });
}

/** The question "Ask for a change" sends: the instruction, and what form the whole new document should come back in. */
function changeQuestion(d: OpenDoc, instruction: string): string {
  return `Change the document "${d.name}" as follows, and give me the whole new ${d.edit === "markdown" || d.edit === "plain" ? "text" : d.edit === "table" ? "table as a table block" : "chart as a chart block"}: ${instruction.trim()}`;
}

/**
 * In the panel beside the chat (spec 0212): "Ask about this" attaches the document to the question being written in this
 * thread, and leaves the words to the person.
 */
export function askAboutHere(): void {
  const d = openDoc();
  const det = docDetail();
  if (d === null || det === null || det.id !== d.id || !canAsk()) return;
  if (!pendingFiles().some((f) => f.id === det.id)) addPending(chipOf(det));
  if (composerDraft().trim() === "") composerDraft.set(`Tell me about "${d.name}": `);
  focusRequest.update((n) => n + 1);
}

/**
 * In the panel beside the chat (spec 0212): "Ask for a change" sends the turn at once in the same thread, with the document
 * attached. Whatever the person was writing in the composer is kept for after. When the answer arrives the panel offers
 * it as the next version, shown as a compare first. False when it cannot be sent now (an answer is still being written,
 * or the person may only read this thread).
 */
export function askChangeHere(instruction: string): boolean {
  const d = openDoc();
  const det = docDetail();
  if (d === null || det === null || det.id !== d.id || instruction.trim() === "" || running() || !canAsk()) return false;
  const keepText = composerDraft();
  const keepFiles = pendingFiles().filter((f) => f.id !== det.id);
  batch(() => {
    pendingFiles.set([chipOf(det)]);
    composerDraft.set(changeQuestion(d, instruction));
    pendingChange.set({ id: d.id, name: d.name, edit: d.edit, version: d.version });
  });
  ask();
  batch(() => {
    composerDraft.set(keepText);
    pendingFiles.set(keepFiles);
  });
  return true;
}

/**
 * What an answer to "ask for a change" offers as the next version's text, or null when it holds none. With the answer's
 * citations a table or chart keeps its sources (spec 0212).
 */
export function nextVersionText(edit: EditKind, answer: string, citations: Citation[] = []): { text: string; what: string } | null {
  if (edit === "markdown" || edit === "plain") {
    const t = answerAsMarkdown(answer).replace(/\s*\[A?\d+\]/g, "").trim();
    return t === "" ? null : { text: `${t}\n`, what: "This answer's text" };
  }
  const want = edit === "table" ? "table" : "chart";
  const b = blocksOf(answer).find((x) => x.type === want);
  if (!b) return null;
  if (b.type === "table") return { text: citations.length > 0 ? tableWithSources(b, citations) : tableToCsv(b), what: "The table in this answer" };
  if (b.type === "chart") {
    return { text: citations.length > 0 ? chartWithSources(b, citations) : chartText({ ...b, series: b.series.map((s) => ({ ...s, cite: [] })) }), what: "The chart in this answer" };
  }
  return null;
}

/** The change the assistant proposed for a document in the open thread: the newest turn that asked for one. */
export interface Proposal {
  turn: Turn;
  change: ChangeFor;
  offer: { text: string; what: string } | null;
}

export function proposalFor(docId: string): Proposal | null {
  const turns = current()?.turns ?? [];
  for (let i = turns.length - 1; i >= 0; i--) {
    const t = turns[i];
    const ch = changeFor()[t.id];
    if (!ch || ch.id !== docId) continue;
    const offer = t.answer ? nextVersionText(ch.edit, t.answer.text, t.answer.citations) : null;
    return { turn: t, change: ch, offer };
  }
  return null;
}

/** "Save as the next version": the answer's text or block, sent on the version the change was asked for. */
export async function saveAsNextVersion(turn: number): Promise<void> {
  const t = turnById(turn);
  const ch = changeFor()[turn];
  if (!t?.answer || !ch || ch.busy) return;
  const offer = nextVersionText(ch.edit, t.answer.text, t.answer.citations);
  if (offer === null) return;
  setChange(turn, { busy: true, error: null });
  try {
    const out = await api.saveFileText(ch.id, offer.text, ch.version, `From a chat: ${suggestName(t.question)}`.slice(0, 200));
    const saved = out.version ?? ch.version + 1;
    setChange(turn, { busy: false, saved });
    toast({ title: "Saved as the next version", description: ch.name, kind: "success" });
    // The document is open beside the chat: it shows the new version (unless the person has changes of their own there).
    const od = openDoc();
    if (od !== null && od.id === ch.id) {
      if (unsaved(od)) patchDoc({ notice: `Version ${saved} was saved from the chat. Your unsaved changes are still on version ${od.version}.` });
      else await savedAs(od.id, saved, offer.text, `Saved as version ${saved}, from the chat.`);
    }
  } catch (e) {
    const cur = currentOf(e);
    setChange(turn, {
      busy: false,
      error: cur !== null ? `Someone saved version ${cur} of "${ch.name}" meanwhile. Open the document to see it and decide.` : savedWords(e),
    });
  }
}

function setChange(turn: number, p: Partial<ChangeFor>): void {
  changeFor.update((m) => (m[turn] ? { ...m, [turn]: { ...m[turn], ...p } } : m));
}

/** For tests and sign-out: forget everything kept here. */
export function resetDocs(): void {
  loadRun++;
  panelRun++;
  savedRun++;
  batch(() => {
    saveDraft.set(null);
    savedDocs.set({ thread: null, items: [] });
    openDoc.set(null);
    docDetail.set(null);
    panel.set(null);
    docEvidence.set(null);
    changeFor.set({});
    pendingChange.set(null);
  });
  drafts.clear();
}

// --- The panel beside the chat (spec 0212, item 1) ----------------------------------------------------------------
//
// A document opened from a chat (a "Saved in the Vault" chip, a document attached to a question, "Open it" after a change
// was saved) opens beside the conversation, as its own address: `/t/<thread>?doc=<id>`. The address is the truth: opening
// and closing push a history entry, and `syncPanel` (run by the Ask screen whenever the address changes) loads what it
// names, so a reload and the back and forward buttons bring the panel back as it was. The panel shows the same document
// view as the Vault page (`DocView`), on the same `openDoc`.

export type PanelStatus = "loading" | "ready" | "missing" | "error" | "notdoc";
export const panel = signal<{ id: string; status: PanelStatus; error: string | null } | null>(null);
let panelRun = 0;

/** Whether the address names a document for the panel (the Ask screen is open with `?doc=`). */
export const panelOpen = computed(() => location().screen === "ask" && !!location().doc);

/** Opens a document beside the open conversation. */
export function openInPanel(id: string): void {
  const l = location();
  const thread = l.screen === "ask" ? (l.thread ?? current()?.id ?? null) : (current()?.id ?? null);
  if (l.screen === "ask" && l.doc === id) return;
  go({ screen: "ask", branch: null, thread, doc: id });
}

/** Closes the panel: the conversation alone, a history entry of its own. */
export function closeDocPanel(): void {
  const l = location();
  if (l.screen !== "ask" || !l.doc) return;
  go({ screen: "ask", branch: null, thread: l.thread ?? null, doc: null });
}

/** The address changed: load the document it names, or close the panel. */
export function syncPanel(id: string | null): void {
  const p = panel();
  if (id === null) {
    if (p !== null) {
      panelRun++;
      panel.set(null);
      docEvidence.set(null);
      if (openDoc()?.id === p.id) closeDoc();
    }
    return;
  }
  if (p !== null && p.id === id) {
    if (p.status === "loading" || p.status === "missing" || p.status === "notdoc") return;
    if (p.status === "ready" && openDoc()?.id === id) return;
  }
  void loadPanel(id);
}

async function loadPanel(id: string): Promise<void> {
  const mine = ++panelRun;
  batch(() => {
    panel.set({ id, status: "loading", error: null });
    docEvidence.set(null);
  });
  try {
    const d = await api.file(id);
    if (mine !== panelRun) return;
    if (!isDocument(d) || editKindOf(d) === null) {
      batch(() => {
        if (openDoc() !== null) closeDoc();
        docDetail.set(d);
        panel.set({ id, status: "notdoc", error: null });
      });
      return;
    }
    await loadDoc(d);
    if (mine !== panelRun) return;
    panel.set(openDoc()?.id === id ? { id, status: "ready", error: null } : { id, status: "error", error: "The document could not be opened." });
  } catch (e) {
    if (mine !== panelRun) return;
    const missing = e instanceof ApiError && (e.status === 404 || e.status === 400);
    panel.set({ id, status: missing ? "missing" : "error", error: describeError(e) });
  }
}

/** Tries the open document again after an error. */
export function retryPanel(): void {
  const p = panel();
  if (p !== null) void loadPanel(p.id);
}

/** The panel's width, as the person last dragged it; null until they have (the screen then picks one). Kept per viewer. */
export const panelWidth = signal<number | null>(null);
let widthOwner: string | null = null;
let widthTimer: ReturnType<typeof setTimeout> | null = null;
const WIDTH_KEY = (person: string) => `ko.doc-panel-width.${person}`;

/** Reads the width this person last left the panel at (once per person; storage may be missing). */
export async function loadPanelWidth(person: string | null): Promise<void> {
  if (person === null || person === widthOwner) return;
  widthOwner = person;
  panelWidth.set(null);
  try {
    const raw = await Storage.getItem(WIDTH_KEY(person));
    const n = raw ? Number(raw) : NaN;
    if (widthOwner === person && Number.isFinite(n) && n > 0) panelWidth.set(Math.round(n));
  } catch (_) {
    // no storage: the screen's own width
  }
}

/** The person dragged the divider: the width is kept for this viewer (written a moment after the drag ends). */
export function rememberPanelWidth(width: number): void {
  const w = Math.round(width);
  if (!Number.isFinite(w) || w <= 0 || w === panelWidth()) return;
  panelWidth.set(w);
  const person = widthOwner;
  if (person === null) return;
  if (widthTimer !== null) clearTimeout(widthTimer);
  widthTimer = setTimeout(() => {
    widthTimer = null;
    try {
      void Storage.setItem(WIDTH_KEY(person), String(w)).catch(() => undefined);
    } catch (_) {
      // no storage: the width lasts as long as the page
    }
  }, 150);
}

// --- Evidence of a saved document (spec 0212, item 3) ---------------------------------------------------------------

/** The evidence a saved chart's chip opens: what the citation pointed to when the chart was saved. */
export const docEvidence = signal<{ ref: SourceRef; refs: SourceRef[] } | null>(null);

export function showDocEvidence(ref: SourceRef, refs: SourceRef[]): void {
  docEvidence.set({ ref, refs });
}

export function closeDocEvidence(): void {
  docEvidence.set(null);
}
