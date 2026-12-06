// The capability list and the host functions of a local mod (spec 0120): ONE source of truth.
//
// `mod.json` names capabilities from the closed list below. Each capability grants exactly the host
// functions that list under it. `kops.d.ts` (the types a mod author codes against) is generated from
// this file by `generateDts()`, and a test fails when the checked-in file is not current. The gate
// (`gate.ts`) builds its host object from `HOST_FUNCTIONS`, so a function cannot exist without a
// capability and a capability cannot exist without a declaration here.
//
// Pure TypeScript with no `nsh` import, so Node can run its tests.

export const CAPABILITY_IDS = ["search", "read_record", "read_files", "ask", "save_note", "network"] as const;
export type CapabilityId = (typeof CAPABILITY_IDS)[number];

export interface CapabilityInfo {
  id: CapabilityId;
  /** How `mod.json` spells it. `network` takes a host: `network:example.com`. */
  spelling: string;
  /** One sentence for the approval card: what the capability lets the mod do, as the limit. */
  grants: string;
}

export const CAPABILITIES: Record<CapabilityId, CapabilityInfo> = {
  search: { id: "search", spelling: "search", grants: "Search the company knowledge you can read." },
  read_record: { id: "read_record", spelling: "read_record", grants: "Open one record, with its links, that you can read." },
  read_files: { id: "read_files", spelling: "read_files", grants: "List and read the Vault files you can read." },
  ask: { id: "ask", spelling: "ask", grants: "Ask the assistant a question as you (it counts as your question)." },
  save_note: { id: "save_note", spelling: "save_note", grants: "Save a note in your personal memory." },
  network: { id: "network", spelling: "network:<host>", grants: "Send requests to the named host only, one entry per host." },
};

/** A parsed entry of `capabilities`: `network:example.com` is `{ id: "network", host: "example.com" }`. */
export interface Capability {
  id: CapabilityId;
  host?: string;
}

/** The canonical string of a capability, as written in `mod.json` and stored in approvals. */
export function capKey(c: Capability): string {
  return c.id === "network" ? `network:${c.host ?? ""}` : c.id;
}

/** Human words for the approval card: "Search the company knowledge you can read." with the host named. */
export function describeCapability(c: Capability): string {
  return c.id === "network" ? `Send requests to ${c.host} and nowhere else.` : CAPABILITIES[c.id].grants;
}

/** A host name a mod may name: lower-case DNS labels, at least one dot, no wildcard, no port, no IP address. */
export function validHost(host: string): boolean {
  if (host.length > 253 || !/^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$/.test(host)) return false;
  // An address is not a name: `127.0.0.1` would reach the person's own machine and network.
  if (/^[0-9.]+$/.test(host)) return false;
  return host !== "localhost" && !host.endsWith(".localhost") && !host.endsWith(".local") && !host.endsWith(".internal");
}

/** Parses one `capabilities` entry. Returns the capability or the reason it is refused. */
export function parseCapability(s: string): { ok: true; cap: Capability } | { ok: false; reason: string } {
  if ((CAPABILITY_IDS as readonly string[]).includes(s) && s !== "network") return { ok: true, cap: { id: s as CapabilityId } };
  if (s === "network") return { ok: false, reason: 'network needs a host: write "network:example.com"' };
  if (s.startsWith("network:")) {
    const host = s.slice("network:".length);
    if (!validHost(host)) return { ok: false, reason: `"${host}" is not a host name (use a lower-case name such as example.com: no scheme, port, path, wildcard or IP address)` };
    return { ok: true, cap: { id: "network", host } };
  }
  return { ok: false, reason: `unknown capability "${s}" (known: ${CAPABILITY_IDS.map((c) => CAPABILITIES[c].spelling).join(", ")})` };
}

// ---------------------------------------------------------------------------------------------
// Host functions

export const MAX_QUERY = 500;
export const MAX_NOTE = 4000;
export const MAX_QUESTION = 2000;
export const MAX_URL = 2000;
export const MAX_ID = 200;
export const MAX_LIMIT = 50;
/** The most a host call may hand back to the mod, as JSON text. */
export const MAX_RESULT_BYTES = 256 * 1024;

export type ArgCheck = (args: readonly unknown[]) => string | null;

