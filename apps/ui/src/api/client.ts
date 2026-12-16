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
  Attachments,
  FileChip,
  DocItem,
  DocKind,
  FileDetail,
  FileErased,
  VersionRow,
  VersionText,
  FileText,
  Uploaded,
  VaultItem,
  VaultPage,
  Branch,
  BranchDiff,
  AuditPage,
  Conflict,
  ConflictsPage,
  Recheck,
  CurrentModel,
  CustomItem,
  CustomItemRow,
  CustomKind,
  DevAccessChange,
  DevAccessEntry,
  DevAccessInput,
  DevAccessList,
  DevFiled,
  DevLane,
  DevNotification,
  DevPlanInput,
  DevRequest,
  DevRequestInput,
  DevRequestList,
  Effective,
  ErrorBody,
  Erased,
  HistoryTurn,
  Interview,
  InterviewState,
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
  Member,
  MemberAdded,
  MemberChange,
  MemberInput,
  MemberList,
  McpToken,
  McpTokenMade,
  SigninLink,
  Ontology,
  PersonHit,
  Proposal,
  Question,
  Rating,
  ErasureList,
  RoleClearances,
  Forked,
  SideOpened,
  StoredTurn,
  ThreadDetail,
  ThreadRole,
  ThreadSummary,
  RunInfo,
  VoiceTurn,
  LocalModsSetting,
  NodeView,
  SearchNode,
} from "./types";

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
/** Bytes as base64 (no `btoa`: not every runtime the app runs in has it). */
function base64(b: Uint8Array): string {
  let out = "";
  for (let i = 0; i < b.length; i += 3) {
    const n = (b[i] << 16) | ((b[i + 1] ?? 0) << 8) | (b[i + 2] ?? 0);
    out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63] + (i + 1 < b.length ? B64[(n >> 6) & 63] : "=") + (i + 2 < b.length ? B64[n & 63] : "=");
  }
  return out;
}

/** A failed API call: HTTP status (0 for a network failure), stable code, safe message. */
/** How many conflicts one request asks for (the server's default and a fine page). */
const CONFLICTS_PAGE = 50;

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

// --- Plain words for failures (spec 0219) -----------------------------------------------------------
// A failure that never reached the server, or that the server could not handle, is said the same way on every screen.

/** No answer from the server at all (status 0: the request failed, timed out, or the device is offline). */
export const CANT_REACH = "Can't reach the server. Check your connection and try again.";
export const OFFLINE = "You're offline. Check your connection and try again.";
export const TOO_SLOW = "The server took too long to answer. Try again.";
export const SERVER_PROBLEM = "The server had a problem. Try again in a moment.";
export const STREAM_DROPPED = "The connection dropped before the answer finished.";

/** How long a request may wait for the server's answer (spec 0219), unless changed. */
export const REQUEST_TIMEOUT_MS = 30_000;
/** How long an answer stream may go without a single byte before it counts as broken, unless changed. */
export const STREAM_IDLE_MS = 60_000;
const limits = { request: REQUEST_TIMEOUT_MS, streamIdle: STREAM_IDLE_MS };

/** Changes the two limits (tests, and a person on a very slow link). Zero or less leaves a limit as it is. */
export function setRequestTimeouts(request: number, streamIdle: number): void {
  if (request > 0) limits.request = request;
  if (streamIdle > 0) limits.streamIdle = streamIdle;
}

/** True when the device says it has no network (where it can tell). */
function deviceOffline(): boolean {
  const n = (globalThis as { navigator?: { onLine?: boolean } }).navigator;
  return n?.onLine === false;
}

/** The error for a request that got no answer: offline, too slow, or not reached. */
function unreachable(timedOut: boolean, cause: unknown): ApiError {
  const why = cause instanceof Error ? cause.message : String(cause);
  if (deviceOffline()) return new ApiError(0, "offline", OFFLINE, { cause: why });
  if (timedOut) return new ApiError(0, "timeout", TOO_SLOW);
  return new ApiError(0, "network", CANT_REACH, { cause: why });
}

/** True for a failure that never got an answer from the server (not one the caller stopped). */
export function isNetworkError(e: unknown): boolean {
  return e instanceof ApiError && e.status === 0 && (e.code === "network" || e.code === "offline" || e.code === "timeout");
}

