// Hand-written types for the HTTP API (crates/api/src/routes.rs, views.rs).
// When the API changes, this file and client.ts are the only places to update.

export interface Me {
  person: string;
  display_name: string | null;
  /** The name was made from the start of the address at sign-in, not given by anyone: the greeting leaves it out and
   * the person is asked what to call them. Absent on an older server. */
  name_from_email?: boolean;
  roles: string[];
  tenant: { slug: string; name: string };
  /** Actions the person holds: "merge", "resolve_conflict", "manage_skill", "admin" (spec 0033). */
  can: string[];
  /** The teams the person is in (spec 0052): a file can be shared with one of them. Absent on an older server. */
  teams?: { id: string; name: string }[];
  /** Operator-granted dev access (spec 0097): shows the dev panel. Absent on an older server. */
  dev_access?: boolean;
  /** The canary build this session is switched to (spec 0100), or null. Absent on an older server. */
  canary?: string | null;
  /** The person's dev role (specs 0220, 0223): absent on an older server, where `dev_access` means an engineer. */
  dev_role?: DevRole | null;
  /** Edits who may use the dev panel (spec 0223). Grants no dev access by itself. */
  dev_operator?: boolean;
  /** Unread dev notifications (spec 0222). */
  dev_unread?: number;
}

/** `GET /auth/config`: what the sign-in card offers. */
export interface AuthConfig {
  oidc: boolean;
  /** The button label's provider ("Google"); null without OpenID Connect. */
  provider_name: string | null;
  dev_tokens: boolean;
  /** Sign-in by emailed link is on (spec 0208). The server leaves the key out when it is off. */
  magic_link?: boolean;
}

/** One person of the workspace, as `GET /v1/members` lists them (spec 0208). Admins only. */
export interface Member {
  id: string;
  name: string;
  email: string | null;
  admin: boolean;
  active: boolean;
  /** RFC 3339, or null when the person never signed in. */
  last_sign_in: string | null;
  invited_by: string | null;
  /** Never signed in. */
  pending: boolean;
}

export interface MemberList {
  members: Member[];
  /** An identity provider (SCIM) owns adding, renaming, activating and deactivating. */
  scim_managed: boolean;
  /** Sign-in by emailed link is on: an invitation can send one. */
  magic_link: boolean;
}

export interface MemberAdded {
  member: Member;
  link_sent: boolean;
}

export interface MemberInput {
  email: string;
  name?: string;
  admin?: boolean;
  send_link?: boolean;
}

export interface MemberChange {
  admin?: boolean;
  active?: boolean;
  name?: string;
}

/** `POST /v1/members/{id}/signin-link`: a one-time link to hand over. */
export interface SigninLink {
  url: string;
  expires_at: string;
  expires_in_seconds: number;
}

/** One of the caller's own tokens for an MCP client (spec 0217). The token itself is never listed. */
export interface McpToken {
  id: string;
  name: string;
  created_at: string;
  expires_at: string;
  last_used_at: string | null;
}

/** A token just made: the only time `token` is shown. */
export interface McpTokenMade extends McpToken {
  token: string;
}

export interface ErrorBody {
  error: string;
  code: string;
  details?: unknown;
}

export interface Citation {
  index: number;
  claim: string;
  statement: string;
  probability: number;
  kind: string;
  sources: string[];
  /**
   * What each cited source quotes, when the server says (spec 0214): the file it was cut from, that file's type and
   * the start of its text. A source of a video starts with the time it was said (`[12:40] ...`). Absent, or shorter
   * than `sources`, when the server sends less; the evidence then shows the source without it.
   */
  quotes?: CitedQuote[];
}

/** One cited source as the answer quotes it (`Citation.quotes`). */
export interface CitedQuote {
  /** The source's id, as in `Citation.sources`. */
  source: string;
  /** The vault item the source was cut from; null when it came from somewhere else or the reader may not see it. */
  file?: string | null;
  /** That item's type (`video/webm`); null or absent when not known. */
  mime?: string | null;
  /** The start of the source's text. */
  text?: string | null;
}

export interface Answered {
  text: string;
  citations: Citation[];
  confidence: number;
  open_conflicts: string[];
  packs_used: string[];
  /**
   * "views_only" when every cited statement is a perception (someone's impression, not a
   * measured fact; spec 0037). Absent otherwise.
   */
  basis?: "views_only" | null;
  /** The model that wrote this answer (spec 0038); absent in turns stored before it existed. */
  model?: ModelUsed | null;
  /**
   * The names of the attached files the answer read (spec 0052), in the order `[A1]`, `[A2]`
   * number them. A null is a file the reader may not see: the position stays.
   */
  attachments_used?: (string | null)[];
}

