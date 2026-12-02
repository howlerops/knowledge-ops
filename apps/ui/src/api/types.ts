// Hand-written types for the HTTP API (crates/api/src/routes.rs, views.rs).
// When the API changes, this file and client.ts are the only places to update.

export interface Me {
  person: string;
  display_name: string | null;
  roles: string[];
  tenant: { slug: string; name: string };
  /** Actions the person holds: "merge", "resolve_conflict", "manage_skill", "admin" (spec 0033). */
  can: string[];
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
  | { event: "capture"; data: CaptureProposal };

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
}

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

export interface InterviewTurn {
  interviewer: string;
  done: boolean;
}

export interface InterviewDone {
  id: string;
  status: string;
  replies: number;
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
  summary: string;
  owner: unknown;
  opened_at: string;
  claims: ConflictClaim[];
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
