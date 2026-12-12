import { api, hasToken } from "../api";

// Video in the vault (spec 0214). The server reads a video's sound into text with the time it was said at the start
// of each paragraph, `[12:40] We agreed the budget...`; the player shows those paragraphs and a tap on one seeks there.
// The video itself plays from `/v1/files/{id}/content`, which answers byte ranges, so the player can seek without
// downloading the whole file.

/** A paragraph of a transcript, with when it starts and ends in milliseconds. */
export interface TimedParagraph {
  startMs: number;
  endMs: number;
  text: string;
}

const MARKER = /^\[(\d{1,3}):(\d{2})(?::(\d{2}))?\]\s*/;

/** The time at the start of `text` (`[m:ss]` or `[h:mm:ss]`) and the rest; `null` when it has none. */
export function parseMarker(text: string): { ms: number; rest: string } | null {
  const m = MARKER.exec(text);
  if (m === null) return null;
  const a = Number(m[1]);
  const b = Number(m[2]);
  let seconds: number;
  if (m[3] === undefined) {
    if (b > 59) return null;
    seconds = a * 60 + b;
  } else {
    const c = Number(m[3]);
    if (b > 59 || c > 59) return null;
    seconds = a * 3600 + b * 60 + c;
  }
  return { ms: seconds * 1000, rest: text.slice(m[0].length) };
}

/** `12:40`, or `1:02:03` from an hour on: how the server writes a time. */
export function formatTime(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const ss = String(s).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

/** A time said aloud by a screen reader: "12 minutes 40 seconds". */
export function spokenTime(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const parts: string[] = [];
  if (h > 0) parts.push(`${h} hour${h === 1 ? "" : "s"}`);
  if (m > 0) parts.push(`${m} minute${m === 1 ? "" : "s"}`);
  if (s > 0 || parts.length === 0) parts.push(`${s} second${s === 1 ? "" : "s"}`);
  return parts.join(" ");
}

/**
 * The paragraphs of a video's text. Each runs to the start of the next; the last to `durationMs` when known. Text
 * before the first time (there should be none) belongs to the start.
 */
export function timedParagraphs(text: string, durationMs: number | null): TimedParagraph[] {
  const out: TimedParagraph[] = [];
  for (const raw of text.split(/\n\s*\n/)) {
    const para = raw.trim();
    if (para === "") continue;
    const marker = parseMarker(para);
    const startMs = marker?.ms ?? (out.length > 0 ? out[out.length - 1].startMs : 0);
    const body = (marker?.rest ?? para).replace(/\s+/g, " ").trim();
    if (body === "") continue;
    out.push({ startMs, endMs: startMs, text: body });
  }
  for (let i = 0; i < out.length; i++) {
    const next = out[i + 1]?.startMs;
    out[i].endMs = Math.max(out[i].startMs, next ?? durationMs ?? out[i].startMs);
  }
  return out;
}

/** The paragraph being said at `positionMs`: the last one that started by then; -1 before the first. */
export function activeIndex(paragraphs: TimedParagraph[], positionMs: number): number {
  let found = -1;
  for (let i = 0; i < paragraphs.length; i++) {
    if (paragraphs[i].startMs <= positionMs) found = i;
    else break;
  }
  return found;
}

/** Where the player loads the video from, and whether it can seek anywhere in it. */
export interface VideoSource {
  url: string;
  /** False for a one-time link (a session with a token): the player may only seek within what it has loaded. */
  seekable: boolean;
}

/**
 * The address the player plays. With the cookie session (the app as people use it) the browser sends the session with
 * every range request, so the file's own address works and seeking anywhere asks for that part. A development session
 * signs requests with a token the player cannot send, so it gets a one-time link instead.
 */
export async function videoSource(id: string): Promise<VideoSource> {
  if (!hasToken()) return { url: `/v1/files/${encodeURIComponent(id)}/content`, seekable: true };
  const link = await api.fileDownloadLink(id);
  return { url: link.url, seekable: false };
}

/** The transcript of a video: its text from the server, as paragraphs. Empty while it is being read or when silent. */
export async function loadTranscript(id: string): Promise<{ state: string; why: string | null; paragraphs: TimedParagraph[] }> {
  const t = await api.fileText(id);
  const extraction = t.extraction as { state: string; why?: string };
  return {
    state: extraction.state,
    why: extraction.why ?? null,
    paragraphs: timedParagraphs(t.text ?? "", null),
  };
}

// ------------------------------------------------------------------------------------------- upload in parts

/** One request of an upload in parts. Plain `fetch` with the cookie session; pass another for a token session. */
export type Send = (method: string, path: string, body?: Blob | string, contentType?: string) => Promise<Response>;

const cookieSend: Send = (method, path, body, contentType) =>
  fetch(path, {
    method,
    credentials: "same-origin",
    headers: { "X-Requested-With": "ko", ...(contentType ? { "Content-Type": contentType } : {}) },
    body,
  });

/** How an upload in parts stands (`/v1/files/uploads/{id}`). */
interface UploadState {
  id: string;
  part_bytes: number;
  parts: number;
  missing: number[];
}

async function ok(res: Response): Promise<Response> {
  if (res.ok) return res;
  let message = `the upload failed (HTTP ${res.status})`;
  try {
    const body = (await res.json()) as { error?: string };
    if (body.error) message = body.error;
  } catch (_) {
    // not JSON
  }
  throw new Error(message);
}

/**
 * Uploads a file larger than one request may carry (a video, up to the workspace's cap) in parts of the size the
 * server names. A part that fails is sent again, up to `tries` times; then the server is asked which parts it has and
 * only the missing ones are sent. Resolves with the item, as `POST /v1/files` would.
 */
export async function uploadInParts(
  file: Blob,
  name: string,
  placement: string,
  labels: string[],
  onProgress?: (fraction: number) => void,
  send: Send = cookieSend,
  tries = 3,
): Promise<unknown> {
  const begun = (await (
    await ok(
      await send("POST", "/v1/files/uploads", JSON.stringify({ name, size: file.size, placement, labels }), "application/json"),
    )
  ).json()) as UploadState;
  const base = `/v1/files/uploads/${encodeURIComponent(begun.id)}`;
  let missing = begun.missing;
  for (let round = 0; missing.length > 0; round++) {
    if (round >= tries) throw new Error("the connection kept dropping; try the upload again");
    for (const n of missing) {
      const part = file.slice(n * begun.part_bytes, Math.min(file.size, (n + 1) * begun.part_bytes));
      try {
        await ok(await send("PUT", `${base}/parts/${n}`, part, "application/octet-stream"));
      } catch (_) {
        // Asked again below: the server says what it has.
      }
      onProgress?.(Math.min(1, ((n + 1) * begun.part_bytes) / file.size));
    }
    const now = (await (await ok(await send("GET", base))).json()) as UploadState;
    missing = now.missing;
  }
  return await (await ok(await send("POST", `${base}/complete`, "{}", "application/json"))).json();
}
