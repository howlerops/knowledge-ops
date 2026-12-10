// The caller's interviews (`GET /v1/interviews`, spec 0048): what can be resumed. The open
// conversation itself lives with the screen (screens/Interview.tsx).

import { batch, signal } from "nsh";
import { api, describeError } from "../api";
import type { InterviewRow } from "../api";

export const interviewList = signal<InterviewRow[] | null>(null);
export const interviewListError = signal<string | null>(null);

export async function refreshInterviewList(): Promise<void> {
  try {
    const rows = await api.interviews();
    batch(() => {
      interviewList.set(rows);
      interviewListError.set(null);
    });
  } catch (e) {
    interviewListError.set(describeError(e));
  }
}

/** The caller's own interviews that can be picked up again, newest first. */
export const resumable = () => (interviewList() ?? []).filter((r) => r.own && r.resumable);

export function resetInterviewList(): void {
  batch(() => {
    interviewList.set(null);
    interviewListError.set(null);
  });
}

/** The audio type to send for a picked recording: its own type if it names audio, else from the extension. */
export function audioMime(type: string, name: string): string | null {
  const base = type.split(";")[0].trim().toLowerCase();
  if (base.startsWith("audio/")) return base;
  const ext = name.includes(".") ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : "";
  const byExt: Record<string, string> = {
    webm: "audio/webm",
    ogg: "audio/ogg",
    oga: "audio/ogg",
    opus: "audio/ogg",
    mp3: "audio/mpeg",
    m4a: "audio/mp4",
    mp4: "audio/mp4",
    wav: "audio/wav",
    flac: "audio/flac",
  };
  return byExt[ext] ?? null;
}

export const AUDIO_EXTENSIONS = ["webm", "ogg", "oga", "opus", "mp3", "m4a", "mp4", "wav", "flac"];
/** The server takes recordings up to 25 MB. */
export const MAX_AUDIO_BYTES = 25 * 1024 * 1024;
