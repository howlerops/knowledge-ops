// The upload vault (spec 0052): the list, uploading picked files, the item page and its actions.
// Every rule about who may read, share or erase a file is the server's; this module only asks
// and says what the server answered. An item the caller cannot read is a 404 and is shown as
// "not found", the same as one that never existed.

import { batch, openUrl, Picker, signal, UrlScheme } from "nsh";
import type { PickedFile } from "nsh";
import { api, ApiError, describeError, hasToken } from "../api";
import type { Extraction, FileChip, FileDetail, FileText, VaultItem } from "../api";
import { followUp } from "./erasures";
import { me } from "./session";

/** The server's default limit for one file. The server decides; this only saves a pointless upload. */
export const MAX_FILE_BYTES = 25 * 1024 * 1024;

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

export type OwnerFilter = "" | "mine" | "others";
export type PlacementFilter = "" | "personal" | "team" | "company";
export type TypeFilter = "" | "application/pdf" | "text/" | "image/" | "audio/";

export const TYPE_FILTERS: { id: TypeFilter; label: string }[] = [
  { id: "", label: "Any type" },
  { id: "application/pdf", label: "PDF" },
  { id: "text/", label: "Text" },
  { id: "image/", label: "Images" },
  { id: "audio/", label: "Audio" },
];

export const items = signal<VaultItem[] | null>(null);
export const nextCursor = signal<string | null>(null);
export const listError = signal<string | null>(null);
export const listLoading = signal(false);
export const query = signal("");
export const owner = signal<OwnerFilter>("");
export const placement = signal<PlacementFilter>("");
export const typeFilter = signal<TypeFilter>("");
/** The server has no vault (HTTP 501): the screen says so instead of an empty list. */
export const noVault = signal(false);

let listRun = 0;
let pollTimer: ReturnType<typeof setTimeout> | null = null;
let pollsLeft = 0;

function filters(cursor: string | null) {
  return {
    q: query().trim() || undefined,
    owner: owner() || undefined,
    placement: placement() || undefined,
    type: typeFilter() || undefined,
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
  try {
    const page = await api.files(filters(null));
    if (mine !== listRun) return;
    batch(() => {
      items.set(page.items);
      nextCursor.set(page.next_cursor);
      listError.set(null);
      noVault.set(false);
    });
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
    });
  } catch (e) {
    listError.set(describeError(e));
  } finally {
    listLoading.set(false);
  }
}

export function setQuery(v: string): void {
  query.set(v);
}
export function setOwner(v: OwnerFilter): void {
  owner.set(v);
  void loadList();
}
export function setPlacement(v: PlacementFilter): void {
  placement.set(v);
  void loadList();
}
export function setType(v: TypeFilter): void {
  typeFilter.set(v);
  void loadList();
}
export function clearFilters(): void {
  batch(() => {
    query.set("");
    owner.set("");
    placement.set("");
    typeFilter.set("");
  });
  void loadList();
}
export const filtered = () => query().trim() !== "" || owner() !== "" || placement() !== "" || typeFilter() !== "";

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
  if (f.status === "tooLarge" || f.file === null) {
    return {
      ok: false,
      error: `${f.name} is larger than ${Math.round(MAX_FILE_BYTES / (1024 * 1024))} MB, the most that can be added. Split it into smaller files.`,
    };
  }
  if (f.size === 0) return { ok: false, error: `${f.name} is empty, so there is nothing to add.` };
  try {
    const up = await api.uploadFile(f.file, f.name, where, labels);
    return { ok: true, item: up, duplicate: up.duplicate };
  } catch (e) {
    if (e instanceof ApiError && e.status === 501) return { ok: false, error: "This workspace has no file vault set up, so files cannot be added." };
    return { ok: false, error: describeError(e) };
  }
}

/** Opens the system picker. Resolves with the files chosen ([] when cancelled); a picker failure is said. */
export async function pickFiles(multiple: boolean): Promise<{ files: PickedFile[]; error: string | null }> {
  try {
    const files = await Picker.pickFiles({ multiple, limit: 10, maxSize: MAX_FILE_BYTES });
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
    const page = await api.files({ q: pickerQuery().trim() || undefined, limit: 20 });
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

export function resetVault(): void {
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
    query.set("");
    owner.set("");
    placement.set("");
    typeFilter.set("");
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
    resetItemActions();
  });
}