const isStr = (v: unknown, max: number): v is string => typeof v === "string" && v.length > 0 && v.length <= max;
const isPlain = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** One function a mod can call, and the capability it needs. */
export interface HostFunction {
  name: string;
  capability: CapabilityId;
  /** Doc comment in `kops.d.ts`. */
  doc: string;
  /** TypeScript parameter list and return type, as written in `kops.d.ts`. */
  signature: string;
  /** Returns the reason the arguments are refused, or null. Runs before anything reaches the app's API client. */
  check: ArgCheck;
}

export const HOST_FUNCTIONS: readonly HostFunction[] = [
  {
    name: "search",
    capability: "search",
    doc: "Searches the knowledge the signed-in person can read. At most 50 hits.",
    signature: "(query: string, options?: { limit?: number }): Promise<SearchHit[]>",
    check: (a) => {
      if (!isStr(a[0], MAX_QUERY)) return `query must be a non-empty string of at most ${MAX_QUERY} characters`;
      if (a.length > 2) return "search takes a query and an optional options object";
      if (a[1] !== undefined) {
        if (!isPlain(a[1]) || Object.keys(a[1]).some((k) => k !== "limit")) return "options may only hold limit";
        const l = a[1].limit;
        if (l !== undefined && (typeof l !== "number" || !Number.isInteger(l) || l < 1 || l > MAX_LIMIT)) return `limit must be a whole number from 1 to ${MAX_LIMIT}`;
      }
      return null;
    },
  },
  {
    name: "readRecord",
    capability: "read_record",
    doc: "Reads one record and its links, or null when it does not exist or cannot be read.",
    signature: "(id: string): Promise<RecordView | null>",
    check: (a) => (a.length === 1 && isStr(a[0], MAX_ID) ? null : `id must be a non-empty string of at most ${MAX_ID} characters`),
  },
  {
    name: "listFiles",
    capability: "read_files",
    doc: "Lists Vault files the person can read, newest first, optionally filtered by a text. At most 50.",
    signature: "(query?: string): Promise<FileInfo[]>",
    check: (a) => {
      if (a.length > 1) return "listFiles takes an optional query";
      return a[0] === undefined || (typeof a[0] === "string" && a[0].length <= MAX_QUERY) ? null : `query must be a string of at most ${MAX_QUERY} characters`;
    },
  },
  {
    name: "readFile",
    capability: "read_files",
    doc: "Reads the extracted text of one Vault file the person can read.",
    signature: "(id: string): Promise<FileText>",
    check: (a) => (a.length === 1 && isStr(a[0], MAX_ID) ? null : `id must be a non-empty string of at most ${MAX_ID} characters`),
  },
  {
    name: "ask",
    capability: "ask",
    doc: "Asks the assistant a question as the person and returns the answer text.",
    signature: "(question: string): Promise<Answer>",
    check: (a) => (a.length === 1 && isStr(a[0], MAX_QUESTION) ? null : `question must be a non-empty string of at most ${MAX_QUESTION} characters`),
  },
  {
    name: "saveNote",
    capability: "save_note",
    doc: "Saves a note in the person's own memory (a working-context note).",
    signature: "(text: string): Promise<{ id: string }>",
    check: (a) => (a.length === 1 && isStr(a[0], MAX_NOTE) ? null : `text must be a non-empty string of at most ${MAX_NOTE} characters`),
  },
  {
    name: "fetch",
    capability: "network",
    doc: "GET of an https address whose host is declared as network:<host>. The app sends it; the mod sees only the status and the text.",
    signature: "(url: string): Promise<{ status: number; text: string }>",
    check: (a) => (a.length === 1 && isStr(a[0], MAX_URL) ? null : `url must be a non-empty string of at most ${MAX_URL} characters`),
  },
];

/** The host functions a capability grants. */
export function functionsOf(id: CapabilityId): string[] {
  return HOST_FUNCTIONS.filter((f) => f.capability === id).map((f) => f.name);
}

// ---------------------------------------------------------------------------------------------
// What the app's API client does for a call (the relay's port). The gate calls it only after every check.

export interface SearchHit {
  id: string;
  type: string;
  title: string;
  score: number;
}
export interface RecordView {
  id: string;
  type: string;
  props: Record<string, unknown>;
  links: { type: string; direction: "out" | "in"; id: string; other_type: string }[];
}
export interface FileInfo {
  id: string;
  name: string;
  mime: string;
  size: number;
}
export interface FileText {
  id: string;
  name: string;
  text: string;
}
export interface Answer {
  text: string;
  citations: number;
}