/** Which provider and model produced an answer (`{ provider, model }` from the chat model's info). */
export interface ModelUsed {
  provider: string;
  model: string;
}

/** A previous turn of the thread, sent with each one-shot question (POST /v1/ask only). */
export interface HistoryTurn {
  question: string;
  answer: string;
}

/**
 * One server-sent event of POST /v1/ask and POST /v1/threads/{id}/ask. `data:` is the step's
 * inner payload. A thread ask ends with one of the terminal events (answer, clarify,
 * unanswered, noted, error), then `turn` (the stored turn) and, when offered, `capture`.
 */
export type AskEvent =
  | { event: "ack"; data: { text: string } }
  | { event: "tool"; data: { tool: string; detail: string } }
  | { event: "clarify"; data: { question: string } }
  | { event: "answer"; data: Answered }
  /** `question` is the queued question's id, or null when the server did not queue it. */
  | { event: "unanswered"; data: { text: string; question: string | null; reason?: UnansweredReason | null } }
  /**
   * The message stated a fact or a preference and asked nothing: one line of acknowledgement.
   * `kind` "preference" means the server remembers it about the person (the memory exists by
   * the time the stream ends); "knowledge" may come with a capture offer (spec 0034).
   */
  | { event: "noted"; data: { text: string; kind: NotedKind } }
  | { event: "error"; data: ErrorBody }
  /** Thread asks only, after the terminal event: the turn as stored (its id is needed to rate or correct). */
  | { event: "turn"; data: StoredTurn }
  /** Thread asks only, after `turn`: an offer to save what the person stated. */
  | { event: "capture"; data: CaptureProposal }
  /** Spec 0229: the run was stopped on the server (`POST /v1/threads/{id}/stop`) before its turn was stored. Data `{}`. */
  | { event: "stopped"; data: Record<string, unknown> };

// --- Threads, captures, memory (spec 0032, routes of spec 0033 part A) -----------------

export type ThreadRole = "owner" | "participant" | "viewer";

/** Why a question went unanswered (spec 0036); absent in turns stored before it existed. */
export type UnansweredReason =
  | { kind: "no_candidates" }
  | { kind: "model_said_not_answerable" }
  | { kind: "no_valid_citations" }
  | { kind: "low_confidence"; confidence: number; min_confidence: number };

export type NotedKind = "preference" | "knowledge";

/** A person as GET /v1/people lists them: id and display name only (never the caller). */
export interface PersonHit {
  id: string;
  display_name: string;
}

/** A person in a thread, with their role (the owner is listed too). */
export interface ThreadPerson {
  person: string;
  display_name: string | null;
  role: ThreadRole;
}

/**
 * One row of GET /v1/threads, and the head of GET /v1/threads/{id}. `role` is the caller's.
 * `shared` is true when anyone besides the owner is in it. `title` is empty until the first
 * turn names it (the server uses the first message).
 */
export interface ThreadSummary {
  id: string;
  title: string;
  role: ThreadRole;
  owner: string;
  shared: boolean;
  created_at: string;
  updated_at: string;
  /**
   * Spec 0227: a branch or a new chat made from another conversation says which (null for any other thread). Absent from a
   * server older than 0227, which reads as null.
   */
  origin_kind?: "branch" | "split" | null;
  /** The title of the conversation it was made from, when the caller can read it (null otherwise, or with no origin). */
  parent_title?: string | null;
  /** Spec 0229: the caller has an answer running in it now (absent from an older server, which reads as false). */
  running?: boolean;
  /** Spec 0229: when the newest turn the caller can see was stored (null: none; absent from an older server). */
  last_turn_at?: string | null;
}

/** Where a run stands (spec 0229). */
export type RunState = "working" | "done" | "error" | "stopped";

/** One of the caller's own runs, as `GET /v1/runs` lists them: working first, then finished, newest first. */
export interface RunInfo {
  thread: string;
  started_at: string;
  state: RunState;
  /** The stored turn, once the run is done. */
  turn: string | null;
  message: string;
}

/** Where a forked conversation came from (spec 0227 rule 13). The code says fork/origin; "branch" here is a chat branch. */
export interface ThreadOrigin {
  kind: "branch" | "split" | "side";
  /** The conversation it was made from. */
  parent: string;
  /** The parent's turn it was made from. */
  turn: string;
  /** That turn's index in the parent. */
  at_index: number;
  /** The parent's title when the caller can read the parent; null when they cannot. */
  parent_title: string | null;
}

