// The only module that calls fetch. Screens import `api` from here.
//
// Auth: a bearer token held in memory only (nsh's web Storage is plaintext localStorage).
// Spec 0030 replaces this with cookie sessions; that change is confined to `headers()`
// and `signOut()` below.

import { SseParser } from "./sse";
import type {
  AskEvent,
  Branch,
  BranchDiff,
  Conflict,
  ErrorBody,
  HistoryTurn,
  Interview,
  InterviewDone,
  InterviewTurn,
  LedgerCommit,
  Me,
  MergeResult,
  Ontology,
  Proposal,
  Question,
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

function headers(json: boolean): Record<string, string> {
  const h: Record<string, string> = {};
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
  if (!res.ok) throw await failure(res);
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

export const api = {
  me: () => json<Me>("GET", "/v1/me"),

  /**
   * POST /v1/ask. Calls `onEvent` for each event as it arrives. Rejects with an ApiError
   * when the request is refused or the stream breaks; events already delivered stay valid.
   * `history` is the thread's previous turns (newest last, at most three); `signal` aborts
   * the request and the stream, which rejects with code "aborted" (see `isAborted`).
   */
  async ask(
    question: string,
    history: HistoryTurn[],
    onEvent: (e: AskEvent) => void,
    signal?: AbortSignal,
  ): Promise<void> {
    const res = await send("POST", "/v1/ask", { question, history }, signal);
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

  async ledger(limit: number): Promise<LedgerCommit[]> {
    return (await json<{ commits: LedgerCommit[] }>("GET", `/v1/ledger?limit=${limit}`)).commits;
  },
};