/** What the app relays for a mod. It holds the session; the gate and the mod never see it. */
export interface ModApiPort {
  search(query: string, limit: number): Promise<SearchHit[]>;
  readRecord(id: string): Promise<RecordView | null>;
  listFiles(query: string): Promise<FileInfo[]>;
  readFile(id: string): Promise<FileText>;
  ask(question: string): Promise<Answer>;
  saveNote(text: string): Promise<{ id: string }>;
  /** `host` has already been checked against the declared list; `url` is an https address on it. */
  fetch(url: string, host: string): Promise<{ status: number; text: string }>;
}

// ---------------------------------------------------------------------------------------------
// The tree a mod returns, as types for `kops.d.ts` (the runtime checks are in `tree.ts`)

export const DTS_TYPES = `
export interface SearchHit { id: string; type: string; title: string; score: number }
export interface RecordView {
  id: string;
  type: string;
  props: Record<string, unknown>;
  links: { type: string; direction: "out" | "in"; id: string; other_type: string }[];
}
export interface FileInfo { id: string; name: string; mime: string; size: number }
export interface FileText { id: string; name: string; text: string }
export interface Answer { text: string; citations: number }

/** A handler id: lower-case letters, digits, "-" and "_", starting with a letter, at most 48 characters. Never code. */
export type HandlerId = string;

export type ElementType = "column" | "row" | "text" | "heading" | "button" | "input" | "list" | "divider" | "badge" | "callout";

/** One element of the tree the host draws. Anything not listed here is dropped and reported to the person. */
export interface TreeNode {
  type: ElementType;
  /** Space-separated theme token classes only (for example "bg-surface text-text-2 rounded-card"). Others are dropped. */
  class?: string;
  /** The words of text, heading, button, badge and callout. */
  text?: string;
  /** The accessible name of an input (required) or a button. */
  label?: string;
  /** The current value of an input: the mod keeps its own state and returns it here. */
  value?: string;
  /** Handler ids by event: button "press"; input "change" and "submit". */
  on?: { press?: HandlerId; change?: HandlerId; submit?: HandlerId };
  /** column, row, list and callout only. */
  children?: TreeNode[];
}

export interface ModEvent {
  /** The text of an input after a change or submit. */
  value?: string;
}

export interface ModInstance {
  /** A panel returns its tree here; the host calls it again after every handler. */
  view?(): TreeNode;
  /** Handlers by id: the ids the tree names in "on". */
  handlers?: Record<HandlerId, (event: ModEvent) => void | Promise<void>>;
  /** A command runs here when the person picks it. */
  run?(): void | Promise<void>;
}

/** What a mod's entry exports: a function from the host functions to an instance. */
export type ModFactory = (kops: Kops) => ModInstance;
`;

/** The `kops.d.ts` text, generated from the definitions above. */
export function generateDts(): string {
  const fns = HOST_FUNCTIONS.map((f) => `  /** ${f.doc} Needs the "${f.capability === "network" ? "network:<host>" : f.capability}" capability. */\n  ${f.name}${f.signature};`).join("\n");
  const caps = CAPABILITY_IDS.map((c) => `"${CAPABILITIES[c].spelling}"`).join(" | ");
  return `// GENERATED by tests/mods/gen-dts.mjs from src/mods/capabilities.ts. Do not edit; a test fails when this file is stale.
//
// The contract of a local mod (spec 0120). A mod is a function from \`kops\` to an instance. It returns a
// declarative tree that the app draws; it reaches the product only through the functions below, each
// of which needs a capability that mod.json declared and the person approved. A call outside that list
// is refused with a KopsError and never reaches the app's API. The mod never sees a session token.

/** A capability as written in mod.json: ${caps}. */
export type CapabilityName = ${caps};

export type KopsErrorCode = "undeclared" | "unapproved" | "host_not_declared" | "bad_arguments" | "too_large" | "relay_failed" | "unloaded";

/** What a refused or failed host call rejects with. */
export interface KopsError extends Error {
  code: KopsErrorCode;
  /** The host function that was called. */
  fn: string;
}
${DTS_TYPES}
/** The host functions. Every call is checked against the declared and approved capabilities. */
export interface Kops {
${fns}
}
`;
}