/** One branch or new chat made from a conversation, as GET /v1/threads/{id} lists them (newest first). */
export interface ThreadFork {
  id: string;
  title: string;
  kind: "branch" | "split";
  updated_at: string;
}

/**
 * One side chat on a turn of a conversation (spec 0231), as GET /v1/threads/{id} lists them in `sides`: newest activity
 * first, only those the caller can read. `turn` is the anchor turn's id; `turns` how many of its turns the caller can see;
 * `running` whether the caller has an answer running in it now.
 */
export interface ThreadSide {
  id: string;
  turn: string;
  title: string;
  turns: number;
  updated_at: string;
  running: boolean;
}

/** POST /v1/threads/{id}/sides (spec 0231): the new side chat's row, where it came from, and its turns (0). */
export type SideOpened = Omit<ThreadSummary, "origin_kind"> & {
  origin_kind: "side";
  origin: ThreadOrigin;
  turns: number;
};

/** A turn that brought a side chat back into its main conversation names it; `title` is null when the reader can't read it. */
export interface FromSide {
  thread: string;
  title: string | null;
}

/** POST /v1/threads/{id}/fork: the new thread's summary, where it came from, and how many turns went with it. */
export type Forked = ThreadSummary & {
  origin: ThreadOrigin;
  /** Turns copied (a branch) or summarised (a new chat). */
  carried: number;
  /** Turns up to the chosen one the caller could not read, which were left out. */
  left_out: number;
};

/**
 * A turn as the server stores it. `steps` replays the stream (ack, tool..., then the
 * terminal event) in the same `{ event, data }` shape the SSE uses, so a stored turn and a
 * streamed one go through the same code.
 */
export interface StoredTurn {
  id: string;
  index: number;
  asker: string;
  at: string;
  message: string;
  /** The message rewritten to stand alone; the message itself when nothing was rewritten. */
  standalone_question: string;
  intent: "question" | "statement" | "correction" | "preference" | "other";
  /** The fact, correction or preference the router found, or null. */
  noted: string | null;
  steps: AskEvent[];
  /** The caller's own proposal for this turn, while it is offered or after it was decided. */
  capture: CaptureProposal | null;
  /** The caller's own rating. */
  rating: Rating | null;
  /** Files attached to this turn that the reader may see (spec 0052). Absent without a vault. */
  attachments?: Attachments;
  /** For each file the answer used: its `[A1]` marker (null when the number cannot be told) and name (null: not visible). */
  attachment_refs?: { marker: string | null; name: string | null }[];
  /**
   * Spec 0231: a turn that brought a side chat back (its message is empty and its outcome the summary); null for any other
   * turn, absent from an older server.
   */
  from_side?: FromSide | null;
}

/** A turn the reader may not see: only who asked and when. */
export interface HiddenTurn {
  hidden: true;
  index: number;
  asker: string;
  at: string;
}

export interface ThreadDetail extends ThreadSummary {
  people: ThreadPerson[];
  turns: (StoredTurn | HiddenTurn)[];
  /** Files attached to the conversation that the reader may see (spec 0052). */
  attachments?: Attachments;
  /** Spec 0227: where this conversation was made from; null (or absent, before 0227) for any other thread. */
  origin?: ThreadOrigin | null;
  /** A new chat from here: the summary it carries, when the caller may read it; null otherwise. */
  carried?: string | null;
  /** The branches and new chats made from this conversation that the caller can read, newest first. */
  forks?: ThreadFork[];
  /** Spec 0231: the side chats on this conversation's turns that the caller can read (empty for a side chat itself). */
  sides?: ThreadSide[];
}

export type Rating = "helpful" | "not_helpful";

export interface CaptureProposal {
  id: string;
  turn: string;
  text: string;
  /** "statement", or "correction" when the person corrected a cited claim. */
  kind: "statement" | "correction";
  /** The corrected claim, for a correction. */
  claim: string | null;
  status: "offered" | "saved" | "dismissed";
}

export type MemoryKind = "about_me" | "preference" | "working_context";

export interface Memory {
  id: string;
  kind: MemoryKind;
  text: string;
  from_thread: string | null;
  created_at: string;
  updated_at: string;
}

export interface Interview {
  id: string;
  status: string;
  topic: string;
  mode: string;
  language: string;
}