/** What a refusal without a message of the server's means, by status. */
function statusWords(status: number): string {
  if (status >= 500) return SERVER_PROBLEM;
  switch (status) {
    case 400:
      return "The server could not read that request.";
    case 401:
      return "Your session ended. Sign in again.";
    case 403:
      return "You don't have access to that.";
    case 404:
      return "That could not be found. It may have been removed.";
    case 408:
      return TOO_SLOW;
    case 409:
      return "Someone changed this at the same time. Reload and try again.";
    case 413:
      return "That is too large to send.";
    case 429:
      return "Too many tries. Try again in a moment.";
    default:
      return "The server refused that request.";
  }
}

/** The 5xx statuses that mean "something broke on the way or on the server" (501 says a feature is off, in its own words). */
const BROKE = new Set([500, 502, 503, 504]);

/**
 * One line a person can read. No answer at all, a broken stream and a server failure are plain sentences; a refusal
 * the server explained keeps its words, with its code and status for support.
 */
export function describeError(e: unknown): string {
  if (e instanceof ApiError) {
    // No answer: the message is already one of the plain sentences above.
    if (e.status === 0) return e.message;
    if (BROKE.has(e.status) || e.code === "http_error") return statusWords(e.status);
    if (e.status === 429 && e.code === "rate_limited") return statusWords(429);
    return `${e.message} (${e.code}, HTTP ${e.status})`;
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

/** Called when any request is refused with 403 `person_erased`: the account was erased, so the session is over. */
let onPersonErased: (() => void) | null = null;

export function setPersonErasedHandler(fn: (() => void) | null): void {
  onPersonErased = fn;
}

/** The error for a refused response; the session handlers hear about the two refusals that end a session. */
async function refused(res: Response, path: string): Promise<ApiError> {
  if (res.status === 401 && token === null && path !== "/v1/me") onSessionEnded?.();
  const e = await failure(res);
  if (e.status === 403 && e.code === "person_erased") onPersonErased?.();
  return e;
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
    body.error ?? statusWords(res.status),
    body.details,
  );
}

/**
 * One request with a time limit (spec 0219): `timeoutMs` (0: none) runs until the server's headers arrive, and the
 * caller's `signal` still stops it. A request that gets no answer fails with status 0 and a plain sentence.
 */
async function send(
  method: string,
  path: string,
  body?: unknown,
  signal?: AbortSignal,
  extra?: Record<string, string>,
  timeoutMs: number = limits.request,
): Promise<Response> {
  return guarded(path, signal, timeoutMs, (s) =>
    fetch(path, {
      method,
      headers: { ...headers(body !== undefined), ...extra },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: s,
    }),
  );
}

/** Runs `go` with a signal that the caller's signal and the time limit both stop; a refused answer becomes an ApiError. */
async function guarded(path: string, signal: AbortSignal | undefined, timeoutMs: number, go: (s: AbortSignal) => Promise<Response>): Promise<Response> {
  const ctl = new AbortController();
  let timedOut = false;
  // The caller's signal stays linked after the headers: it also stops reading the body (an answer stream's Stop).
  if (signal?.aborted) ctl.abort();
  else signal?.addEventListener("abort", () => ctl.abort(), { once: true });
  const timer = timeoutMs > 0 ? setTimeout(() => { timedOut = true; ctl.abort(); }, timeoutMs) : undefined;
  let res: Response;
  try {
    res = await go(ctl.signal);
  } catch (e) {
    if (!timedOut && (isAbort(e) || signal?.aborted)) throw new ApiError(0, "aborted", "stopped");
    throw unreachable(timedOut, e);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
  // The cookie session ended (idle, expired or revoked): back to sign-in, said plainly.
  if (!res.ok) throw await refused(res, path);
  return res;
}

/** A request whose body is raw bytes (a recording), not JSON. Turning a recording into text takes a while: four times as long. */
async function sendRaw(method: string, path: string, body: Blob, contentType: string): Promise<Response> {
  return guarded(path, undefined, limits.request * 4, (s) =>
    fetch(path, { method, headers: { ...headers(false), "Content-Type": contentType }, body, signal: s }),
  );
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

/**
 * Reads a text/event-stream response and calls `onEvent` per frame (see `api.ask`). The stream is broken (code
 * `stream_broken`) when the connection drops or when `STREAM_IDLE_MS` pass without a byte (a phone that was locked).
 * `method` is POST for an ask and GET to follow a run that is already answering (spec 0229).
 */
async function stream(path: string, body: unknown, onEvent: (e: AskEvent) => void, signal?: AbortSignal, method: "POST" | "GET" = "POST"): Promise<void> {
  const ctl = new AbortController();
  const stop = () => ctl.abort();
  if (signal?.aborted) ctl.abort();
  else signal?.addEventListener("abort", stop);
  let idle = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const quiet = () => {
    if (timer !== undefined) clearTimeout(timer);
    timer = setTimeout(() => { idle = true; ctl.abort(); }, limits.streamIdle);
  };
  try {
    quiet();
    let res: Response;
    try {
      res = await send(method, path, method === "GET" ? undefined : body, ctl.signal, undefined, 0);
    } catch (e) {
      if (idle) throw unreachable(true, e);
      throw e;
    }
    if (!res.body) throw new ApiError(0, "no_stream", STREAM_DROPPED);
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
        quiet();
        const { done, value } = await reader.read();
        if (done) break;
        deliver(decoder.decode(value, { stream: true }));
      }
      deliver(decoder.decode() + "\n\n");
    } catch (e) {
      if (!idle && (isAbort(e) || signal?.aborted)) throw new ApiError(0, "aborted", "stopped");
      const why = idle ? "no data" : e instanceof Error ? e.message : String(e);
      throw new ApiError(0, "stream_broken", deviceOffline() ? OFFLINE : STREAM_DROPPED, { cause: why });
    }
  } finally {
    if (timer !== undefined) clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
  }
}

export const api = {
  /** What the sign-in page offers (spec 0040). Needs no sign-in. */
  authConfig: () => json<AuthConfig>("GET", "/auth/config"),
  /** Ends the cookie session on the server and clears the cookie. */
  logout: async (): Promise<void> => {
    await send("POST", "/auth/logout", {});
  },
  /** Asks for a sign-in link by email (spec 0208). The server answers 202 the same way for any well-formed address. */
  magicStart: async (email: string): Promise<void> => {
    await send("POST", "/auth/magic/start", { email });
  },
  /** Spends a sign-in link: the server sets the session cookie. 410 `link_invalid`, 403 `deactivated` / `person_erased`. */
  magicFinish: (token: string) => json<{ redirect: string }>("POST", "/auth/magic/finish", { token }),
  me: () => json<Me>("GET", "/v1/me"),
  /** The person names themselves. 409 `scim_managed` when the identity provider owns names. */
  renameSelf: (displayName: string) => json<{ display_name: string }>("PATCH", "/v1/me", { display_name: displayName }),

  // --- Members (spec 0208; admins only) ---
  members: () => json<MemberList>("GET", "/v1/members"),
  addMember: (input: MemberInput) => json<MemberAdded>("POST", "/v1/members", input),
  changeMember: (id: string, change: MemberChange) => json<Member>("PATCH", `/v1/members/${encodeURIComponent(id)}`, change),
  memberSigninLink: (id: string) => json<SigninLink>("POST", `/v1/members/${encodeURIComponent(id)}/signin-link`, {}),

  // --- The caller's own tokens for MCP clients (spec 0217) ---
  async mcpTokens(): Promise<McpToken[]> {
    return (await json<{ tokens: McpToken[] }>("GET", "/v1/me/mcp-tokens")).tokens;
  },
  /** Shown once. 429 `too_many_tokens` at ten. */
  createMcpToken: (name: string, days?: number) =>
    json<McpTokenMade>("POST", "/v1/me/mcp-tokens", days === undefined ? { name } : { name, days }),
  async revokeMcpToken(id: string): Promise<void> {
    await send("DELETE", `/v1/me/mcp-tokens/${encodeURIComponent(id)}`);
  },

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
  askThread: (thread: string, message: string, onEvent: (e: AskEvent) => void, signal?: AbortSignal, attachments: string[] = []) =>
    stream(
      `/v1/threads/${encodeURIComponent(thread)}/ask`,
      attachments.length === 0 ? { message } : { message, attachments },
      onEvent,
      signal,
    ),

  // --- Runs (spec 0229): an answer is a run the server owns ---
  /** GET /v1/runs: the caller's own runs, working first, then finished (kept ten minutes), newest first. */
  async runs(): Promise<RunInfo[]> {
    return (await json<{ runs: RunInfo[] }>("GET", "/v1/runs")).runs;
  },
  /**
   * GET /v1/threads/{id}/run: follows the caller's own newest run in the thread, the same stream as an ask: the frames so
   * far, then new ones, ending after the terminal one. 404 when there is none (it finished and was dropped).
   */
  followRun: (thread: string, onEvent: (e: AskEvent) => void, signal?: AbortSignal) =>
    stream(`/v1/threads/${encodeURIComponent(thread)}/run`, undefined, onEvent, signal, "GET"),
  /**
   * POST /v1/threads/{id}/stop: stops the caller's own working run there, so no turn is stored (202). 409 `finishing` once the
   * turn began to be stored (the answer arrives); 404 when nothing of theirs is working there.
   */
  stopThread: (thread: string) => json<{ state: string }>("POST", `/v1/threads/${encodeURIComponent(thread)}/stop`, {}),

  // Threads
  async threads(): Promise<ThreadSummary[]> {
    return (await json<{ threads: ThreadSummary[] }>("GET", "/v1/threads")).threads;
  },
  createThread: (title?: string) => json<ThreadSummary>("POST", "/v1/threads", title ? { title } : {}),
  thread: (id: string) => json<ThreadDetail>("GET", `/v1/threads/${encodeURIComponent(id)}`),
  /**
   * POST /v1/threads/{id}/fork (spec 0227): a new private thread of the caller's made from `turn`. `branch` copies the turns
   * up to it that the caller can read; `split` starts empty and carries a summary. 422 `nothing_to_carry` when there is
   * nothing the caller may take; 404 for a thread or turn they cannot read. Anyone who can read the thread may fork it.
   */
  forkThread: (thread: string, turn: string, mode: "branch" | "split") =>
    json<Forked>("POST", `/v1/threads/${encodeURIComponent(thread)}/fork`, { turn, mode }),
  /**
   * POST /v1/threads/{id}/sides (spec 0231): a side chat on one of the thread's turns, the caller's own, with the thread's
   * audience. 403 `read_only` for a viewer; 404 for a thread or turn the caller cannot read, and for a side chat's turn.
   */
  openSide: (thread: string, turn: string) =>
    json<SideOpened>("POST", `/v1/threads/${encodeURIComponent(thread)}/sides`, { turn }),
  /**
   * POST /v1/threads/{side}/bring-back (spec 0231): a short summary of the side chat posted into its main conversation, as
   * a turn of it (201, the stored turn with `from_side`). 422 `nothing_to_bring` when the side chat has no turn the caller
   * can read; 422 `not_a_side` for any other thread; 403 `read_only` for a viewer.
   */
  bringBack: (side: string) => json<StoredTurn>("POST", `/v1/threads/${encodeURIComponent(side)}/bring-back`, {}),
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
  /** Stores the reply and queues the interviewer's answer: 202 with the work, or 200 once it is done. */
  replyInterview: (id: string, text: string, language: string, confidential: boolean) =>
    json<InterviewState>("POST", `/v1/interviews/${encodeURIComponent(id)}/reply`, {
      text,
      language,
      confidential,
    }),
  /** Asks for the interview to be finished once every reply is answered; 202 with the work. */
  completeInterview: (id: string) =>
    json<InterviewState>("POST", `/v1/interviews/${encodeURIComponent(id)}/complete`),
  /** Queues the interview's work again after it failed. */
  retryInterview: (id: string) =>
    json<InterviewState>("POST", `/v1/interviews/${encodeURIComponent(id)}/retry`),
  /** The interview and its work. With `waitSeconds` (at most 25) the server holds the request until the work settles. */
  getInterview: (id: string, waitSeconds = 0) =>
    json<InterviewState>(
      "GET",
      `/v1/interviews/${encodeURIComponent(id)}${waitSeconds > 0 ? `?wait=${waitSeconds}` : ""}`,
    ),
  async interviews(): Promise<InterviewRow[]> {
    return (await json<{ interviews: InterviewRow[] }>("GET", "/v1/interviews")).interviews;
  },
  /**
   * One voice turn: the recording is the request body (at most 25 MB; `mime` is its audio type).
   * The server transcribes it, stores the transcript as the reply and answers with the next question.
   */
  async voiceInterview(id: string, audio: Blob, mime: string, confidential: boolean): Promise<VoiceTurn> {
    // The server stores what was heard and queues the answer; `wait` holds the request up to 20 s for it.
    const q = `${confidential ? "?confidential=true&" : "?"}wait=20`;
    const res = await sendRaw("POST", `/v1/interviews/${encodeURIComponent(id)}/voice${q}`, audio, mime);
    return (await res.json()) as VoiceTurn;
  },
  /**
   * Spoken words as text (spec 0213): the recording is the request body (at most 25 MB). Nothing is stored;
   * the text goes into a box for the person to read and send.
   */
  async transcribe(audio: Blob, mime: string): Promise<{ text: string; language: string }> {
    const res = await sendRaw("POST", "/v1/speech/transcribe", audio, mime);
    return (await res.json()) as { text: string; language: string };
  },

  // The upload vault (spec 0052)
  /**
   * The files the caller may read, newest first unless `sort` says otherwise (spec 0183).
   * `owner` "mine" or "others"; `type` a comma-separated list of groups (`pdf,documents,spreadsheets,images,audio,other`)
   * or a media-type prefix; `since` and `until` RFC 3339 times bounding when it was added; `status` `ready`, `reading`
   * or `failed`; `sort` `newest`, `oldest`, `name` or `size`. The page says `total`, how many match before paging.
   */
  async files(q: {
    placement?: string;
    q?: string;
    /** Where `q` looks (spec 0195): `name`, `content` or `all` (the server's default). */
    in?: "name" | "content" | "all";
    owner?: "mine" | "others";
    type?: string;
    since?: string;
    until?: string;
    status?: string;
    sort?: string;
    /** Only the documents made from this thread (spec 0211), each with `origin: {thread, message}`. */
    originThread?: string;
    cursor?: string | null;
    limit?: number;
  }): Promise<VaultPage> {
    const p = new URLSearchParams();
    if (q.placement) p.set("placement", q.placement);
    if (q.q) p.set("q", q.q);
    if (q.q && q.in && q.in !== "all") p.set("in", q.in);
    if (q.owner) p.set("owner", q.owner);
    if (q.type) p.set("type", q.type);
    if (q.since) p.set("since", q.since);
    if (q.until) p.set("until", q.until);
    if (q.status) p.set("status", q.status);
    if (q.sort) p.set("sort", q.sort);
    if (q.originThread) p.set("origin_thread", q.originThread);
    if (q.cursor) p.set("cursor", q.cursor);
    if (q.limit) p.set("limit", String(q.limit));
    const qs = p.toString();
    return json<VaultPage>("GET", `/v1/files${qs === "" ? "" : `?${qs}`}`);
  },
  file: (id: string) => json<FileDetail>("GET", `/v1/files/${encodeURIComponent(id)}`),
  fileText: (id: string) => json<FileText>("GET", `/v1/files/${encodeURIComponent(id)}/text`),
  /**
   * Uploads a picked file as multipart form data (`file`, `placement`, `labels`). The browser
   * sets the Content-Type with its boundary, so none is given here. 201 for a new file, 200
   * with `duplicate: true` when the same bytes are already in that place.
   */
  async uploadFile(file: Blob, name: string, placement: string, labels: string[]): Promise<Uploaded> {
    const form = new FormData();
    form.append("placement", placement);
    if (labels.length > 0) form.append("labels", labels.join(","));
    form.append("file", file, name);
    let res: Response;
    try {
      res = await fetch("/v1/files", { method: "POST", headers: headers(false), body: form });
    } catch (e) {
      throw unreachable(false, e);
    }
    if (!res.ok) throw await refused(res, "/v1/files");
    return (await res.json()) as Uploaded;
  },
  /** One plain request with this session's credentials (bearer token or cookie): for an upload in parts (spec 0214). */
  send: (method: string, path: string, body?: Blob | string, contentType?: string): Promise<Response> =>
    fetch(path, {
      method,
      credentials: "same-origin",
      headers: { ...headers(false), ...(contentType ? { "Content-Type": contentType } : {}) },
      body,
    }),
  /**
   * A document written in the app or made from a chat (spec 0205): version 1 of a new item. `kind` says how `text` is read:
   * Markdown, CSV for a table, or one JSON object for a chart. `origin` names the thread and message it was made from.
   */
  createDocument: (input: {
    name: string;
    kind: DocKind;
    text: string;
    placement?: string;
    labels?: string[];
    note?: string;
    origin?: { thread: string; message: string };
  }) => json<DocItem>("POST", "/v1/files/documents", input),
  /** Saves `text` as the next version; `base_version` is the one the edit started from (409 `version_conflict` otherwise). */
  saveFileText: (id: string, text: string, baseVersion: number, note?: string) =>
    json<DocItem>("PUT", `/v1/files/${encodeURIComponent(id)}/text`, { text, base_version: baseVersion, ...(note ? { note } : {}) }),
  fileVersions: async (id: string): Promise<VersionRow[]> =>
    (await json<{ versions: VersionRow[] }>("GET", `/v1/files/${encodeURIComponent(id)}/versions`)).versions,
  fileVersion: (id: string, n: number) => json<VersionText>("GET", `/v1/files/${encodeURIComponent(id)}/versions/${n}`),
  restoreFileVersion: (id: string, n: number, baseVersion: number) =>
    json<DocItem>("POST", `/v1/files/${encodeURIComponent(id)}/versions/${n}/restore`, { base_version: baseVersion }),
  /** The original bytes. The server sends them as an attachment, never as a page. */
  async downloadFile(id: string): Promise<Blob> {
    const res = await send("GET", `/v1/files/${encodeURIComponent(id)}/content`);
    return await res.blob();
  },
  /**
   * A one-time address for the file's bytes, for a browser that opens the download itself and so
   * cannot send the bearer token (spec 0065). Good for one use and a minute; the token is never in it.
   */
  fileDownloadLink: (id: string) =>
    json<{ url: string; expires_in_seconds: number }>("POST", `/v1/files/${encodeURIComponent(id)}/download-link`, {}),
  /** Widens who sees a file: `company` or `team:<id>`. The person who added it, or an admin. */
  shareFile: (id: string, placement: string) =>
    json<VaultItem>("POST", `/v1/files/${encodeURIComponent(id)}/share`, { placement }),
  setFileLabels: (id: string, labels: string[]) =>
    json<VaultItem>("PUT", `/v1/files/${encodeURIComponent(id)}/labels`, { labels }),
  /** Adds the caller's own view of a file. It is kept as their view, never as a fact. */
  perceiveFile: (id: string, text: string, scope: string) =>
    json<{ id: string; item: string }>("POST", `/v1/files/${encodeURIComponent(id)}/perceptions`, { text, scope }),
  eraseFile: (id: string) => json<FileErased>("DELETE", `/v1/files/${encodeURIComponent(id)}`),
  attachToInterview: (interview: string, item: string) =>
    json<FileChip>("POST", `/v1/interviews/${encodeURIComponent(interview)}/attachments`, { item }),
  interviewAttachments: (interview: string) =>
    json<Attachments>("GET", `/v1/interviews/${encodeURIComponent(interview)}/attachments`),
  /** Attaches a file as evidence in a conflict, for one side (a claim id) or the conflict as a whole. */
  addConflictEvidence: (conflict: string, item: string, side: string | null) =>
    json<FileChip>("POST", `/v1/conflicts/${encodeURIComponent(conflict)}/evidence`, side ? { item, side } : { item }),

  /** Renames the workspace (admin only; spec 0185). */
  renameTenant: (name: string) => json<{ slug: string; name: string }>("PATCH", "/v1/tenant", { name }),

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
  /** Every erasure with the state of its purge, newest first (admins; spec 0068). */
  erasures: () => json<ErasureList>("GET", "/v1/admin/erasures"),
  /** Queues a rebuild of the search index; the server answers 202 at once. */
  reindex: () => json<{ job: number; index: boolean }>("POST", "/v1/admin/reindex", {}),

  async questions(): Promise<Question[]> {
    return (await json<{ questions: Question[] }>("GET", "/v1/questions")).questions;
  },

  /** One page of conflicts (open, or `include=closed`), `limit` of them, after `cursor` (spec 0201). */
  async conflictsPage(opts: { closed?: boolean; limit?: number; cursor?: string | null }): Promise<ConflictsPage> {
    const q: string[] = [];
    if (opts.closed) q.push("include=closed");
    q.push(`limit=${opts.limit ?? CONFLICTS_PAGE}`);
    if (opts.cursor) q.push(`cursor=${encodeURIComponent(opts.cursor)}`);
    const r = await json<{ conflicts: Conflict[]; next_cursor?: string | null }>("GET", `/v1/conflicts?${q.join("&")}`);
    return { conflicts: r.conflicts, next_cursor: r.next_cursor ?? null };
  },
  /** How many conflicts are open, without their sides or files (the badge). */
  async conflictCount(): Promise<number> {
    return (await json<{ open: number }>("GET", "/v1/conflicts?count=1")).open;
  },
  /** Where the re-check of saved statements stands (admin). */
  recheckStatus: () => json<Recheck>("GET", "/v1/conflicts/recheck"),
  /** Starts a re-check pass (admin): what is new since the last pass, or with `full` every statement. 409 `recheck_running` while one runs. */
  startRecheck: (full: boolean) =>
    json<{ pass: string; status: string; statements_total: number; max_model_calls: number | null; full: boolean; resumed: boolean }>(
      "POST",
      "/v1/conflicts/recheck",
      full ? { full: true } : {},
    ),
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

  // Local mods (specs 0119 and 0120)
  /** The organisation's switch for local code mods. Read-only here: only an admin can change it, elsewhere. */
  localMods: () => json<LocalModsSetting>("GET", "/v1/admin/local-mods"),
  /** Knowledge search (the route the MCP search tool uses). The relay for a mod's `search` capability. */
  async searchNodes(q: string, limit: number): Promise<SearchNode[]> {
    const r = await json<{ nodes: SearchNode[] }>("GET", `/v1/search?q=${encodeURIComponent(q)}&limit=${limit}`);
    return r.nodes;
  },
  /** One node and its readable edges. The relay for a mod's `read_record` capability. */
  node: (id: string) => json<NodeView>("GET", `/v1/nodes/${encodeURIComponent(id)}`),

  // Customisation as data (spec 0098)
  /** What applies to the caller, merged, with the source of every part and what was skipped. */
  customEffective: () => json<Effective>("GET", "/v1/custom/effective"),
  /** What the caller can see, without content. `scope`: personal, org, team or team:<id>. */
  async customItems(scope?: string, kind?: CustomKind): Promise<CustomItemRow[]> {
    const q = new URLSearchParams();
    if (scope) q.set("scope", scope);
    if (kind) q.set("kind", kind);
    const qs = q.toString();
    return (await json<{ items: CustomItemRow[] }>("GET", `/v1/custom/items${qs ? `?${qs}` : ""}`)).items;
  },
  customItem: (id: string) => json<CustomItem>("GET", `/v1/custom/items/${encodeURIComponent(id)}`),
  /** Creates (no `ifMatch`) or replaces (`ifMatch`: the version being replaced) a personal or organisation item. */
  async putCustomItem(
    id: string,
    body: { kind: CustomKind; name: string; scope: "personal" | "org"; content: unknown; mandatory?: boolean },
    ifMatch?: number,
  ): Promise<CustomItem> {
    const res = await send("PUT", `/v1/custom/items/${encodeURIComponent(id)}`, body, undefined, ifMatch === undefined ? undefined : { "If-Match": String(ifMatch) });
    return (await res.json()) as CustomItem;
  },
  async deleteCustomItem(id: string): Promise<void> {
    await send("DELETE", `/v1/custom/items/${encodeURIComponent(id)}`);
  },
  shareCustomItem: (id: string, team: string) =>
    json<CustomItem>("POST", `/v1/custom/items/${encodeURIComponent(id)}/share`, { team }),
  enableCustomItem: (id: string) => json<{ id: string; enabled: boolean }>("POST", `/v1/custom/items/${encodeURIComponent(id)}/enable`, {}),
  disableCustomItem: (id: string) => json<{ id: string; enabled: boolean }>("POST", `/v1/custom/items/${encodeURIComponent(id)}/disable`, {}),

  // Dev access (specs 0097, 0100): every route is a 404 for a person without the flag
  async devRequests(): Promise<DevRequest[]> {
    return (await json<{ requests: DevRequest[] }>("GET", "/v1/dev/requests")).requests;
  },
  fileDevRequest: (input: DevRequestInput) => json<DevFiled>("POST", "/v1/dev/requests", input),
  cancelDevRequest: (id: string) => json<DevRequest>("POST", `/v1/dev/requests/${encodeURIComponent(id)}/cancel`, {}),
  /** Switches this person's session to a canary build (cookie), spec 0100. */
  async setCanary(canaryId: string): Promise<void> {
    await send("POST", "/v1/dev/canary", { canary_id: canaryId });
  },
  /** Back to the normal build. */
  async clearCanary(): Promise<void> {
    await send("DELETE", "/v1/dev/canary");
  },
  // Specs 0220 to 0223 (the shared contract's routes R2 to R20)
  devRequestList: (scope: "mine" | "all") => json<DevRequestList>("GET", `/v1/dev/requests?scope=${scope}`),
  devRequest: (id: string) => json<DevRequest>("GET", `/v1/dev/requests/${encodeURIComponent(id)}`),
  editDevRequest: (id: string, body: { title?: string; description?: string }) =>
    json<DevRequest>("PATCH", `/v1/dev/requests/${encodeURIComponent(id)}`, body),
  shapeDevRequest: (id: string) => json<DevRequest>("POST", `/v1/dev/requests/${encodeURIComponent(id)}/shape`, {}),
  answerDevRequest: (id: string, answers: { id: string; answer: string }[]) =>
    json<DevRequest>("POST", `/v1/dev/requests/${encodeURIComponent(id)}/answers`, { answers }),
  approveDevRequest: (id: string, plan?: DevPlanInput) =>
    json<DevFiled>("POST", `/v1/dev/requests/${encodeURIComponent(id)}/approve`, plan ? { plan } : {}),
  setDevLane: (id: string, lane: DevLane) => json<DevRequest>("POST", `/v1/dev/requests/${encodeURIComponent(id)}/lane`, { lane }),
  reviseDevRequest: (id: string, message: string) =>
    json<DevFiled>("POST", `/v1/dev/requests/${encodeURIComponent(id)}/revise`, { message }),
  looksGood: (id: string) => json<DevRequest>("POST", `/v1/dev/requests/${encodeURIComponent(id)}/looks-good`, {}),
  /** A before or after picture of a request (R12), as a `data:` URL an `Image` shows: the bytes need the session. */
  async devScreenshot(id: string, which: "before" | "after"): Promise<string> {
    const res = await send("GET", `/v1/dev/requests/${encodeURIComponent(id)}/screenshots/${which}`);
    return `data:image/png;base64,${base64(new Uint8Array(await res.arrayBuffer()))}`;
  },
  devNotifications: () => json<{ unread: number; items: DevNotification[] }>("GET", "/v1/dev/notifications"),
  readDevNotifications: (body: { ids: string[] } | { all: true }) => json<{ unread: number }>("POST", "/v1/dev/notifications/read", body),
  devAccess: () => json<DevAccessList>("GET", "/v1/dev/access"),
  addDevAccess: (input: DevAccessInput) => json<DevAccessEntry>("POST", "/v1/dev/access", input),
  changeDevAccess: (id: string, body: { role?: string; monthly_runs?: number | null }) =>
    json<DevAccessEntry>("PATCH", `/v1/dev/access/${encodeURIComponent(id)}`, body),
  removeDevAccess: (id: string) => json<{ removed: true }>("DELETE", `/v1/dev/access/${encodeURIComponent(id)}`),
  async devAccessAudit(limit = 50): Promise<DevAccessChange[]> {
    return (await json<{ changes: DevAccessChange[] }>("GET", `/v1/dev/access/audit?limit=${limit}`)).changes;
  },

  async ledger(limit: number): Promise<LedgerCommit[]> {
    return (await json<{ commits: LedgerCommit[] }>("GET", `/v1/ledger?limit=${limit}`)).commits;
  },
};
