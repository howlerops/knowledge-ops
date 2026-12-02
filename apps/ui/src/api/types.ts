// Hand-written types for the HTTP API (crates/api/src/routes.rs, views.rs).
// When the API changes, this file and client.ts are the only places to update.

export interface Me {
  person: string;
  display_name: string | null;
  roles: string[];
  tenant: { slug: string; name: string };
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
}

/** A previous turn of the thread, sent with each question (the server ignores it for now). */
export interface HistoryTurn {
  question: string;
  answer: string;
}

/** One server-sent event of POST /v1/ask. `data:` is the step's inner payload. */
export type AskEvent =
  | { event: "ack"; data: { text: string } }
  | { event: "tool"; data: { tool: string; detail: string } }
  | { event: "clarify"; data: { question: string } }
  | { event: "answer"; data: Answered }
  /** `question` is the queued question's id, or null when the server did not queue it. */
  | { event: "unanswered"; data: { text: string; question: string | null } }
  | { event: "error"; data: ErrorBody };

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