/** One row of `GET /v1/interviews`: the caller's own, or (for an admin) anyone's. */
export interface InterviewRow {
  id: string;
  topic: string;
  mode: string;
  /** "scheduled", "active", "completed" or another status the server adds. */
  status: string;
  language: string;
  created_at: string;
  interviewee: string;
  interviewee_name: string | null;
  own: boolean;
  /** True for the caller's own interview that is scheduled (start it) or active (resume it). */
  resumable: boolean;
  /** Only on the caller's own rows: how many replies were given and the interviewer's last message. */
  replies?: number;
  last_interviewer?: string | null;
}

/** `POST /v1/interviews/{id}/voice` (spec 0048): what was heard, and the next question. */
export interface VoiceTurn extends Omit<InterviewState, "transcript"> {
  /** What was heard in the recording. */
  transcript: { text: string; language: string };
  /** The interview's own lines (the text routes call these `transcript`). */
  conversation: InterviewLine[];
  /**
   * The interviewer's message as base64 audio: only when the server has a text-to-speech provider
   * and the work was done before the request returned (spec 0065). Otherwise null.
   */
  audio: string | null;
  audio_mime: string | null;
}

/** Where the removal of erased text from stored history stands (spec 0068). Times only, never text. */
export interface Purge {
  state: "pending" | "done" | "overdue";
  erased_at: string;
  /** When the purge ran; null until it has. */
  purged_at: string | null;
  /** The time by which it must have run. */
  due_at: string;
  /** Present only while the storage cannot remove erased text from its history at all. */
  reason?: string;
}

/** `DELETE /v1/sources/{id}`. */
export interface Erased {
  source: string;
  already_erased: boolean;
  retracted_claims: string[];
  /** Added by spec 0068; absent from an older server, and null when no erasure commit exists. */
  purge?: Purge | null;
  /** Days within which stored history is purged and older backups must have expired. */
  purge_days?: number;
}

/** One row of `GET /v1/admin/erasures`. */
export interface ErasureRow {
  commit: string;
  kind: "source" | "person" | "file" | "connector";
  sources: string[];
  /** The person or the file the erasure was for, when it was for one. */
  subject: string | null;
  purge: Purge;
}

export interface ErasureList {
  purge_days: number;
  erasures: ErasureRow[];
}

export interface RoleClearances {
  name: string;
  clearances: string[];
}

export interface AuditPage {
  /** One JSON object per line, as the server sent them. */
  lines: string[];
  /** Pass back as `cursor` for the next page; null on the last one. */
  next: string | null;
}

export interface InterviewTurn {
  interviewer: string;
  done: boolean;
}

/** Where an interview's queued work stands (spec 0062): `GET /v1/interviews/{id}` and the 202s. */
export interface InterviewWork {
  state: "queued" | "running" | "done" | "failed";
  /** Replies still to be answered, plus one while the finish is still to be done. */
  pending: number;
  /** A plain message, only when `state` is "failed". */
  error: string | null;
}

/** One line of the conversation as the interviewee sees it. */
export interface InterviewLine {
  speaker: "interviewer" | "interviewee";
  text: string | null;
}

/**
 * The interview with its transcript and work: `GET /v1/interviews/{id}`, and what `reply`,
 * `complete` and `retry` answer (202 while there is work left, 200 once there is none).
 */
export interface InterviewState {
  id: string;
  topic: string;
  mode: string;
  status: string;
  language: string;
  created_at: string;
  /** How many replies are stored; the reply just posted is the last of them. */
  replies: number;
  transcript: InterviewLine[];
  /** The interviewer's latest message; null in a 202 (the answer is not there yet). */
  interviewer: string | null;
  done: boolean;
  /** The person asked to finish and it is not done yet. */
  finishing: boolean;
  work: InterviewWork;
}

export interface Question {
  id: string;
  text: string;
  status: string;
  priority: number;
  score: number;
  target: unknown;
  /** How many times people hit this gap. */
  asks: number;
}

export interface ConflictClaim {
  id: string;
  statement: string;
  kind: string;
  probability: number;
}

export interface Conflict {
  id: string;
  status: string;
  /** Why a conflict was closed without a decision; "a side was withdrawn" after an erasure or correction. */
  closed_reason?: string | null;
  summary: string;
  owner: unknown;
  opened_at: string;
  claims: ConflictClaim[];
  /** Files attached as evidence (spec 0052): to the conflict, and by the id of each side's claim. */
  evidence?: Attachments & { sides: Record<string, Attachments> };
}

