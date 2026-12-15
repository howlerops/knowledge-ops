// The times of video in the vault (spec 0214): the `[12:40]` or `[1:02:03]` that starts every paragraph of a video's
// transcript, and so every source cut from it and the text an answer cites. Plain functions with no imports, so the
// tests (`tests/video.test.mjs`) run them under Node without a browser.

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
 * The moment of a video that a cited source starts at: its file and time. Null when the source names no file, its
 * text starts with no time, or its file is not a video. A missing `mime` is unknown, not "not a video": then
 * `checkFile` is true and the caller looks the file up before it offers to play it.
 */
export function citedMoment(q: {
  file?: string | null;
  mime?: string | null;
  text?: string | null;
}): { file: string; ms: number; checkFile: boolean } | null {
  if (!q.file || !q.text) return null;
  if (q.mime != null && !q.mime.toLowerCase().startsWith("video/")) return null;
  const marker = parseMarker(q.text.trimStart());
  if (marker === null) return null;
  return { file: q.file, ms: marker.ms, checkFile: q.mime == null };
}
