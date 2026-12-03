// The only module that calls fetch. Screens import `api` from here.
//
// Auth (spec 0040): after signing in with OpenID Connect the browser holds an HttpOnly
// session cookie that this code never sees; requests are same-origin and carry it by
// themselves. Every request also sends `X-Requested-With: ko`, which the server requires of
// a cookie request that changes state (CSRF defence). The dev token, offered only when the
// server says so, is a bearer token held in memory (nsh's web Storage is plaintext
// localStorage) and replaces the cookie for the page's lifetime.

import { SseParser } from "./sse";
import type {
  AskEvent,
  Branch,
  BranchDiff,
  AuditPage,
  Conflict,
  CurrentModel,
  ErrorBody,
  Erased,
  HistoryTurn,
  Interview,
  InterviewDone,
  InterviewRow,
  InterviewTurn,
  LedgerCommit,
  Me,
  Memory,
  MemoryKind,
  MergeResult,
  ModelSettingsInput,
  ModelSettingsView,
  ModelTestInput,
  ModelTestResult,
  AuthConfig,
  Ontology,
  PersonHit,
  Proposal,
  Question,
  Rating,
  RoleClearances,
  ThreadDetail,
  ThreadRole,
  ThreadSummary,
  VoiceTurn,
} from "./types";

/** A failed API call: HTTP status (0 for a network failure), stable code, safe message. */
export class ApiError extends Error {
  status: number;
  code: string;
  details: unknown;
  constructor(status: number, code: string, message: string, details?: unknown) {
    super(message);
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

/** One line a person can read: the server's message with its code and status. */
export function describeError(e: unknown): string {
  if (e instanceof ApiError) {
    return e.status === 0 ? `${e.message} (${e.code})` : `${e.message} (${e.code}, HTTP ${e.status})`;
  }
  return e instanceof Error ? e.message : String(e);
}

let token: string | null = null;

export function setToken(value: string | null): void {
  token = value;
}

export function hasToken(): boolean {
  return token !== null;
}

/** Called when a request made with the cookie session is refused with 401 (the session ended). */
let onSessionEnded: (() => void) | null = null;

export function setSessionEndedHandler(fn: (() => void) | null): void {
  onSessionEnded = fn;
}

function headers(json: boolean): Record<string, string> {
  const h: Record<string, string> = { "X-Requested-With": "ko" };
  if (token !== null) h["Authorization"] = `Bearer ${token}`;
  if (json) h["Content-Type"] = "application/json";
  return h;
}

async function failure(res: Response): Promise<ApiError> {
  let body: Partial<ErrorBody> = {};
  try {
    body = (await res.json()) as Partial<ErrorBody>;
  } catch (_) {
    // not JSON: fall through to the generic text
  }
  return new ApiError(
    res.status,
    body.code ?? "http_error",
    body.error ?? `request failed with status ${res.status}`,
    body.details,
  );
}

async function send(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(path, {
      method,
      headers: headers(body !== undefined),
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
    });
  } catch (e) {
    if (isAbort(e)) throw new ApiError(0, "aborted", "stopped");
    throw new ApiError(0, "network", `cannot reach the server: ${e instanceof Error ? e.message : String(e)}`);
  }
  if (!res.ok) {
    // The cookie session ended (idle, expired or revoked): back to sign-in, said plainly.
    if (res.status === 401 && token === null && path !== "/v1/me") onSessionEnded?.();
    throw await failure(res);
  }
  return res;
}

/** A request whose body is raw bytes (a recording), not JSON. */
async function sendRaw(method: string, path: string, body: Blob, contentType: string): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(path, { method, headers: { ...headers(false), "Content-Type": contentType }, body });
  } catch (e) {
    throw new ApiError(0, "network", `cannot reach the server: ${e instanceof Error ? e.message : String(e)}`);
  }
  if (!res.ok) {
    if (res.status === 401 && token === null) onSessionEnded?.();
    throw await failure(res);
  }
  return res;
}

function isAbort(e: unknown): boolean {
  return typeof e === "object" && e !== null && (e as { name?: string }).name === "AbortError";
}

/** True for the error `ask` rejects with when the caller aborted the request. */
export function isAborted(e: unknown): boolean {
  return e instanceof ApiError && e.code === "aborted";
}

async function json<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await send(method, path, body);
  return (await res.json()) as T;
}

/** A branch name has slashes that the server's catch-all route expects literally. */
function branchPath(name: string): string {
  return name.split("/").map(encodeURIComponent).join("/");
}

/** Reads a text/event-stream response and calls `onEvent` per frame (see `api.ask`). */
async function stream(path: string, body: unknown, onEvent: (e: AskEvent) => void, signal?: AbortSignal): Promise<void> {
  const res = await send("POST", path, body, signal);
  if (!res.body) throw new ApiError(0, "no_stream", "the server sent no stream");
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  const parser = new SseParser();
  const deliver = (text: string) => {
    for (const f of parser.push(text)) {
      let data: unknown;
      try {
        data = JSON.parse(f.data);
      } catch (_) {
        continue; // a frame that is not JSON carries nothing we can show
      }
      onEvent({ event: f.event, data } as AskEvent);
    }
  };
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      deliver(decoder.decode(value, { stream: true }));
    }
    deliver(decoder.decode() + "\n\n");
  } catch (e) {
    if (isAbort(e) || signal?.aborted) throw new ApiError(0, "aborted", "stopped");
    throw new ApiError(0, "stream_broken", `the answer stream broke: ${e instanceof Error ? e.message : String(e)}`);
  }
}