/** A page of `GET /v1/conflicts` (spec 0201): `next_cursor` is present only while more follow. */
export interface ConflictsPage {
  conflicts: Conflict[];
  next_cursor: string | null;
}

export type RecheckState = "idle" | "running" | "done" | "stopped_at_cap" | "failed";

/** `GET /v1/conflicts/recheck` (spec 0199): the latest re-check pass. Numbers and times only. */
export interface Recheck {
  status: RecheckState;
  pass: string | null;
  full: boolean;
  statements_checked: number;
  statements_total: number;
  /** Statements the model gave no usable answer for; the next pass looks at them again. */
  statements_unchecked: number;
  model_calls: number;
  max_model_calls: number | null;
  conflicts_found: number;
  contradictions_found: number;
  started_at: string | null;
  finished_at: string | null;
}

export interface OntologyProp {
  name: string;
  kind?: string;
  required?: boolean;
  description?: string;
}

export interface OntologyType {
  name: string;
  description: string;
  props: OntologyProp[];
}

export interface OntologyRelation {
  name: string;
  from: string;
  to: string;
  description: string;
}

export interface Ontology {
  types: OntologyType[];
  relations: OntologyRelation[];
}

export interface Branch {
  name: string;
  head: string;
}

export interface DiffEntry {
  kind: "node" | "edge";
  id: string;
  change: "added" | "removed" | "changed";
  type: string | null;
}

export interface BranchDiff {
  entries: DiffEntry[];
  /** Rendered text of the ontology change, or null when the branch has none. */
  ontology_diff: string | null;
}

export interface MergeResult {
  outcome: "up_to_date" | "fast_forward" | "merged";
  commit?: string;
}

export interface Proposal {
  branch: string;
  commit: string;
  rationale: string;
  diff: string;
}

export interface LedgerCommit {
  id: string;
  /** "system" or an object such as { person: id }. */
  actor: unknown;
  /** "human" or an object such as { interview: id }. */
  cause: unknown;
  message: string;
  at: string;
}

// --- Model providers as a tenant setting (spec 0038 part A, routes under /v1/settings) -------
// Every shape below is an assumption read from the spec's route table; see the 0038 report.

/**
 * What we ran for one model (from `evals/summary.json`). `checks_passed` and `checks_total` are
 * summed over all runs (3 runs of 33 checks: total 99), as in `evals/MODELS.md`.
 */
export interface ModelEvaluation {
  runs: number;
  fully_green_runs: number;
  checks_passed: number;
  checks_total: number;
  mean_seconds: number;
  /** A date, "2026-12-02" (a full timestamp is read the same way). */
  last_run: string;
}

export type PresetId = "anthropic" | "openai" | "zai" | "self-hosted" | "custom";

/** One provider example. `evaluation` is for `suggested_model`, null when we have not evaluated it. */
export interface ModelPreset {
  id: PresetId | string;
  /** Display name ("OpenAI"); the UI falls back to a name of its own per id. */
  name?: string;
  provider: string;
  /** The fixed address, or null when the admin enters it (or for Anthropic, which has none to show). */
  base_url: string | null;
  /** True when the admin may enter the address (self-hosted, custom); read from the id when absent. */
  base_url_editable?: boolean;
  suggested_model: string;
  notes?: string | null;
  /** The preset the server recommends (the product default, ADR 0009). */
  default: boolean;
  evaluation: ModelEvaluation | null;
}

/** The tenant's saved choice. The key is never part of it. */
export interface ModelSettings {
  preset: PresetId | string;
  base_url: string | null;
  model: string;
  covered_by_agreement: boolean;
  updated_at: string;
  updated_by: string;
}

/** GET /v1/settings/models (admin). `settings` is null while the tenant uses the server default. */
export interface ModelSettingsView {
  settings: ModelSettings | null;
  key_set: boolean;
  regulated: boolean;
  source: "tenant" | "server_default";
  presets: ModelPreset[];
}

/** PUT /v1/settings/models. An omitted `api_key` keeps the saved one. */
export interface ModelSettingsInput {
  preset: string;
  base_url?: string;
  model: string;
  covered_by_agreement?: boolean;
  api_key?: string;
}

/** POST /v1/settings/models/test: the same fields, minus the agreement; stores nothing. */
export interface ModelTestInput {
  preset: string;
  base_url?: string;
  model: string;
  api_key?: string;
}

export type ModelTestError = "unauthorized" | "not_found" | "rate_limited" | "unreachable" | "bad_response";

export interface ModelTestResult {
  ok: boolean;
  latency_ms: number;
  model_reported: string | null;
  structured_output: boolean;
  error_kind?: ModelTestError | null;
}

