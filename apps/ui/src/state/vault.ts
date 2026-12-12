// The upload vault (spec 0052): the list, uploading picked files, the item page and its actions.
// Every rule about who may read, share or erase a file is the server's; this module only asks
// and says what the server answered. An item the caller cannot read is a 404 and is shown as
// "not found", the same as one that never existed.

import { announce, batch, openUrl, Picker, signal, UrlScheme } from "nsh";
import type { PickedFile } from "nsh";
import { api, ApiError, describeError, hasToken } from "../api";
import type { Extraction, FileChip, FileDetail, FileText, VaultItem } from "../api";
import { followUp } from "./erasures";
import { go, replace, setVaultQuery } from "./router";
import { me } from "./session";
import { uploadInParts } from "./video";

/** The server's default limit for one file. The server decides; this only saves a pointless upload. */
export const MAX_FILE_BYTES = 25 * 1024 * 1024;
/** The default per-workspace video cap (spec 0214): a video above MAX_FILE_BYTES goes up in parts. */
export const MAX_VIDEO_BYTES = 500 * 1024 * 1024;

function isVideo(f: PickedFile): boolean {
  return f.type.toLowerCase().startsWith("video/") || /\.(mp4|m4v|mov|webm|mkv)$/i.test(f.name);
}

// --- Words for sizes, types and reading states -------------------------------------------------

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(bytes < 10 * 1024 * 1024 ? 1 : 0)} MB`;
}

/** A short name for a media type: "PDF", "Word", "Text", "Image"; the extension in capitals otherwise. */
export function kindLabel(mime: string, name: string): string {
  const m = mime.toLowerCase();
  if (m === "application/pdf") return "PDF";
  if (m.includes("wordprocessingml") || m === "application/msword") return "Word";
  if (m.includes("spreadsheetml") || m === "application/vnd.ms-excel") return "Spreadsheet";
  if (m.includes("presentationml")) return "Slides";
  if (m === "text/csv") return "CSV";
  if (m === "text/markdown") return "Markdown";
  if (m.startsWith("text/")) return "Text";
  if (m.startsWith("image/")) return "Image";
  if (m.startsWith("audio/")) return "Audio";
  const dot = name.lastIndexOf(".");
  return dot > 0 && dot < name.length - 1 ? name.slice(dot + 1).toUpperCase() : "File";
}

/** What reading the file came to, in the words the page shows. */
export function readingLine(e: Extraction): { text: string; tone: "pending" | "ok" | "quiet" | "bad" } {
  switch (e.state) {
    case "pending":
      return { text: "Reading…", tone: "pending" };
    case "done":
      return { text: "Ready", tone: "ok" };
    case "none":
      return { text: e.why ? `No text found: ${e.why}` : "No text found", tone: "quiet" };
    case "failed":
      return { text: `Could not be read: ${e.why}`, tone: "bad" };
  }
}

/** The short form for a chip or a list row: "Reading…", "Ready", "No text found", "Could not be read". */
export function readingShort(e: Extraction): string {
  return e.state === "pending" ? "Reading…" : e.state === "done" ? "Ready" : e.state === "none" ? "No text found" : "Could not be read";
}

export function dateOf(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toISOString().slice(0, 10);
}

// --- The list ------------------------------------------------------------------------------------

/** Where a file is kept, or whose it is: one question, five answers. */
export type Where = "" | "mine" | "others" | "company" | "team";
/** The kinds of file the Type filter offers; the server groups by media type (`ko-api` `files.rs`). */
export type TypeGroup = "pdf" | "documents" | "spreadsheets" | "images" | "audio" | "other";
export type Added = "" | "today" | "7d" | "30d" | "year";
export type Reading = "" | "ready" | "reading" | "failed";
export type SortBy = "newest" | "oldest" | "name" | "size";
/** Where a search looks (spec 0195): the file names, the text read from the files, or both. */
export type SearchIn = "all" | "name" | "content";

export interface Choice<T extends string = string> {
  id: T;
  label: string;
  /** What a pill shows after its name, when the menu's row is too long for a pill. */
  short?: string;
}

export const WHERE_CHOICES: Choice<Where>[] = [
  { id: "", label: "Anywhere" },
  { id: "mine", label: "My files" },
  { id: "others", label: "Shared with me" },
  { id: "company", label: "Company" },
  { id: "team", label: "Team" },
];
export const TYPE_CHOICES: Choice<TypeGroup>[] = [
  { id: "pdf", label: "PDF" },
  { id: "documents", label: "Documents" },
  { id: "spreadsheets", label: "Spreadsheets" },
  { id: "images", label: "Images" },
  { id: "audio", label: "Audio" },
  { id: "other", label: "Other" },
];
export const ADDED_CHOICES: Choice<Added>[] = [
  { id: "", label: "Any time" },
  { id: "today", label: "Today" },
  { id: "7d", label: "Last 7 days" },
  { id: "30d", label: "Last 30 days" },
  { id: "year", label: "This year" },
];
export const STATUS_CHOICES: Choice<Reading>[] = [
  { id: "", label: "Any" },
  { id: "ready", label: "Ready" },
  { id: "reading", label: "Still being read", short: "Reading" },
  { id: "failed", label: "Could not be read", short: "Failed" },
];
export const SORT_CHOICES: Choice<SortBy>[] = [
  { id: "newest", label: "Newest first", short: "Newest" },
  { id: "oldest", label: "Oldest first", short: "Oldest" },
  { id: "name", label: "Name A to Z", short: "Name" },
  { id: "size", label: "Largest first", short: "Largest" },
];

export const SEARCH_IN_CHOICES: Choice<SearchIn>[] = [
  { id: "all", label: "All" },
  { id: "name", label: "Names" },
  { id: "content", label: "Contents" },
];

const labelOf = <T extends string>(choices: Choice<T>[], id: T): string => choices.find((c) => c.id === id)?.label ?? id;

export const items = signal<VaultItem[] | null>(null);
export const nextCursor = signal<string | null>(null);
/** How many files match the filters, before paging; null until the first answer. */
export const total = signal<number | null>(null);
export const listError = signal<string | null>(null);
export const listLoading = signal(false);
/** What is in the search box right now (it searches a moment after typing stops). */
export const query = signal("");
/** The search the list was last asked for. */
export const appliedQuery = signal("");
export const where = signal<Where>("");
export const types = signal<TypeGroup[]>([]);
export const added = signal<Added>("");
export const reading = signal<Reading>("");
export const sortBy = signal<SortBy>("newest");
export const searchIn = signal<SearchIn>("all");
/** The server has no vault (HTTP 501): the screen says so instead of an empty list. */
export const noVault = signal(false);

let listRun = 0;
let pollTimer: ReturnType<typeof setTimeout> | null = null;
let pollsLeft = 0;
/** The start of the "Added" window used for the list now: later pages and refreshes keep it, so they agree. */
let sinceUsed: string | undefined;

/** The first moment of the period `a` names, on this person's clock (the server does not guess a time zone). */
export function sinceFor(a: Added, now: Date = new Date()): string | undefined {
  if (a === "") return undefined;
  const t = new Date(now.getTime());
  if (a === "today") t.setHours(0, 0, 0, 0);
  else if (a === "7d") t.setDate(t.getDate() - 7);
  else if (a === "30d") t.setDate(t.getDate() - 30);
  else {
    t.setMonth(0, 1);
    t.setHours(0, 0, 0, 0);
  }
  return t.toISOString();
}

function filters(cursor: string | null) {
  return {
    q: appliedQuery().trim() || undefined,
    in: searchIn(),
    owner: where() === "mine" ? "mine" : where() === "others" ? "others" : undefined,
    placement: where() === "company" ? "company" : where() === "team" ? "team" : undefined,
    type: types().length > 0 ? types().join(",") : undefined,
    since: sinceUsed,
    status: reading() || undefined,
    sort: sortBy() === "newest" ? undefined : sortBy(),
    cursor,
    limit: 50,
  } as const;
}

function vaultMissing(e: unknown): boolean {
  return e instanceof ApiError && e.status === 501;
}

export async function loadList(): Promise<void> {
  const mine = ++listRun;
  listLoading.set(true);
  sinceUsed = sinceFor(added());
  try {
    const page = await api.files(filters(null));
    if (mine !== listRun) return;
    batch(() => {
      items.set(page.items);
      nextCursor.set(page.next_cursor);
      total.set(page.total ?? page.items.length);
      listError.set(null);
      noVault.set(false);
    });
    announce(countLine());
    watchPending();
  } catch (e) {
    if (mine !== listRun) return;
    batch(() => {
      if (vaultMissing(e)) noVault.set(true);
      else listError.set(describeError(e));
      if (items() === null) items.set([]);
    });
  } finally {
    if (mine === listRun) listLoading.set(false);
  }
}

export async function loadMore(): Promise<void> {
  const cursor = nextCursor();
  if (cursor === null || listLoading()) return;
  const mine = listRun;
  listLoading.set(true);
  try {
    const page = await api.files(filters(cursor));
    if (mine !== listRun) return;
    batch(() => {
      items.update((l) => [...(l ?? []), ...page.items.filter((i) => !(l ?? []).some((x) => x.id === i.id))]);
      nextCursor.set(page.next_cursor);
      total.set(page.total ?? total());
    });
  } catch (e) {
    listError.set(describeError(e));
  } finally {
    listLoading.set(false);
  }
}

// --- The filters, the address and the pause after typing ------------------------------------------

/** How long typing must pause before the list is asked again. */
export const SEARCH_PAUSE_MS = 300;
let typingTimer: ReturnType<typeof setTimeout> | null = null;

function stopTyping(): void {
  if (typingTimer !== null) clearTimeout(typingTimer);
  typingTimer = null;
}

/** The search box changed: ask for the list once typing has paused. */
export function setQuery(v: string): void {
  query.set(v);
  stopTyping();
  typingTimer = setTimeout(() => {
    typingTimer = null;
    commitQuery("replace");
  }, SEARCH_PAUSE_MS);
}

/** Enter in the search box: search now. */
export function searchNow(): void {
  stopTyping();
  appliedQuery.set(query());
  changed("replace");
}

/** The (x) in the search box. */
export function clearQuery(): void {
  stopTyping();
  searchIn.set("all");
  query.set("");
  commitQuery("push");
}

function commitQuery(history: "push" | "replace"): void {
  if (query().trim() === appliedQuery().trim()) {
    appliedQuery.set(query());
    return;
  }
  appliedQuery.set(query());
  changed(history);
}

/** A filter changed: show it in the address and ask again. */
function changed(history: "push" | "replace" = "push"): void {
  writeAddress(history);
  void loadList();
}

export function setWhere(v: Where): void {
  where.set(v);
  changed();
}
export function setTypes(v: TypeGroup[]): void {
  types.set(TYPE_CHOICES.map((c) => c.id).filter((id) => v.includes(id)));
  changed();
}
export function setAdded(v: Added): void {
  added.set(v);
  changed();
}
export function setReading(v: Reading): void {
  reading.set(v);
  changed();
}
export function setSort(v: SortBy): void {
  sortBy.set(v);
  changed();
}
/** The Names / Contents / All control: where the search looks. It only matters while there is a search. */
export function setSearchIn(v: SearchIn): void {
  if (v === searchIn()) return;
  searchIn.set(v);
  if (appliedQuery().trim() !== "") changed();
}

/** A passage cut into runs, the words of the search marked, for a list row's snippet. Case and accents are not told apart. */
export function snippetParts(snippet: string, q: string): { text: string; hit: boolean }[] {
  const words = [...new Set(q.toLowerCase().split(/\s+/).filter((w) => w !== ""))].sort((a, b) => b.length - a.length);
  if (words.length === 0 || snippet === "") return [{ text: snippet, hit: false }];
  const lower = snippet.toLowerCase();
  // `toLowerCase` can change a string's length for a few letters: then the marks would be off, so mark nothing.
  if (lower.length !== snippet.length) return [{ text: snippet, hit: false }];
  const marked = new Array<boolean>(snippet.length).fill(false);
  for (const w of words) {
    for (let at = lower.indexOf(w); at >= 0; at = lower.indexOf(w, at + w.length)) marked.fill(true, at, at + w.length);
  }
  const out: { text: string; hit: boolean }[] = [];
  for (let i = 0; i < snippet.length; i++) {
    const last = out[out.length - 1];
    if (last && last.hit === marked[i]) last.text += snippet[i];
    else out.push({ text: snippet[i], hit: marked[i] });
  }
  return out;
}

/** Takes one filter off. `what` is a chip's id: `where`, `type:pdf`, `added`, `status` or `q`. */
export function removeFilter(what: string): void {
  stopTyping();
  batch(() => {
    if (what === "where") where.set("");
    else if (what.startsWith("type:")) types.update((l) => l.filter((t) => t !== what.slice(5)));
    else if (what === "added") added.set("");
    else if (what === "status") reading.set("");
    else if (what === "q") {
      query.set("");
      appliedQuery.set("");
      searchIn.set("all");
    }
  });
  changed();
}

export function clearFilters(): void {
  stopTyping();
  batch(() => {
    query.set("");
    appliedQuery.set("");
    where.set("");
    types.set([]);
    added.set("");
    reading.set("");
    searchIn.set("all");
  });
  changed();
}

export interface ActiveFilter {
  id: string;
  label: string;
}

/** One chip per filter that is on, in the order of the bar. Sorting is not a filter. */
export const activeFilters = (): ActiveFilter[] => {
  const out: ActiveFilter[] = [];
  const q = appliedQuery().trim();
  if (q !== "") out.push({ id: "q", label: `"${q}"` });
  if (where() !== "") out.push({ id: "where", label: labelOf(WHERE_CHOICES, where()) });
  for (const t of types()) out.push({ id: `type:${t}`, label: labelOf(TYPE_CHOICES, t) });
  if (added() !== "") out.push({ id: "added", label: labelOf(ADDED_CHOICES, added()) });
  if (reading() !== "") out.push({ id: "status", label: labelOf(STATUS_CHOICES, reading()) });
  return out;
};
export const filtered = () => activeFilters().length > 0;

/** "12 files", "1 file", "No files match" (a filter is on) or "No files". */
export function countLine(): string {
  const n = total();
  if (n === null) return "";
  if (n === 0) return filtered() ? "No files match" : "No files";
  return n === 1 ? "1 file" : `${n} files`;
}

/** The text a pill shows for its filter: null while it is not set. */
export function whereSummary(): string | null {
  return where() === "" ? null : labelOf(WHERE_CHOICES, where());
}
export function typeSummary(): string | null {
  const t = types();
  if (t.length === 0) return null;
  return t.length === 1 ? labelOf(TYPE_CHOICES, t[0]) : `${labelOf(TYPE_CHOICES, t[0])} +${t.length - 1}`;
}
export function addedSummary(): string | null {
  return added() === "" ? null : labelOf(ADDED_CHOICES, added());
}
export function statusSummary(): string | null {
  return reading() === "" ? null : (STATUS_CHOICES.find((c) => c.id === reading())?.short ?? labelOf(STATUS_CHOICES, reading()));
}
export function sortSummary(): string {
  return SORT_CHOICES.find((c) => c.id === sortBy())?.short ?? "";
}

// The address: `/vault?q=budget&in=content&where=mine&type=pdf,images&added=7d&status=ready&sort=name`, and with a
// file open `/vault/<file>?<the same filters>` (spec 0195). It is the truth of the screen: a reload, the back button
// and a shared link bring the filters and the open file back. The router adds the query to every Files address it
// writes (`setVaultQuery`), and this module reads it and keeps it up to date.

/** The query part of the address for the filters now, without `?`. */
export function filterQuery(): string {
  const parts: string[] = [];
  const q = appliedQuery().trim();
  if (q !== "") parts.push(`q=${encodeURIComponent(q)}`);
  if (q !== "" && searchIn() !== "all") parts.push(`in=${searchIn()}`);
  if (where() !== "") parts.push(`where=${where()}`);
  if (types().length > 0) parts.push(`type=${types().join(",")}`);
  if (added() !== "") parts.push(`added=${added()}`);
  if (reading() !== "") parts.push(`status=${reading()}`);
  if (sortBy() !== "newest") parts.push(`sort=${sortBy()}`);
  return parts.join("&");
}

export interface ParsedFilters {
  q: string;
  in: SearchIn;
  where: Where;
  types: TypeGroup[];
  added: Added;
  reading: Reading;
  sort: SortBy;
}

/** The filters an address names. A value that is not one of the choices is dropped, never an error. */
export function parseFilters(url: string | null): ParsedFilters {
  const out: ParsedFilters = { q: "", in: "all", where: "", types: [], added: "", reading: "", sort: "newest" };
  const at = (url ?? "").indexOf("?");
  if (at < 0) return out;
  const raw = (url ?? "").slice(at + 1).replace(/#.*$/, "");
  const get = (v: string): string => {
    try {
      return decodeURIComponent(v.replace(/\+/g, " "));
    } catch (_) {
      return "";
    }
  };
  const seen = new Set<string>();
  for (const pair of raw.split("&")) {
    const eq = pair.indexOf("=");
    if (eq <= 0) continue;
    const key = pair.slice(0, eq);
    if (seen.has(key)) continue; // the first one counts
    seen.add(key);
    const value = get(pair.slice(eq + 1));
    if (key === "q") out.q = value.trim().slice(0, 200);
    else if (key === "in" && (value === "name" || value === "content")) out.in = value;
    else if (key === "where" && WHERE_CHOICES.some((c) => c.id === value && value !== "")) out.where = value as Where;
    else if (key === "type") out.types = TYPE_CHOICES.map((c) => c.id).filter((id) => value.split(",").includes(id));
    else if (key === "added" && ADDED_CHOICES.some((c) => c.id === value && value !== "")) out.added = value as Added;
    else if (key === "status" && STATUS_CHOICES.some((c) => c.id === value && value !== "")) out.reading = value as Reading;
    else if (key === "sort" && SORT_CHOICES.some((c) => c.id === value)) out.sort = value as SortBy;
  }
  if (out.q === "") out.in = "all"; // where to look means nothing without a search
  return out;
}

/** The path and query of the address now (no origin, no fragment). */
function currentAddress(): string {
  return (UrlScheme.url() ?? "").replace(/^[a-z][a-z0-9+.-]*:\/\/[^/]*/i, "").replace(/#.*$/, "");
}

/** The path of the address when it is the Files screen's (`/vault` or `/vault/<file>`), else null. */
function vaultPath(): string | null {
  const path = currentAddress().replace(/\?.*$/, "");
  return path === "/vault" || path === "/vault/" ? "/vault" : /^\/vault\/[^/]+$/.test(path) ? path : null;
}

/** Writes the filters into the address (the open file stays), when the address is the Files screen's and differs. */
export function writeAddress(history: "push" | "replace" = "replace"): void {
  const path = vaultPath();
  if (path === null) return;
  const qs = filterQuery();
  const next = qs === "" ? path : `${path}?${qs}`;
  if (next === currentAddress()) return;
  UrlScheme.setUrl(next, { history });
}

/** Puts the filters the address names into the signals; true when anything changed. */
export function readAddress(): boolean {
  const f = parseFilters(currentAddress());
  const same =
    f.q === appliedQuery().trim() &&
    f.in === (f.q === "" ? "all" : searchIn()) &&
    f.where === where() &&
    f.types.join(",") === types().join(",") &&
    f.added === added() &&
    f.reading === reading() &&
    f.sort === sortBy();
  if (same) return false;
  stopTyping();
  batch(() => {
    query.set(f.q);
    appliedQuery.set(f.q);
    searchIn.set(f.in);
    where.set(f.where);
    types.set(f.types);
    added.set(f.added);
    reading.set(f.reading);
    sortBy.set(f.sort);
  });
  return true;
}

let addressRead = false;

/** The list came on screen: on the first time in a session the address says which filters; always show them in it. */
export function enterList(): void {
  if (!addressRead) {
    addressRead = true;
    readAddress();
  }
  writeAddress("replace");
  void loadList();
}

/** The address moved while the list is up (a link, the back button, the sidebar): the filters follow it. */
export function followAddress(): void {
  if (vaultPath() === null) return;
  if (readAddress()) void loadList();
}

setVaultQuery(filterQuery);

/** Opens a file next to the list (a new history entry: back closes it). The filters stay in the address. */
export function openFile(id: string): void {
  go({ screen: "vault", branch: null, item: id });
}

/** Moves the selection to another file without a history entry (the arrow keys): back does not step through every file passed. */
export function selectFile(id: string, open: boolean): void {
  const next = { screen: "vault" as const, branch: null, item: id };
  if (open) replace(next);
  else go(next);
}

/** From one file back to the list, with the filters the person had on. */
export function backToList(): void {
  go({ screen: "vault", branch: null, item: null });
}

/** The file one step up or down the list from `from` (the first one when none is open); null at either end or with no list. */
export function neighbour(from: string | null, step: 1 | -1): string | null {
  const l = items() ?? [];
  if (l.length === 0) return null;
  const at = from === null ? -1 : l.findIndex((i) => i.id === from);
  if (at < 0) return step === 1 ? l[0].id : l[l.length - 1].id;
  const to = at + step;
  return to < 0 || to >= l.length ? null : l[to].id;
}

/** While a file in view is still being read, look again every two seconds (at most 30 times). */
function watchPending(): void {
  if (pollTimer !== null) return;
  const anyPending = (items() ?? []).some((i) => i.extraction.state === "pending") || detail()?.extraction.state === "pending";
  if (!anyPending) {
    pollsLeft = 0;
    return;
  }
  if (pollsLeft === 0) pollsLeft = 30;
  pollTimer = setTimeout(async () => {
    pollTimer = null;
    pollsLeft -= 1;
    if ((items() ?? []).some((i) => i.extraction.state === "pending")) {
      try {
        const page = await api.files(filters(null));
        const fresh = new Map(page.items.map((i) => [i.id, i] as const));
        items.update((l) => (l ?? []).map((i) => fresh.get(i.id) ?? i));
      } catch (_) {
        // a failed look leaves what was there
      }
    }
    const open = detail();
    if (open !== null && open.extraction.state === "pending") await loadDetail(open.id, true);
    if (pollsLeft > 0) watchPending();
  }, 2000);
}

// --- Uploading -----------------------------------------------------------------------------------

export interface UploadRow {
  key: number;
  name: string;
  size: number;
  phase: "sending" | "done" | "failed";
  error: string | null;
  item: VaultItem | null;
  /** The same bytes were already there: nothing new was stored. */
  duplicate: boolean;
}

export const uploads = signal<UploadRow[]>([]);
/** The label box on the Vault screen: sensitivity labels given to what is uploaded next. */
export const uploadLabels = signal("");
/** Who sees what is uploaded next: "personal", "company" or `team:<id>`. */
export const uploadPlacement = signal("personal");
let nextKey = 1;

export function parseLabelList(text: string): string[] {
  const out: string[] = [];
  for (const part of text.split(/[\s,]+/)) {
    const label = part.trim();
    if (label !== "" && !out.includes(label)) out.push(label);
  }
  return out;
}

export type Sent = { ok: true; item: VaultItem; duplicate: boolean } | { ok: false; error: string };

/** One picked file to the server, with the sentence to show if it cannot go. */
export async function sendPicked(f: PickedFile, where: string, labels: string[]): Promise<Sent> {
  const video = isVideo(f);
  const limit = video ? MAX_VIDEO_BYTES : MAX_FILE_BYTES;
  if (f.status === "tooLarge" || f.file === null || f.size > limit) {
    return {
      ok: false,
      error: `${f.name} is larger than ${Math.round(limit / (1024 * 1024))} MB, the most that can be added${video ? " for a video" : ""}. Split it into smaller files.`,
    };
  }
  if (f.size === 0) return { ok: false, error: `${f.name} is empty, so there is nothing to add.` };
  try {
    const up =
      video && f.size > MAX_FILE_BYTES
        ? ((await uploadInParts(f.file, f.name, where, labels, undefined, api.send)) as Awaited<ReturnType<typeof api.uploadFile>>)
        : await api.uploadFile(f.file, f.name, where, labels);
    return { ok: true, item: up, duplicate: up.duplicate };
  } catch (e) {
    if (e instanceof ApiError && e.status === 501) return { ok: false, error: "This workspace has no file vault set up, so files cannot be added." };
    return { ok: false, error: describeError(e) };
  }
}

/** Opens the system picker. Resolves with the files chosen ([] when cancelled); a picker failure is said. */
export async function pickFiles(multiple: boolean): Promise<{ files: PickedFile[]; error: string | null }> {
  try {
    const files = await Picker.pickFiles({ multiple, limit: 10, maxSize: MAX_VIDEO_BYTES });
    return { files, error: null };
  } catch (e) {
    return { files: [], error: describeError(e) };
  }
}

/** "Upload files" on the Vault screen: pick, then add each to the list as it is sent. */
export async function pickAndUpload(): Promise<void> {
  const { files, error } = await pickFiles(true);
  if (error !== null) {
    uploads.update((l) => [...l, { key: nextKey++, name: "Choosing files", size: 0, phase: "failed", error, item: null, duplicate: false }]);
    return;
  }
  const where = uploadPlacement();
  const labels = parseLabelList(uploadLabels());
  for (const f of files) {
    const key = nextKey++;
    uploads.update((l) => [...l, { key, name: f.name, size: f.size, phase: "sending", error: null, item: null, duplicate: false }]);
    const sent = await sendPicked(f, where, labels);
    uploads.update((l) =>
      l.map((r) =>
        r.key !== key
          ? r
          : sent.ok
            ? { ...r, phase: "done", item: sent.item, duplicate: sent.duplicate }
            : { ...r, phase: "failed", error: sent.error },
      ),
    );
    if (sent.ok) {
      items.update((l) => [sent.item, ...(l ?? []).filter((i) => i.id !== sent.item.id)]);
      watchPending();
    }
  }
}

export function dismissUpload(key: number): void {
  uploads.update((l) => l.filter((r) => r.key !== key));
}

// --- Picking a file that is already in the Vault (the composer, an interview) ---------------------

/** Which attach control has the Vault list open: "ask", "interview" or `conflict:<claim>`. */
export const pickerOpen = signal<string | null>(null);
export const pickerQuery = signal("");
export const pickerItems = signal<VaultItem[] | null>(null);
export const pickerError = signal<string | null>(null);

export async function loadPicker(): Promise<void> {
  try {
    const page = await api.files({ q: pickerQuery().trim() || undefined, in: "name", limit: 20 });
    batch(() => {
      pickerItems.set(page.items);
      pickerError.set(null);
    });
  } catch (e) {
    batch(() => {
      pickerItems.set([]);
      pickerError.set(vaultMissing(e) ? "This workspace has no file vault set up." : describeError(e));
    });
  }
}

export function openPicker(kind: string): void {
  batch(() => {
    pickerOpen.set(kind);
    pickerQuery.set("");
    pickerItems.set(null);
  });
  void loadPicker();
}

export function closePicker(): void {
  pickerOpen.set(null);
}

/** A vault item as the chip other payloads use. */
export function chipOf(i: VaultItem): FileChip {
  return { id: i.id, name: i.name, mime: i.mime, size: i.size, extraction: i.extraction };
}

// --- The item page -------------------------------------------------------------------------------

export const detail = signal<FileDetail | null>(null);
export const detailStatus = signal<"idle" | "loading" | "missing" | "error">("idle");
export const detailError = signal<string | null>(null);
export const text = signal<FileText | null>(null);
export const textOpen = signal(false);
export const textLoading = signal(false);
/** The lines shown before "Show all": the text is long. */
export const TEXT_PREVIEW_LINES = 40;

let detailRun = 0;

export async function loadDetail(id: string, quiet = false): Promise<void> {
  const mine = ++detailRun;
  if (!quiet) {
    batch(() => {
      detail.set(null);
      text.set(null);
      textOpen.set(false);
      detailStatus.set("loading");
      detailError.set(null);
      resetItemActions();
    });
  }
  try {
    const d = await api.file(id);
    if (mine !== detailRun) return;
    batch(() => {
      detail.set(d);
      detailStatus.set("idle");
    });
    if (d.extraction.state === "done" && text() === null) void loadText(id);
    watchPending();
  } catch (e) {
    if (mine !== detailRun) return;
    batch(() => {
      detailStatus.set(e instanceof ApiError && (e.status === 404 || e.status === 400) ? "missing" : "error");
      detailError.set(describeError(e));
    });
  }
}

export async function loadText(id: string): Promise<void> {
  textLoading.set(true);
  try {
    const t = await api.fileText(id);
    if (detail()?.id === id) text.set(t);
  } catch (e) {
    actionError.set(`The text could not be loaded. ${describeError(e)}`);
  } finally {
    textLoading.set(false);
  }
}

export function toggleText(): void {
  textOpen.update((o) => !o);
}

/** The extracted text split in lines. */
export function textLines(): string[] {
  const t = text()?.text;
  return t ? t.split(/\r?\n/) : [];
}

export function closeItem(): void {
  detailRun++;
  batch(() => {
    itemTab.set("details");
    detail.set(null);
    text.set(null);
    detailStatus.set("idle");
    resetItemActions();
  });
}

// Actions on the open item: each says what happened, in a sentence.
export const actionNotice = signal<string | null>(null);
export const actionError = signal<string | null>(null);
export const busyAction = signal<string | null>(null);
/** The share choice waiting for a second press ("company" or `team:<id>`), or null. */
export const shareAsk = signal<string | null>(null);
export const eraseAsk = signal(false);
export const viewDraft = signal("");
export const viewScope = signal<"item" | "personal" | "company">("item");
export const labelDraft = signal<string | null>(null);
/**
 * The tab of the open file's sheet (its header stays put, the tab's body scrolls): Details, Versions or Access. It stays
 * as it was while Up and Down move between files, and is Details again once the file is closed.
 */
export type ItemTab = "details" | "versions" | "access";
export const itemTab = signal<ItemTab>("details");

function resetItemActions(): void {
  batch(() => {
    actionNotice.set(null);
    actionError.set(null);
    busyAction.set(null);
    shareAsk.set(null);
    eraseAsk.set(false);
    viewDraft.set("");
    viewScope.set("item");
    labelDraft.set(null);
  });
}

/** What the person is told when the server refuses an action on an item. */
function refusal(e: unknown, what: string): string {
  if (e instanceof ApiError && e.status === 404) return `You cannot ${what} this file. It may have been erased, or it is not yours.`;
  if (e instanceof ApiError && e.status === 403) return `You cannot ${what} this file. ${e.message.charAt(0).toUpperCase()}${e.message.slice(1)}`;
  return describeError(e);
}

export async function shareWith(to: string, label: string): Promise<void> {
  const d = detail();
  if (d === null || busyAction() !== null) return;
  busyAction.set("share");
  actionError.set(null);
  try {
    await api.shareFile(d.id, to);
    await loadDetail(d.id, true);
    batch(() => {
      shareAsk.set(null);
      actionNotice.set(`Shared with ${label}. They can now read this file and answers may quote it.`);
    });
    void loadList();
  } catch (e) {
    batch(() => {
      shareAsk.set(null);
      actionError.set(e instanceof ApiError && e.status === 409 ? "This file is already visible to that audience or a wider one." : refusal(e, "share"));
    });
  } finally {
    busyAction.set(null);
  }
}

export async function saveLabels(): Promise<void> {
  const d = detail();
  const draft = labelDraft();
  if (d === null || draft === null || busyAction() !== null) return;
  busyAction.set("labels");
  actionError.set(null);
  try {
    const labels = parseLabelList(draft);
    await api.setFileLabels(d.id, labels);
    await loadDetail(d.id, true);
    batch(() => {
      labelDraft.set(null);
      actionNotice.set(labels.length === 0 ? "Labels removed." : `Labels saved: ${labels.join(", ")}.`);
    });
    // The list is beside the file now: its lock icon follows the labels.
    void loadList();
  } catch (e) {
    // A label you are not cleared for is refused (403, "label_not_held"): the file would be hidden from you.
    actionError.set(refusal(e, "relabel"));
  } finally {
    busyAction.set(null);
  }
}

export async function addView(): Promise<void> {
  const d = detail();
  const t = viewDraft().trim();
  if (d === null || t === "" || busyAction() !== null) return;
  busyAction.set("view");
  actionError.set(null);
  try {
    await api.perceiveFile(d.id, t, viewScope());
    await loadDetail(d.id, true);
    batch(() => {
      viewDraft.set("");
      actionNotice.set("Your view was added. It is shown with your name as your impression, not as a fact.");
    });
  } catch (e) {
    actionError.set(refusal(e, "comment on"));
  } finally {
    busyAction.set(null);
  }
}

export async function eraseItem(): Promise<void> {
  const d = detail();
  if (d === null || busyAction() !== null) return;
  busyAction.set("erase");
  actionError.set(null);
  try {
    const r = await api.eraseFile(d.id);
    batch(() => {
      items.update((l) => (l ?? []).filter((i) => i.id !== d.id));
      erased.update((m) => ({
        ...m,
        [d.id]: {
          name: d.name,
          text: [
            r.retracted_claims.length === 0
              ? "Erased for good. No statement rested on it alone."
              : `Erased for good. ${r.retracted_claims.length} ${r.retracted_claims.length === 1 ? "statement was" : "statements were"} withdrawn because they rested on it.`,
            followUp(r.purge, r.purge_days),
          ]
            .filter((s) => s !== "")
            .join(" "),
        },
      }));
      detail.set(null);
      eraseAsk.set(false);
    });
  } catch (e) {
    batch(() => {
      eraseAsk.set(false);
      actionError.set(
        e instanceof ApiError && (e.status === 404 || e.status === 403)
          ? "You can erase a file you added. An admin can erase any file they can read."
          : describeError(e),
      );
    });
  } finally {
    busyAction.set(null);
  }
}

/** Files erased this session: the item page shows what happened after the file is gone. */
export const erased = signal<Record<string, { name: string; text: string }>>({});

// --- Download --------------------------------------------------------------------------------------

/** The site's address, from the page's own URL, or null when unknown. */
function origin(): string | null {
  const m = /^([a-z][a-z0-9+.-]*:\/\/[^/?#]+)/i.exec(UrlScheme.url() ?? "");
  return m ? m[1] : null;
}

/**
 * nsh cannot save a file it built, so the download is the server's own response, opened in the
 * browser: it is sent as an attachment. A cookie session opens the file's address and the browser
 * sends the cookie. A dev-token session cannot send its token on a navigation, and the token must
 * never be put in an address, so it first asks for a one-time link (`fileDownloadLink`) and opens that.
 */
export function canDownload(): boolean {
  return origin() !== null;
}

export async function download(id: string): Promise<void> {
  const base = origin();
  if (base === null) return;
  try {
    const path = hasToken() ? (await api.fileDownloadLink(id)).url : `/v1/files/${encodeURIComponent(id)}/content`;
    await openUrl(`${base}${path}`);
  } catch (e) {
    actionError.set(refusal(e, "download"));
  }
}

// --- Who can add where -------------------------------------------------------------------------------

/** The places a person may choose when adding a file: only them, the company, or one of their teams. */
export function placements(): { id: string; label: string }[] {
  const out = [
    { id: "personal", label: "Only me" },
    { id: "company", label: "Everyone in the company" },
  ];
  for (const t of me()?.teams ?? []) out.push({ id: `team:${t.id}`, label: `The ${t.name} team` });
  return out;
}

/** The ways a file can be shared further than where it is now. */
export function shareChoices(d: FileDetail): { id: string; label: string }[] {
  if (d.placement_kind === "company") return [];
  const out: { id: string; label: string }[] = [];
  for (const t of me()?.teams ?? []) {
    if (d.placement !== `team:${t.id}`) out.push({ id: `team:${t.id}`, label: `the ${t.name} team` });
  }
  out.push({ id: "company", label: "everyone in the company" });
  return out;
}

/**
 * Every audience the share list offers, whether the file has it or not (the list shows a check on those it has): each team
 * the person is in, then everyone. A file in a team is visible to that team; a company file to all of them.
 */
export function shareOptions(d: FileDetail): { id: string; label: string; on: boolean; onHint: string }[] {
  const out: { id: string; label: string; on: boolean; onHint: string }[] = [];
  for (const t of me()?.teams ?? []) {
    const on = d.placement === `team:${t.id}` || d.placement_kind === "company";
    out.push({ id: `team:${t.id}`, label: `the ${t.name} team`, on, onHint: "Can see it" });
  }
  out.push({ id: "company", label: "everyone in the company", on: d.placement_kind === "company", onHint: "Can see it" });
  return out;
}

/** Who can read the file now, as chips beside the share control: "Only you", a team, or everyone. */
export function audienceChips(d: FileDetail): string[] {
  if (d.placement_kind === "company") return ["Everyone in the company"];
  const team = (me()?.teams ?? []).find((t) => d.placement === `team:${t.id}`);
  if (team) return [`The ${team.name} team`];
  if (d.placement_kind === "personal") return ["Only you"];
  return [];
}

export function resetVault(): void {
  stopTyping();
  addressRead = false;
  listRun++;
  detailRun++;
  if (pollTimer !== null) clearTimeout(pollTimer);
  pollTimer = null;
  pollsLeft = 0;
  batch(() => {
    items.set(null);
    nextCursor.set(null);
    listError.set(null);
    listLoading.set(false);
    total.set(null);
    query.set("");
    appliedQuery.set("");
    where.set("");
    types.set([]);
    added.set("");
    reading.set("");
    sortBy.set("newest");
    searchIn.set("all");
    noVault.set(false);
    uploads.set([]);
    uploadLabels.set("");
    uploadPlacement.set("personal");
    pickerOpen.set(null);
    pickerItems.set(null);
    detail.set(null);
    text.set(null);
    detailStatus.set("idle");
    erased.set({});
    itemTab.set("details");
    resetItemActions();
  });
}