export const api = {
  /** What the sign-in page offers (spec 0040). Needs no sign-in. */
  authConfig: () => json<AuthConfig>("GET", "/auth/config"),
  /** Ends the cookie session on the server and clears the cookie. */
  logout: async (): Promise<void> => {
    await send("POST", "/auth/logout", {});
  },
  me: () => json<Me>("GET", "/v1/me"),

  /**
   * POST /v1/ask: a one-shot question with no thread. Calls `onEvent` for each event as it
   * arrives. Rejects with an ApiError when the request is refused or the stream breaks; events
   * already delivered stay valid. `signal` aborts the request and the stream, which rejects
   * with code "aborted" (see `isAborted`). The screens use `askThread`; this stays for callers
   * that want no thread.
   */
  ask: (question: string, history: HistoryTurn[], onEvent: (e: AskEvent) => void, signal?: AbortSignal) =>
    stream("/v1/ask", { question, history }, onEvent, signal),

  /** POST /v1/threads/{id}/ask: the same stream, then `turn` and maybe `capture` events. */
  askThread: (thread: string, message: string, onEvent: (e: AskEvent) => void, signal?: AbortSignal) =>
    stream(`/v1/threads/${encodeURIComponent(thread)}/ask`, { message }, onEvent, signal),

  // Threads
  async threads(): Promise<ThreadSummary[]> {
    return (await json<{ threads: ThreadSummary[] }>("GET", "/v1/threads")).threads;
  },
  createThread: (title?: string) => json<ThreadSummary>("POST", "/v1/threads", title ? { title } : {}),
  thread: (id: string) => json<ThreadDetail>("GET", `/v1/threads/${encodeURIComponent(id)}`),
  /** Owner only. The server keeps the first 80 characters and answers with the summary. */
  renameThread: (id: string, title: string) =>
    json<ThreadSummary>("PATCH", `/v1/threads/${encodeURIComponent(id)}`, { title }),
  /** Owner only. Removes the thread for everyone in it; 204. */
  async deleteThread(id: string): Promise<void> {
    await send("DELETE", `/v1/threads/${encodeURIComponent(id)}`);
  },
  /** Owner only: invite or change a person's role. */
  async shareThread(id: string, person: string, role: Exclude<ThreadRole, "owner">): Promise<void> {
    await send("PUT", `/v1/threads/${encodeURIComponent(id)}/people/${encodeURIComponent(person)}`, { role });
  },
  async unshareThread(id: string, person: string): Promise<void> {
    await send("DELETE", `/v1/threads/${encodeURIComponent(id)}/people/${encodeURIComponent(person)}`);
  },
  /** People the caller may share with, matched on name; never the caller. */
  async people(q: string): Promise<PersonHit[]> {
    return (await json<{ people: PersonHit[] }>("GET", `/v1/people?q=${encodeURIComponent(q)}`)).people;
  },

  // Learning loop
  async saveCapture(id: string, confidential: boolean): Promise<void> {
    await send("POST", `/v1/captures/${encodeURIComponent(id)}/save`, { confidential });
  },
  async dismissCapture(id: string): Promise<void> {
    await send("POST", `/v1/captures/${encodeURIComponent(id)}/dismiss`, {});
  },
  async correct(turn: string, claim: string, correction: string, confidential: boolean): Promise<void> {
    await send("POST", `/v1/turns/${encodeURIComponent(turn)}/corrections`, { claim, correction, confidential });
  },
  async rate(turn: string, rating: Rating, comment?: string): Promise<void> {
    await send(
      "PUT",
      `/v1/turns/${encodeURIComponent(turn)}/rating`,
      comment === undefined || comment === "" ? { rating } : { rating, comment },
    );
  },

  // Personal memory
  async memories(): Promise<Memory[]> {
    return (await json<{ memories: Memory[] }>("GET", "/v1/memory")).memories;
  },
  addMemory: (kind: MemoryKind, text: string) => json<Memory>("POST", "/v1/memory", { kind, text }),
  updateMemory: (id: string, text: string) => json<Memory>("PATCH", `/v1/memory/${encodeURIComponent(id)}`, { text }),
  async deleteMemory(id: string): Promise<void> {
    await send("DELETE", `/v1/memory/${encodeURIComponent(id)}`);
  },
  async memoryEnabled(): Promise<boolean> {
    return (await json<{ enabled: boolean }>("GET", "/v1/memory/settings")).enabled;
  },
  async setMemoryEnabled(enabled: boolean): Promise<void> {
    await send("PUT", "/v1/memory/settings", { enabled });
  },

  createInterview: (topic: string, language: string) =>
    json<Interview>("POST", "/v1/interviews", { topic, language }),
  startInterview: (id: string) =>
    json<InterviewTurn>("POST", `/v1/interviews/${encodeURIComponent(id)}/start`, { consent: false }),
  replyInterview: (id: string, text: string, language: string, confidential: boolean) =>
    json<InterviewTurn>("POST", `/v1/interviews/${encodeURIComponent(id)}/reply`, {
      text,
      language,
      confidential,
    }),
  completeInterview: (id: string) =>
    json<InterviewDone>("POST", `/v1/interviews/${encodeURIComponent(id)}/complete`),
  async interviews(): Promise<InterviewRow[]> {
    return (await json<{ interviews: InterviewRow[] }>("GET", "/v1/interviews")).interviews;
  },
  /**
   * One voice turn: the recording is the request body (at most 25 MB; `mime` is its audio type).
   * The server transcribes it, stores the transcript as the reply and answers with the next question.
   */
  async voiceInterview(id: string, audio: Blob, mime: string, confidential: boolean): Promise<VoiceTurn> {
    const q = confidential ? "?confidential=true" : "";
    const res = await sendRaw("POST", `/v1/interviews/${encodeURIComponent(id)}/voice${q}`, audio, mime);
    return (await res.json()) as VoiceTurn;
  },

  // Erasure, roles, audit and the search index (spec 0048)
  /** Erases a source for good (its text and its key). Its author or an admin; anyone else gets a 404. */
  eraseSource: (id: string) => json<Erased>("DELETE", `/v1/sources/${encodeURIComponent(id)}`),
  async roles(): Promise<RoleClearances[]> {
    return (await json<{ roles: RoleClearances[] }>("GET", "/v1/roles")).roles;
  },
  /** Replaces the sensitivity labels a role is cleared for. */
  setClearances: (role: string, clearances: string[]) =>
    json<RoleClearances & { role: string }>("PUT", `/v1/roles/${encodeURIComponent(role)}/clearances`, { clearances }),
  /** One page of the audit export (`since` inclusive, `until` exclusive, RFC 3339). */
  async auditPage(since: string | null, until: string | null, cursor: string | null): Promise<AuditPage> {
    const q = new URLSearchParams();
    if (since) q.set("since", since);
    if (until) q.set("until", until);
    if (cursor) q.set("cursor", cursor);
    q.set("limit", "1000");
    const res = await send("GET", `/v1/audit?${q.toString()}`);
    const text = await res.text();
    return {
      lines: text.split("\n").filter((l) => l !== ""),
      next: res.headers.get("x-next-cursor"),
    };
  },
  /** Queues a rebuild of the search index; the server answers 202 at once. */
  reindex: () => json<{ job: number; index: boolean }>("POST", "/v1/admin/reindex", {}),

  async questions(): Promise<Question[]> {
    return (await json<{ questions: Question[] }>("GET", "/v1/questions")).questions;
  },

  async conflicts(): Promise<Conflict[]> {
    return (await json<{ conflicts: Conflict[] }>("GET", "/v1/conflicts")).conflicts;
  },
  /** `winner` is a claim id, or null for "both stand". */
  resolveConflict: (id: string, winner: string | null, note: string) =>
    json<{ id: string; status: string; winner: string | null; commit: string }>(
      "POST",
      `/v1/conflicts/${encodeURIComponent(id)}/resolve`,
      { winner, note },
    ),

  async ontology(): Promise<Ontology> {
    return (await json<{ ontology: Ontology }>("GET", "/v1/ontology")).ontology;
  },
  async branches(): Promise<Branch[]> {
    return (await json<{ branches: Branch[] }>("GET", "/v1/branches")).branches;
  },
  branchDiff: (name: string) => json<BranchDiff>("GET", `/v1/branches/${branchPath(name)}/diff`),
  mergeBranch: (name: string) => json<MergeResult>("POST", `/v1/branches/${branchPath(name)}/merge`, {}),
  proposeOntology: (transcript: string, slug: string) =>
    json<Proposal>("POST", "/v1/ontology/proposals", { transcript, slug }),

  // Model providers (spec 0038): admin settings, and what answers the caller (any member)
  modelSettings: () => json<ModelSettingsView>("GET", "/v1/settings/models"),
  /** Stores the choice (and the key when given). The answer is not used: the page reads the settings again. */
  async saveModelSettings(input: ModelSettingsInput): Promise<void> {
    await send("PUT", "/v1/settings/models", input);
  },
  async resetModelSettings(): Promise<void> {
    await send("DELETE", "/v1/settings/models");
  },
  testModel: (input: ModelTestInput) => json<ModelTestResult>("POST", "/v1/settings/models/test", input),
  currentModel: () => json<CurrentModel>("GET", "/v1/models/current"),

  async ledger(limit: number): Promise<LedgerCommit[]> {
    return (await json<{ commits: LedgerCommit[] }>("GET", `/v1/ledger?limit=${limit}`)).commits;
  },
};