/** GET /v1/models/current (any member): the model that will answer the caller. */
export interface CurrentModel {
  provider: string;
  model: string;
  evaluation: ModelEvaluation | null;
}


// --- The upload vault (spec 0052; crates/api/src/files.rs) -------------------------------------

/** What reading a file's text came to. */
export type Extraction =
  | { state: "pending" }
  | { state: "done"; chars: number; parts: number }
  | { state: "none"; why: string }
  | { state: "failed"; why: string };

/** `personal`, `company`, `team:<id>`, `interview:<id>` or `thread:<id>`. */
export type PlacementKind = "personal" | "team" | "company" | "interview" | "thread";

/**
 * One file as the list and the item page show it. Every row of `GET /v1/files` also carries the document fields (spec
 * 0211: `kind`, `version`, `editable`, `origin`), as the item does.
 */
export interface VaultItem extends DocFields {
  id: string;
  name: string;
  mime: string;
  size: number;
  uploader: string;
  uploader_name: string | null;
  /** The caller added it. */
  mine: boolean;
  placement: string;
  placement_kind: PlacementKind;
  /** Sensitivity labels: only people cleared for all of them see the file. */
  labels: string[];
  extraction: Extraction;
  uploaded_at: string;
  /** Why a search listed this file (spec 0195): its name, or a passage of its text. Absent without a search, and from a server that does not search contents yet. */
  match?: FileMatch | null;
}

/** What a search found in a file: `in` says where; `snippet` is a short passage around the words. */
export interface FileMatch {
  in: "name" | "content";
  snippet: string;
}

/** `GET /v1/files`. */
export interface VaultPage {
  items: VaultItem[];
  next_cursor: string | null;
  /** How many files match the filters, before paging (spec 0183). */
  total: number;
}

/** `POST /v1/files`: the item, and whether the same bytes were already in that place. */
export interface Uploaded extends VaultItem {
  duplicate: boolean;
}

/** A file inside another payload (a turn, an interview, a conflict). */
export interface FileChip {
  id: string;
  name: string;
  mime: string;
  size: number;
  extraction: Extraction;
}

/** The files a target shows: the ones the reader may see, and how many more they may not. */
export interface Attachments {
  items: FileChip[];
  hidden: number;
}

export interface FilePerception {
  id: string;
  author: string | null;
  author_name: string | null;
  mine: boolean;
  text: string;
  at: string;
}

export interface FileKnowledge {
  id: string;
  statement: string;
  kind: string;
  probability: number;
}

export interface FileAttachedTo {
  kind: "thread" | "interview" | "conflict";
  id: string;
  label: string | null;
}

/** What kind of written document a Vault item is (spec 0205). `null` on an upload. */
export type DocKind = "markdown" | "table" | "chart";

/** The document fields of `GET /v1/files/{id}`, `/text` and of a save (spec 0205). `origin` is shown only to a reader who can read that thread. */
export interface DocFields {
  kind?: DocKind | null;
  version?: number;
  editable?: boolean;
  origin?: { thread: string; message: string } | null;
}

/** `GET /v1/files/{id}`. */
export interface FileDetail extends VaultItem, DocFields {
  visibility: { kind: PlacementKind; summary: string };
  perceptions: FilePerception[];
  attached_to: FileAttachedTo[];
  knowledge: FileKnowledge[];
  can_share: boolean;
  can_relabel: boolean;
  can_erase: boolean;
}

/** `GET /v1/files/{id}/text`: `text` is null when the file has none (see `extraction`). */
export interface FileText extends DocFields {
  id: string;
  extraction: Extraction;
  text: string | null;
}

/** `POST /v1/files/documents` (201) and `PUT /v1/files/{id}/text`, `POST .../restore` (200): the item with its document fields. */
export interface DocItem extends VaultItem, DocFields {
  work?: unknown;
}

/** One row of `GET /v1/files/{id}/versions`, newest first. `author` is null for a person who was erased. */
export interface VersionRow {
  n: number;
  author: string | null;
  author_name: string | null;
  at: string;
  note: string | null;
  size: number;
  current: boolean;
}

/** `GET /v1/files/{id}/versions/{n}`: a row with the version's exact text. */
export interface VersionText extends VersionRow {
  text: string;
}

/** `DELETE /v1/files/{id}`. */
export interface FileErased {
  id: string;
  erased: boolean;
  sources_erased: number;
  retracted_claims: string[];
  purge?: Purge | null;
  purge_days?: number;
}

// ---------------------------------------------------------------------------------------
// Customisation as data (spec 0098) and dev access (specs 0097, 0100)

export type CustomKind = "settings" | "keys" | "theme" | "layout";

/** Where a merged part came from, highest first (`order` in `/v1/custom/effective`). */
export type CustomSource = "org_mandatory" | "personal" | "team" | "org" | "default";

/** `personal`, `org` or `team:<team id>`. */
export type CustomScope = string;

/** One row of `GET /v1/custom/items` (no content). */
export interface CustomItemRow {
  id: string;
  kind: CustomKind;
  name: string;
  scope: CustomScope;
  /** A person id, or null once the author was erased. */
  author: string | null;
  version: number;
  content_sha256: string;
  mandatory: boolean;
  updated_at: string;
  /** Team copies only. */
  shared_from?: { item: string; version: number };
  /** Team items only: whether the caller turned it on. */
  enabled?: boolean;
}

/** `GET /v1/custom/items/{id}`. */
export interface CustomItem extends CustomItemRow {
  content: Record<string, unknown>;
}

export interface CustomFrom {
  source: CustomSource;
  item?: string;
  name?: string;
  scope?: string;
  version?: number;
}

export interface SettingsDoc {
  theme_mode?: "system" | "light" | "dark";
  density?: "compact" | "comfortable";
  text_size?: "small" | "medium" | "large";
  ui_scale_percent?: number;
  sidebar_collapsed?: boolean;
  reduce_motion?: boolean;
  send_on_enter?: boolean;
  start_screen?: string;
}

/** Command id to chord, or null for "unbound". */
export type KeysDoc = Record<string, string | null>;

export interface ThemeDoc {
  theme?: Record<string, string>;
  light?: Record<string, string>;
  dark?: Record<string, string>;
}

export interface LayoutNode {
  id: string;
  size?: number;
  grow?: number;
  direction?: "row" | "column";
  children?: LayoutNode[];
}
export interface LayoutDoc {
  root: LayoutNode;
}

/** An item the server left out of `effective` because it no longer validates. */
export interface SkippedItem {
  id: string;
  kind: CustomKind;
  name: string;
  scope: CustomScope;
  version: number;
  reason: string;
  /** JSON pointer, `/content/...`. */
  path: string;
}

export interface EffectivePart<V, F> {
  rule: string;
  value: V;
  from: F;
}

/** `GET /v1/custom/effective`. */
export interface Effective {
  settings: EffectivePart<SettingsDoc, Record<string, CustomFrom>>;
  keys: EffectivePart<KeysDoc, Record<string, CustomFrom>>;
  theme: EffectivePart<ThemeDoc, Record<string, CustomFrom>>;
  layout: EffectivePart<LayoutDoc | null, CustomFrom>;
  order: string[];
  skipped: SkippedItem[];
}

// The dev panel's shared contract: docs/specs/0220-dev-requests-end-to-end.md, sections C2 to C9.

/** Status of a change request (C2): 0097 and 0100, then 0221 and 0222. */
export type DevStatus =
  | "queued" | "dispatched" | "failed" | "cancelled" | "opened" | "check_failed" | "refused"
  | "shaping" | "planned"
  | "in_review" | "merged" | "closed";

export type DevLane = "ui" | "wide";
export type DevKind = "words" | "looks" | "broken" | "idea";
export type DevRole = "shaper" | "engineer";

/** The part of the app the person pointed at (C7). A field the app cannot tell is null. */
export interface DevPointed {
  route: string;
  label: string | null;
  role: string | null;
  component: string | null;
  text: string | null;
  viewport: { width: number; height: number };
  theme: "light" | "dark";
}
export type DevConfidence = "high" | "medium" | "low" | "not_checked";
export interface DevPlan {
  summary: string;
  will_change: string[];
  will_not_change: string[];
  screens: string[];
  outside_ui: boolean;
  confidence: DevConfidence;
  confidence_why: string;
  edited: boolean;
}
export type DevPlanInput = Pick<DevPlan, "summary" | "will_change" | "will_not_change" | "screens">;
export interface DevQuestion {
  id: "q1" | "q2" | "q3";
  text: string;
  answer: string | null;
}
export interface DevShape {
  state: "thinking" | "questions" | "plan" | "failed";
  questions: DevQuestion[];
  plan: DevPlan | null;
  rounds: number;
  error: string | null;
}

export type DevEventKind =
  | "filed" | "questions_asked" | "answered" | "plan_ready" | "plan_edited" | "approved"
  | "lane_widened" | "lane_narrowed" | "build_started" | "built" | "built_with_problems"
  | "not_built" | "failed" | "preview_ready" | "change_asked" | "looks_good"
  | "ready_for_review" | "shipped" | "not_shipped" | "cancelled";
export interface DevEvent {
  at: string;
  kind: DevEventKind;
  iteration: number;
  /** Only for "change_asked": the person's own message. */
  text: string | null;
}
export type DevNotificationKind = "ready_to_try" | "needs_you" | "shipped" | "not_shipped" | "ready_for_review";
export interface DevNotification {
  id: string;
  kind: DevNotificationKind;
  request_id: string;
  title: string;
  at: string;
  read: boolean;
}

/** One request (C4): a row of `GET /v1/dev/requests`, or `GET /v1/dev/requests/{id}` with `events`. */
export interface DevRequest {
  id: string;
  status: DevStatus;
  title: string;
  description: string;
  route: string | null;
  has_screenshot: boolean;
  reason: string | null;
  branch: string | null;
  pull_request_url: string | null;
  canary_id: string | null;
  created_at: string;
  updated_at: string;
  // 0220 (the panel reads every one of these as possibly absent: an older server leaves them out)
  lane?: DevLane;
  iteration?: number;
  waiting?: "slot" | "not_configured" | null;
  run_url?: string | null;
  ci?: "will_run" | "needs_a_push" | null;
  mine?: boolean;
  requested_by?: { tenant_slug: string; name: string };
  // 0221
  kind?: DevKind | null;
  pointed?: DevPointed | null;
  shape?: DevShape | null;
  // 0222
  handoff?: "asked" | null;
  screenshots?: { iteration: number; before: boolean; after: boolean } | null;
  events?: DevEvent[];
}

/** Builds this month and how many are allowed (C5). */
export interface DevBudget {
  runs_used: number;
  runs_limit: number;
  everyone_used: number;
  everyone_limit: number;
  running: number;
  max_running: number;
  resets_at: string;
  shapes_today: number;
  shapes_limit: number;
}

/** `GET /v1/dev/requests` (R2). */
export interface DevRequestList {
  requests: DevRequest[];
  /** Absent on an older server. */
  budget?: DevBudget;
}

/** What filing, approving or asking for a change answers (R1, R7, R10). */
export interface DevFiled {
  id: string;
  status: DevStatus;
  dispatch: "dispatched" | "failed" | "not_configured" | "waiting" | "not_yet";
  reason?: string;
  message?: string;
  request?: DevRequest;
}

/** The fields a change request carries (and no others). */
export interface DevRequestInput {
  title: string;
  description: string;
  route?: string;
  screenshot_png_base64?: string;
  kind?: DevKind;
  pointed?: DevPointed;
}

/** One person who may use the dev panel (C9). */
export interface DevAccessEntry {
  id: string;
  tenant_slug: string;
  email: string;
  role: DevRole;
  monthly_runs: number | null;
  runs_this_month: number;
  source: "app" | "server_settings";
  added_at: string | null;
  updated_at: string | null;
}
export interface DevAccessInput {
  tenant_slug: string;
  email: string;
  role: DevRole;
  monthly_runs?: number | null;
}
export interface DevAccessList {
  people: DevAccessEntry[];
  default_monthly_runs: number;
  everyone_monthly_runs: number;
  everyone_used: number;
}
export interface DevAccessChange {
  id: string;
  at: string;
  by: string;
  action: "added" | "changed" | "removed";
  tenant_slug: string;
  email: string;
  role_before: DevRole | null;
  role: DevRole | null;
  monthly_runs_before: number | null;
  monthly_runs: number | null;
}

// --- Local mods (specs 0119 and 0120) ---------------------------------------------------------

/** `GET /v1/admin/local-mods`: the organisation's switch. A policy the client obeys, not a guarantee. */
export interface LocalModsSetting {
  local_mods: "allowed" | "off";
}

/** A node as `GET /v1/search` and `GET /v1/nodes/{id}` return it. */
export interface NodeJson {
  id: string;
  type: string;
  props: Record<string, unknown>;
  labels: string[];
}
export interface SearchNode extends NodeJson {
  score: number;
}
export interface NodeEdge {
  id: string;
  type: string;
  from: string;
  to: string;
  other: { id: string; type: string };
}
export interface NodeView {
  node: NodeJson;
  edges: { out: NodeEdge[]; in: NodeEdge[] };
}
