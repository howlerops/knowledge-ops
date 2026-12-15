// A mock of the knowledge-ops HTTP API plus a static file server, on 127.0.0.1, using only
// Node's standard library. It implements the routes the screens use, with the JSON shapes
// of crates/api (routes.rs, views.rs) and the SSE format of POST /v1/ask.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { customState, devState, handleCustom, seedItem } from "./mock-custom.mjs";
import { handleMagic, handleMembers, memberState } from "./mock-members.mjs";
import { devMe } from "./mock-dev.mjs";

const TOKENS = {
  "ann-token": { person: "person-ann", display_name: "Ann", roles: ["member"], can: [], teams: [{ id: "team-sales", name: "Sales" }] },
  "lea-token": { person: "person-lea", display_name: "Lea", roles: ["admin"], can: ["merge", "resolve_conflict", "manage_skill", "admin"], teams: [] },
  // Dev access (spec 0097): an operator-listed person. `dev` is the mock's own flag, never sent.
  "dan-token": { person: "person-dan", display_name: "Dan", roles: ["member"], can: [], teams: [{ id: "team-sales", name: "Sales" }], dev: true },
  // Specs 0220 to 0223: a shaper and an operator without a role (their roles are in mock-dev.mjs's state).
  "sam-token": { person: "person-sam", display_name: "Sam", roles: ["member"], can: [], teams: [] },
  "otto-token": { person: "person-otto", display_name: "Otto", roles: ["member"], can: [], teams: [] },
  // Signed in by an emailed link with no name given: the name is the start of the address (spec 0208).
  "jo-token": { person: "person-jo", display_name: "jo.park", name_from_email: true, roles: ["member"], can: [], teams: [] },
};
// Sensitivity labels each person is cleared for (the server decides this from roles).
const CLEARED = { "person-ann": [], "person-lea": ["confidential"] };

// People a thread can be shared with (GET /v1/people?q=).
const PEOPLE = [
  { id: "person-ann", display_name: "Ann" },
  { id: "person-lea", display_name: "Lea" },
  { id: "person-ben", display_name: "Ben Okafor" },
  { id: "person-mara", display_name: "Mara Lindqvist" },
  { id: "person-sam", display_name: "Sam Ortega" },
  { id: "person-priya", display_name: "Priya Nair" },
  { id: "person-tomas", display_name: "Tomas Reyes" },
];
const nameOf = (id) => PEOPLE.find((p) => p.id === id)?.display_name ?? id;

const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript",
  ".json": "application/json", ".wasm": "application/wasm", ".css": "text/css", ".bin": "application/octet-stream",
  ".png": "image/png", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".ttf": "font/ttf" };

const CONFLICT_ID = "conflict-1";
const CLAIM_A = "claim-a";
const CLAIM_B = "claim-b";

// Questions the mock treats specially (the app sends them verbatim).
export const Q = {
  default: "What do we know about our Customers?",
  payment: "What are Contoso's payment terms?",
  overflow: "Summarise everything about Contoso.",
  unanswered: "What is our policy on moon bases?",
  clarify: "Tell me about the contract.",
  // Only an impression is recorded: answered, with the views_only basis (spec 0037).
  views: "How reliable are Contoso's deliveries?",
  // Something is recorded about the subject but it does not answer this.
  notAnswering: "Who founded Contoso?",
  error: "break",
  contoso: "What do we know about Contoso?",
  followUp: "What about their rebate?",
  // States a preference and asks nothing: noted, and a memory is made.
  preference: "I run renewals, so keep answers short.",
  // States a company fact and asks nothing: noted, and a capture offer follows.
  // An answer written in Markdown, with citations inside it (spec 0198).
  markdown: "Show me the rebate rules as a list.",
  // Answers with blocks (spec 0206/0207), in the server's wire format.
  table: "Compare Northbeam, Quillstone and Ledgerly on close module price, implementation time and user limit.",
  chart: "Rank our 2025 revenue by region.",
  line: "Show our monthly orders over the year.",
  pie: "How is revenue split by segment?",
  figures: "Give me our headline numbers: payment term, uptime commitment and support first response time.",
  steps: "How do we onboard a new vendor?",
  // An answer whose last block never closes, and one with a fence the server would have removed.
  partial: "Show me the unfinished comparison.",
  badFence: "Show me the invalid block.",
  statement: "Contoso's rebate threshold is now 50,000 dollars, up from 30,000.",
};

const ONTOLOGY = {
  types: [
    { name: "Customer", description: "A company that buys from Northwind.", props: [
      { name: "name", kind: "text", required: true, description: "Legal name" },
      { name: "segment", kind: "text", required: false, description: "Wholesale grocer, restaurant, ..." },
      { name: "payment_terms", kind: "text", required: false, description: "Net days, as agreed" },
    ] },
    { name: "Contract", description: "A signed supply agreement with a customer.", props: [
      { name: "signed_on", kind: "date", required: true, description: "" },
      { name: "value", kind: "number", required: false, description: "Annual value in USD" },
    ] },
    { name: "Product", description: "Something Northwind sells or buys in.", props: [
      { name: "sku", kind: "text", required: true, description: "" },
      { name: "name", kind: "text", required: true, description: "" },
    ] },
    { name: "Person", description: "An employee or a contact at a customer or supplier.", props: [
      { name: "name", kind: "text", required: true, description: "" },
      { name: "role", kind: "text", required: false, description: "" },
    ] },
    { name: "Supplier", description: "A company Northwind buys products from.", props: [
      { name: "name", kind: "text", required: true, description: "" },
      { name: "lead_time_days", kind: "number", required: false, description: "Typical delivery lead time" },
    ] },
  ],
  relations: [
    { name: "signed_with", from: "Contract", to: "Customer", description: "The customer a contract was signed with." },
    { name: "buys", from: "Customer", to: "Product", description: "Products a customer orders." },
    { name: "supplies", from: "Supplier", to: "Product", description: "Products a supplier delivers to Northwind." },
    { name: "manages", from: "Person", to: "Customer", description: "The account manager of a customer." },
  ],
};

const ACTORS = [{ person: "person-ann" }, { agent: "ontologist" }, { connector: "salesforce" }, { skill: "summarise" }, "system"];
const CAUSES = [{ interview: "iv-1" }, "human", { connector: "salesforce" }, "human", { interview: "iv-2" }];
const MESSAGES = [
  "Recorded 3 statements from the onboarding interview",
  "Opened conflict: Contoso payment terms disagree",
  "Synced 14 accounts from Salesforce",
  "Regenerated the summary for Customer: Contoso",
  "Proposed ontology change: add Renewal",
  "Marked a statement about delivery lead time as outdated",
  "Recorded 2 statements from a reply to an open question",
  "Rebuilt the connections between Contract and Customer",
];

/** A 0.1 s silent mono WAV, as base64: a short clip the browser can decode. */
export function tinyWavBase64() {
  const rate = 8000, n = 800, data = Buffer.alloc(n * 2), h = Buffer.alloc(44);
  h.write("RIFF", 0); h.writeUInt32LE(36 + data.length, 4); h.write("WAVEfmt ", 8); h.writeUInt32LE(16, 16);
  h.writeUInt16LE(1, 20); h.writeUInt16LE(1, 22); h.writeUInt32LE(rate, 24); h.writeUInt32LE(rate * 2, 28);
  h.writeUInt16LE(2, 32); h.writeUInt16LE(16, 34); h.write("data", 36); h.writeUInt32LE(data.length, 40);
  return Buffer.concat([h, data]).toString("base64");
}

function hex(i) {
  let h = (i * 2654435761) >>> 0;
  return h.toString(16).padStart(8, "0") + ((h ^ 0x9e3779b9) >>> 0).toString(16).padStart(8, "0");
}

function conflictOne() {
  return {
    id: CONFLICT_ID, status: "open", summary: "Contoso payment terms disagree", owner: null,
    opened_at: "2026-12-01T10:00:00Z",
    claims: [
      { id: CLAIM_A, statement: "Contoso pays net 30.", kind: "fact", probability: 0.9 },
      { id: CLAIM_B, statement: "Contoso pays net 60.", kind: "fact", probability: 0.4 },
    ],
  };
}

function conflictTwo() {
  return {
    id: "conflict-2", status: "open", summary: "Fabrikam delivery lead time disagrees", owner: null,
    opened_at: "2026-12-01T14:30:00Z",
    claims: [
      { id: "claim-c", statement: "Fabrikam delivers within five working days.", kind: "fact", probability: 0.71 },
      { id: "claim-d", statement: "Fabrikam usually needs two weeks, especially before holidays.", kind: "perception", probability: 0.52 },
    ],
  };
}

const IV1_LINES = ["That is useful. When a payment is late, what happens next on your side?", "Thank you. Is there anything about their terms that people often get wrong?"];

function seedInterviews() {
  const you = (text) => ({ speaker: "interviewee", text });
  const bot = (text) => ({ speaker: "interviewer", text });
  const fresh = (id, topic, status, transcript) => ({ id, topic, status, language: "en", transcript, finishRequested: false, work: { state: "done", pending: 0, error: null }, lines: null });
  return {
    "iv-act": fresh("iv-act", "Supplier onboarding", "active", [
      bot("Tell me how a new supplier gets onboarded."), you("We collect a form and check references."),
      bot("What do you check in the references?"), you("Credit and delivery history."),
      bot("Who signs off a supplier before the first order?"),
    ]),
    "iv-sched": fresh("iv-sched", "Returns policy", "scheduled", []),
  };
}

function initialState() {
  return {
    log: [], // every API request: { method, path, body, auth }
    // Spec 0119: the organisation's switch for local code mods (`allowed` or `off`); `localModsFail` makes the route answer 500.
    localMods: "allowed",
    localModsFail: false,
    aborted: 0,
    // Spec 0229/0230: the answers being written, one run per ask in a thread (see `runAsk`). `maxRuns` is the server's cap
    // of working runs per person; `runsSurviveClose` keeps a run going when every stream following it closes (as the
    // real server does; off by default so a closed stream still drops its answer, as the 0219 tests expect);
    // `runHold` holds new runs before their answer (`{ finishing: true }`: after it began to be saved, so a stop is a
    // 409) until `releaseRun`; `answerDelayMs` waits that long before each answer.
    runs: [],
    maxRuns: 3,
    runsSurviveClose: false,
    runHold: null,
    answerDelayMs: 0,
    conflicts: [conflictOne()],
    // Spec 0199: the latest re-check pass (`idle` until one starts), how many statements a pass covers, and a refusal to make.
    recheck: { status: "idle", pass: null, full: false, statements_checked: 0, statements_total: 0, statements_unchecked: 0, model_calls: 0,
      max_model_calls: null, conflicts_found: 0, contradictions_found: 0, started_at: null, finished_at: null },
    recheckSeq: 0,
    recheckTotal: 400,
    recheckRefuse: null,
    ontologyTypes: ONTOLOGY.types.map((t) => ({ ...t })),
    branches: [{ name: "main", head: "c0" }, { name: "ontology/add-renewal", head: "c9" }],
    interviewReplies: 0,
    // Spec 0062: replies and completion are worked after the request. `hold` keeps the work from
    // starting until the test calls finishInterviewWork(); `fail` makes the next work fail;
    // `sync` answers at once with 200 (nothing slow was needed).
    ivwork: { hold: false, fail: false, sync: false },
    ivs: seedInterviews(),
    corrections: [],
    ratings: [],
    // Spec 0048: interviews to resume, a voice provider, erasure, roles, audit and the index.
    interviews: [
      { id: "iv-act", topic: "Supplier onboarding", mode: "text", status: "active", language: "en", created_at: "2026-12-02T09:00:00Z", interviewee: "person-ann", interviewee_name: "Ann", own: true, resumable: true, replies: 2, last_interviewer: "Who signs off a supplier before the first order?" },
      { id: "iv-sched", topic: "Returns policy", mode: "text", status: "scheduled", language: "en", created_at: "2026-12-01T09:00:00Z", interviewee: "person-ann", interviewee_name: "Ann", own: true, resumable: true, replies: 0, last_interviewer: null },
      { id: "iv-done", topic: "Old pricing", mode: "text", status: "completed", language: "en", created_at: "2026-11-20T09:00:00Z", interviewee: "person-ann", interviewee_name: "Ann", own: true, resumable: false, replies: 4, last_interviewer: "Thanks." },
    ],
    voice: { available: true, withAudio: true, uploads: [], speech: [], spoken: "the invoices go out on the first", speechDelay: 0 },
    // Spec 0052: the upload vault. `files` are items with their bytes; `noVault` answers 501.
    files: seedFiles(),
    filesAsked: [],
    originAsked: [],
    holdFiles: null,
    heldFiles: Promise.resolve(),
    fileSeq: 100,
    tickets: new Map(),
    noVault: false,
    // Spec 0195: `contentSearch` false is a server that searches names only, ignores `in` and sends no `match`.
    contentSearch: true,
    personErased: false,
    uploads: [],
    interviewFiles: {},
    attachAsks: [],
    conflictFiles: {},
    erased: [],
    // Spec 0068: what became of erased text. Newest first; ids and times only.
    purgeDays: 30,
    erasures: [
      { commit: "e3", kind: "connector", sources: ["src-conn"], subject: null, purge: { state: "overdue", erased_at: "2026-10-01T09:00:00Z", purged_at: null, due_at: "2026-10-31T09:00:00Z" } },
      { commit: "e2", kind: "file", sources: ["src-file"], subject: "11112222-aaaa-bbbb-cccc-ddddeeee0001", purge: { state: "pending", erased_at: "2026-11-30T09:00:00Z", purged_at: null, due_at: "2026-12-30T09:00:00Z", reason: "this storage cannot remove it from history yet" } },
      { commit: "e1", kind: "source", sources: ["src-old"], subject: null, purge: { state: "done", erased_at: "2026-11-02T09:00:00Z", purged_at: "2026-11-02T10:00:00Z", due_at: "2026-12-02T09:00:00Z" } },
    ],
    tenantName: "Northwind", tenantBodies: [], ownNames: {},
    roles: [{ name: "admin", clearances: ["confidential"] }, { name: "lead", clearances: ["confidential"] }, { name: "member", clearances: [] }],
    clearanceBodies: [],
    auditPageSize: 1000,
    reindexJobs: 0,
    models: { settings: null, keySet: false, regulated: false, testPlan: [], testBodies: [], savedKeys: [] },
    // Sign-in (spec 0040). `oidc` turns on the provider button; `refuse` is the reason the next
    // provider sign-in is refused with (null: it succeeds as `person`); `session` is the cookie
    // session, if any.
    // Spec 0208: `magic` turns on sign-in by emailed link (the config says so only then); `links` are the one-time
    // links by token; `people` are signed-in people who have no dev token; `startLimit` / `finishLimit` are the
    // seconds a 429 asks to wait (null: no limit); `publicUrl` is what the server prefixes a link with.
    auth: { oidc: false, name: "Fake ID", devTokens: true, refuse: null, person: "ann-token", session: false, popups: 0,
      magic: false, links: new Map(), people: {}, starts: [], finishes: 0, startLimit: null, finishLimit: null, publicUrl: null, lastLink: null },
    members: memberState(),
    ...chatState(),
    // Specs 0098, 0097 and 0100: customisation items, change requests and the canary.
    custom: customState(),
    dev: devState(),
  };
}

/** The text of a seeded document: `lines` lines, so the item page has something to collapse. */
const longText = (lines) => Array.from({ length: lines }, (_, i) => `Line ${i + 1}: returns are accepted within 30 days of delivery.`).join("\n");

const FILE_GROUPS = ["pdf", "documents", "spreadsheets", "images", "audio", "other"];
/** The group a file belongs to, as `ko-api` decides it (spec 0183): by media type, by extension when the type is unknown. */
function fileGroup(mime, name) {
  const m = mime.split(";")[0].trim().toLowerCase();
  if (m === "application/pdf") return "pdf";
  if (m.startsWith("image/")) return "images";
  if (m.startsWith("audio/")) return "audio";
  if (m.includes("spreadsheetml") || ["application/vnd.ms-excel", "application/vnd.oasis.opendocument.spreadsheet", "text/csv", "text/tab-separated-values"].includes(m)) return "spreadsheets";
  if (m.includes("wordprocessingml") || ["application/msword", "application/rtf", "application/vnd.oasis.opendocument.text"].includes(m) || m.startsWith("text/")) return "documents";
  if (m === "application/octet-stream" || m === "") {
    const ext = name.includes(".") ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : "";
    if (ext === "pdf") return "pdf";
    if (["doc", "docx", "rtf", "odt", "txt", "md", "markdown"].includes(ext)) return "documents";
    if (["xls", "xlsx", "ods", "csv", "tsv"].includes(ext)) return "spreadsheets";
    if (["png", "jpg", "jpeg", "gif", "webp", "tif", "tiff"].includes(ext)) return "images";
    if (["mp3", "wav", "ogg", "flac", "m4a"].includes(ext)) return "audio";
  }
  return "other";
}

function seedFiles() {
  const mk = (id, name, mime, uploader, placement, extra = {}) => ({
    id, name, mime, uploader, placement, labels: [], size: 2048, uploaded_at: "2026-12-02T10:00:00Z",
    extraction: { state: "done", chars: 400, parts: 1 }, text: "Returns are accepted within 30 days.", perceptions: [], knowledge: [],
    bytes: Buffer.from("seed bytes"), ...extra,
  });
  return [
    mk("f-policy", "Returns policy.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", "person-lea", "company",
      { text: longText(60), size: 48 * 1024, extraction: { state: "done", chars: 3000, parts: 1 }, uploaded_at: "2026-12-02T11:00:00Z",
        knowledge: [{ id: "claim-r1", statement: "Returns are accepted within 30 days of delivery.", kind: "fact", probability: 0.9 }],
        perceptions: [{ id: "view-1", author: "person-lea", text: "The 30 days start at delivery, not at invoice.", at: "2026-12-02T12:00:00Z" }] }),
    mk("f-draft", "Draft pricing.csv", "text/csv", "person-ann", "personal", { text: "sku,price\nA1,10", uploaded_at: "2026-12-02T09:30:00Z" }),
    mk("f-scan", "Scan 0042.pdf", "application/pdf", "person-ann", "personal",
      { extraction: { state: "none", why: "the PDF has no text layer" }, text: null, uploaded_at: "2026-12-01T09:00:00Z" }),
    mk("f-bad", "Broken export.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "person-ann", "personal",
      { extraction: { state: "failed", why: "the file is damaged" }, text: null, uploaded_at: "2026-11-30T09:00:00Z" }),
    mk("f-salary", "Salary bands.pdf", "application/pdf", "person-lea", "company", { labels: ["confidential"], text: "Band 4: 80k.", uploaded_at: "2026-11-29T09:00:00Z" }),
    mk("f-sales", "Sales playbook.md", "text/markdown", "person-lea", "team:team-sales", { text: "Always confirm the rebate in writing.", uploaded_at: "2026-11-28T09:00:00Z" }),
  ];
}

/** Splits a multipart body into its parts: `{ name, filename, type, data }`. */
function parseMultipart(buf, contentType) {
  const m = /boundary=(?:"([^"]+)"|([^;]+))/.exec(contentType ?? "");
  if (!m) return null;
  const boundary = Buffer.from(`--${m[1] ?? m[2]}`);
  const parts = [];
  let at = buf.indexOf(boundary);
  while (at >= 0) {
    const next = buf.indexOf(boundary, at + boundary.length);
    if (next < 0) break;
    const chunk = buf.subarray(at + boundary.length + 2, next - 2); // drop CRLF around the part
    const split = chunk.indexOf("\r\n\r\n");
    const head = chunk.subarray(0, split).toString("utf8");
    const name = /name="([^"]*)"/.exec(head)?.[1];
    const filename = /filename="([^"]*)"/.exec(head)?.[1];
    const type = /content-type:\s*([^\r\n]+)/i.exec(head)?.[1];
    parts.push({ name, filename, type, data: chunk.subarray(split + 4) });
    at = next;
  }
  return parts;
}

const iso = (minutesAgo) => new Date(Date.now() - minutesAgo * 60000).toISOString();

let turnSeq = 100;
let threadSeq = 100;
let memorySeq = 100;

/** A turn as the server stores it: `steps` replays the stream, ending in the terminal event. */
function storedTurn(index, asker, message, plan, minutesAgo, extra = {}) {
  const steps = [];
  if (plan.ack) steps.push({ event: "ack", data: { text: plan.ack } });
  for (const [tool, detail] of plan.tools) steps.push({ event: "tool", data: { tool, detail } });
  steps.push(plan.terminal);
  // The shape of the server's stored turn (crates/api/src/chat.rs `turn_json`): the
  // standalone question is always a string (the message itself when nothing was rewritten),
  // and `capture` and `rating` are present, null until there is one.
  return {
    id: `turn-${turnSeq++}`, index, asker, at: iso(minutesAgo), message,
    standalone_question: plan.standalone ?? message,
    intent: plan.intent ?? "question",
    noted: plan.terminal.event === "noted" ? message : null,
    steps, capture: null, rating: null, from_side: null, ...extra,
  };
}

function chatState() {
  const answerPlan = (q, th) => planFor(q, th ?? { turns: [] });
  const contoso = answerPlan(Q.contoso);
  const payment = answerPlan(Q.payment);
  const customers = answerPlan(Q.default);
  const meridian = {
    ack: "Let me look at what we have on the Meridian renewal.",
    tools: [["search", "9 candidate nodes"], ["load_pack", "Customer: Meridian"], ["check_conflicts", "none open"], ["compose", "3 claims"]],
    terminal: { event: "answer", data: {
      text: "Meridian's renewal is due on 31 January [1]. The current price list gives them a 4% loyalty discount [2], and nothing in the record suggests that will change.",
      citations: [
        { index: 1, claim: "claim-m1", statement: "Meridian's supply agreement renews on 31 January.", probability: 0.93, kind: "fact", sources: ["s20", "s21"] },
        { index: 2, claim: "claim-m2", statement: "Meridian receives a 4% loyalty discount on the standard price list.", probability: 0.81, kind: "fact", sources: ["s22"] },
      ], confidence: 0.84, open_conflicts: [], packs_used: [] } },
  };
  const restricted = {
    ack: "Let me check the pricing notes.",
    tools: [["search", "4 candidate nodes"], ["load_pack", "Customer: Meridian"], ["compose", "1 claim"]],
    terminal: { event: "answer", data: {
      text: "Meridian was offered a 9% rebate in the negotiation [1].",
      citations: [{ index: 1, claim: "claim-m3", statement: "Meridian was offered a 9% rebate in the last negotiation.", probability: 0.7, kind: "fact", sources: ["s23"] }],
      confidence: 0.7, open_conflicts: [], packs_used: [] } },
  };
  const meridian2 = {
    ack: "Let me check the delivery schedule.",
    tools: [["search", "6 candidate nodes"], ["check_conflicts", "none open"], ["compose", "2 claims"]],
    terminal: { event: "answer", data: {
      text: "Meridian takes deliveries on Tuesdays and Fridays, and the dock closes at 15:00 [1].",
      citations: [{ index: 1, claim: "claim-m4", statement: "Meridian's dock receives deliveries on Tuesdays and Fridays until 15:00.", probability: 0.88, kind: "fact", sources: ["s24"] }],
      confidence: 0.88, open_conflicts: [], packs_used: [] } },
  };
  const captureTurn = answerPlan(Q.statement);
  const stored = (idx, who, msg, plan, mins, extra) => storedTurn(idx, who, msg, plan, mins, extra);
  // (the seed capture's `turn` is filled in below, once its turn exists)
  const cap = { id: "cap-seed", turn: "", text: Q.statement, kind: "statement", claim: null, status: "offered" };
  const threads = [
    { id: "t-contoso", title: "Contoso renewal terms", owner: "person-ann", members: { "person-ben": "participant", "person-mara": "viewer" }, updated: iso(25),
      turns: [
        stored(0, "person-ann", Q.contoso, contoso, 190),
        stored(1, "person-ann", Q.payment, payment, 120),
        stored(2, "person-ann", Q.statement, captureTurn, 25, { capture: cap }),
      ] },
    { id: "t-meridian", title: "Meridian renewal pricing", owner: "person-ben", members: { "person-ann": "viewer" }, updated: iso(95),
      turns: [
        stored(0, "person-ben", "When does the Meridian renewal fall due, and what discount do they get?", meridian, 400),
        stored(1, "person-ben", "What did we offer Meridian in the last negotiation?", restricted, 300, { clearedFor: ["person-ben"] }),
        stored(2, "person-ben", "When can Meridian take deliveries?", meridian2, 95),
      ] },
    { id: "t-onboarding", title: "How we onboard new customers", owner: "person-ann", members: {}, updated: iso(60 * 26),
      turns: [stored(0, "person-ann", Q.default, customers, 60 * 26)] },
    { id: "t-frozen", title: "Frozen range suppliers", owner: "person-ann", members: {}, updated: iso(60 * 70),
      turns: [stored(0, "person-ann", Q.overflow, answerPlan(Q.overflow), 60 * 70)] },
  ];
  cap.turn = threads[0].turns[2].id;
  return {
    threads,
    proposals: { "cap-seed": { ...cap, thread: "t-contoso", turn: threads[0].turns[2].id } },
    memories: [
      { id: "mem-1", kind: "about_me", text: "Works in account management for the Pacific Northwest region.", from_thread: null, created_at: iso(60 * 24 * 12), updated_at: iso(60 * 24 * 12) },
      { id: "mem-2", kind: "preference", text: "Wants short answers with the number first.", from_thread: "t-onboarding", created_at: iso(60 * 24 * 6), updated_at: iso(60 * 24 * 6) },
      { id: "mem-3", kind: "preference", text: "Prefers amounts in US dollars.", from_thread: null, created_at: iso(60 * 24 * 5), updated_at: iso(60 * 24 * 5) },
      { id: "mem-4", kind: "working_context", text: "Preparing the Contoso renewal for January.", from_thread: "t-contoso", created_at: iso(60 * 24 * 2), updated_at: iso(60 * 24 * 2) },
      { id: "mem-5", kind: "working_context", text: "Reviewing the frozen range suppliers this quarter.", from_thread: null, created_at: iso(60 * 20), updated_at: iso(60 * 20) },
    ],
    memoryEnabled: true,
  };
}

const CITES = [
  { statement: "Northwind has 42 active customers in two segments: wholesale grocers and independent restaurants.", probability: 0.92, kind: "fact", sources: ["s1", "s2", "s3"] },
  { statement: "Wholesale accounts generate about two thirds of annual revenue.", probability: 0.78, kind: "fact", sources: ["s4", "s5"] },
  { statement: "New customers are onboarded with a credit check, a supply agreement and a first delivery within ten days.", probability: 0.55, kind: "fact", sources: ["s6"] },
  { statement: "Account managers feel the credit check slows down small restaurants.", probability: 0.31, kind: "perception", sources: ["s7", "s8"] },
  { statement: "Contoso has been a customer since 2019 and orders weekly.", probability: 0.88, kind: "fact", sources: ["s9"] },
  { statement: "Contoso's main contact is the purchasing lead in Portland.", probability: 0.67, kind: "fact", sources: ["s10"] },
];

const FENCE = (type, o) => "```ko:" + type + "\n" + JSON.stringify(o) + "\n```";
export const BLOCKS = {
  table: { type: "table", v: 1, id: "b1", title: "Close module comparison", note: "Prices are per month for a 25-user team.", columns: [{ key: "name", label: "Vendor", kind: "text" }, { key: "price", label: "Price (25-user team)", kind: "money", unit: "USD/month" }, { key: "impl", label: "Implementation (multi-entity)", kind: "text" }, { key: "limit", label: "User limit", kind: "number" }, { key: "share", label: "Win rate", kind: "percent" }],
    rows: [{ cells: { impl: "90 days", limit: 250, name: "Northbeam", price: 2100, share: 31 }, cite: [1, 2] }, { cells: { impl: "45 days", limit: 100, name: "Quillstone", price: 1600, share: 44 }, cite: [3] }, { cells: { impl: "30 days", limit: 50, name: "Ledgerly", price: 1200, share: 25 }, cite: [4] }] },
  chart: { type: "chart", v: 1, id: "b1", title: "Ledgerline 2025 revenue by region", kind: "bar", x: { label: "Region", values: ["North America", "Europe", "UK", "APAC", "LATAM"] }, series: [{ name: "Revenue", unit: "USD", values: [9800000, 6100000, 2400000, 1900000, 900000], cite: [1, 2] }] },
  line: { type: "chart", v: 1, id: "b1", title: "Orders per month", kind: "line", x: { label: "Month", values: ["Jan", "Feb", "Mar", "Apr", "May", "Jun"] }, series: [{ name: "Wholesale", unit: "orders", values: [120, 135, 150, 148, 170, 190], cite: [1] }, { name: "Restaurants", unit: "orders", values: [80, 82, 90, 110, 105, 120], cite: [2] }] },
  pie: { type: "chart", v: 1, id: "b1", title: "Revenue by segment", kind: "pie", x: { values: ["Wholesale", "Restaurants", "Retail"] }, series: [{ name: "Share", unit: "%", values: [64, 26, 10], cite: [1] }] },
  figures: { type: "figures", v: 1, id: "b1", title: "Headline numbers", items: [{ label: "Payment term", value: "Net 30", cite: [1] }, { label: "Uptime commitment", value: "99.9", unit: "%", change: "+0.1 pt", cite: [2] }, { label: "Support first response", value: "4 hours", cite: [3] }] },
  steps: { type: "steps", v: 1, id: "b1", title: "Vendor onboarding", items: [{ title: "Collect the vendor's W-9 and bank details", cite: [3] }, { title: "Verify the bank account with a micro-deposit", cite: [1] }, { title: "Add the vendor to the payable module and set its payment term", detail: "Standard term is net 30 from the invoice date", cite: [2] }, { title: "First payment goes out in the next weekly batch", cite: [2] }] },
};
const BLOCK_INTRO = { table: "Ledgerly is cheapest and fastest to implement but has the lowest user limit [1]; Northbeam is the slowest [2].", chart: "North America leads 2025 revenue at $9.8M, followed by Europe at $6.1M [1] [2].", line: "Both segments grew through the first half [1] [2].", pie: "Wholesale brings in about two thirds of revenue [1].", figures: "The payment term is net 30, uptime is 99.9% and first response is 4 hours [1] [2] [3].", steps: "Vendor onboarding takes four steps [1] [2] [3]." };
function blockAnswer(question) {
  const cite = (i) => ({ index: i + 1, claim: `claim-${i + 1}`, ...CITES[i] });
  const key = Object.keys(BLOCK_INTRO).find((k) => Q[k] === question);
  if (key) return { text: `${BLOCK_INTRO[key]}\n\n${FENCE(BLOCKS[key].type, BLOCKS[key])}`, citations: [0, 1, 2, 3].map(cite), confidence: 0.8, open_conflicts: [], packs_used: [] };
  // "Ask for a change" (spec 0207): the app asks for the whole new text, or the table or chart as a block.
  if (/^Change the document "/.test(question)) {
    if (/as a table block/.test(question)) {
      const t = { ...BLOCKS.table, title: "Prices", note: undefined, columns: [{ key: "sku", label: "SKU", kind: "text" }, { key: "name", label: "Name", kind: "text" }, { key: "price", label: "Price", kind: "number" }, { key: "owner", label: "Owner", kind: "text" }],
        rows: [{ cells: { sku: "A1", name: "Widget", price: 10, owner: "Ann" }, cite: [1] }, { cells: { sku: "B2", name: "Gadget", price: 20, owner: "Lea" }, cite: [] }] };
      return { text: `Here is the table with an owner column [1].\n\n${FENCE("table", t)}`, citations: [cite(0)], confidence: 0.8, open_conflicts: [], packs_used: [] };
    }
    if (/as a chart block/.test(question)) return { text: `Here is the chart [1].\n\n${FENCE("chart", { ...BLOCKS.chart, title: "Revenue, changed" })}`, citations: [cite(0)], confidence: 0.8, open_conflicts: [], packs_used: [] };
    return { text: "# Changed\n\nThis is the new text of the document [1].", citations: [cite(0)], confidence: 0.8, open_conflicts: [], packs_used: [] };
  }
  if (question === Q.partial) return { text: `Here is the comparison [1].\n\n\`\`\`ko:table\n{"type":"table","v":1,"id":"b1","title":"Close module comp`, citations: [cite(0)], confidence: 0.6, open_conflicts: [], packs_used: [] };
  if (question === Q.badFence) return { text: `Here is the figure [1].\n\n\`\`\`ko:table\n{"type":"table","v":1,"id":"b1","columns":[],"rows":[]}\n\`\`\`\n\nAnd a second one.\n\n\`\`\`ko:scatter\n{"v":1}\n\`\`\`\n\nThat is all.`, citations: [cite(0)], confidence: 0.6, open_conflicts: [], packs_used: [] };
  return null;
}

function answerFor(question) {
  const blocked = blockAnswer(question);
  if (blocked) return blocked;
  const cite = (i, claim) => ({ index: i + 1, claim: claim ?? `claim-${i + 1}`, ...CITES[i] });
  if (question === Q.payment) {
    return {
      text: "Contoso pays net 30 [1], although one source says net 60 [2].\n\nThe signed supply agreement is the more reliable record, which is why the first figure carries more weight. Until someone confirms which one applies, treat net 30 as the working assumption.",
      citations: [
        { index: 1, claim: CLAIM_A, statement: "Contoso pays net 30.", probability: 0.9, kind: "fact", sources: ["s1"] },
        { index: 2, claim: CLAIM_B, statement: "Contoso pays net 60.", probability: 0.4, kind: "fact", sources: ["s2"] },
      ],
      confidence: 0.72, open_conflicts: [CONFLICT_ID], packs_used: [],
    };
  }
  if (question === Q.views) {
    return {
      text: "One account manager's impression is that Contoso's deliveries are often a day late; this has not been measured [1].",
      citations: [
        { index: 1, claim: "claim-v1", statement: "Contoso deliveries often feel a day late.", probability: 0.62, kind: "perception", sources: ["s40"] },
      ],
      confidence: 0.44, open_conflicts: [], packs_used: [], basis: "views_only",
    };
  }
  if (question === Q.contoso) {
    return {
      text: "Contoso has been a customer since 2019 and orders weekly [1]. Their main contact is the purchasing lead in Portland [2].\n\nThey pay net 30 under the signed supply agreement [3], although one source says net 60. Until someone settles that, treat net 30 as the working assumption.",
      citations: [
        { index: 1, claim: "claim-5", ...CITES[4] },
        { index: 2, claim: "claim-6", ...CITES[5] },
        { index: 3, claim: CLAIM_A, statement: "Contoso pays net 30.", probability: 0.9, kind: "fact", sources: ["s1"] },
      ],
      confidence: 0.79, open_conflicts: [CONFLICT_ID], packs_used: [],
    };
  }
  if (question === Q.followUp) {
    return {
      text: "Contoso earns a 3% volume rebate once its quarterly orders pass 30,000 dollars [1]. The rebate is credited against the next invoice rather than paid out [2].\n\nThe threshold was last reviewed at the 2025 renewal, so it is worth confirming with the account manager before you quote it [3].",
      citations: [
        { index: 1, claim: "claim-r1", statement: "Contoso earns a 3% volume rebate when quarterly orders exceed 30,000 dollars.", probability: 0.86, kind: "fact", sources: ["s30", "s31"] },
        { index: 2, claim: "claim-r2", statement: "Rebates are credited against the next invoice, not paid out.", probability: 0.77, kind: "fact", sources: ["s32"] },
        { index: 3, claim: "claim-r3", statement: "The rebate threshold was last reviewed at the 2025 renewal.", probability: 0.58, kind: "fact", sources: ["s33"] },
      ],
      confidence: 0.74, open_conflicts: [], packs_used: [],
    };
  }
  if (question === Q.markdown) {
    return {
      text: "## Rebate rules\n\nContoso earns a **3% volume rebate** [1] once orders pass `30,000` dollars:\n\n- Credited against the *next invoice* [2]\n- Reviewed at renewal\n\n> Confirm the figure before you quote it [3].\n\n| Tier | Rebate |\n|---|---|\n| Standard | 3% |\n| Gold | 5% |\n\n<b>not bold</b> [link](javascript:alert(1)) ![pixel](https://evil.example/p.png)",
      citations: [0, 1, 2].map((i) => cite(i)),
      confidence: 0.8, open_conflicts: [], packs_used: [],
    };
  }
  if (question === Q.overflow) {
    return {
      text: "Contoso has been a customer since 2019 and orders weekly [5]. Their main contact is the purchasing lead in Portland [6].\n\nThey are part of the wholesale segment [1], which makes up most of the revenue [2]. Onboarding followed the usual three steps [3], though some feel that process is slow [4].",
      citations: [0, 1, 2, 3, 4, 5].map((i) => cite(i)),
      confidence: 0.81, open_conflicts: [], packs_used: [],
    };
  }
  return {
    text: "Northwind has 42 active customers, and most of them sit in two segments: wholesale grocers and independent restaurants [1]. Wholesale accounts are served by the regional teams in Seattle and Portland, and they bring in roughly two thirds of annual revenue [2].\n\nOnboarding a new customer follows the same three steps everywhere: a credit check, a signed supply agreement and a first delivery within ten days [3]. Some account managers feel the credit check slows down small restaurants, though that is a perception rather than something measured [4].\n\nIf you need the detail for one customer, ask about it by name and I will pull up their contract and delivery history.",
    citations: [0, 1, 2, 3].map((i) => cite(i)),
    confidence: 0.68, open_conflicts: [], packs_used: [],
  };
}

/**
 * What the server does for a message: the acknowledgement, the tool steps, the terminal event,
 * and the side effects (a capture offer, a memory). `store: false` for a failed ask.
 */
function planFor(q, thread) {
  const prior = (thread?.turns ?? []).some((t) => /Contoso/.test(t.message));
  if (q === Q.error) return { ack: "Let me look through what's recorded about that.", tools: [["search", "searching for break"]], terminal: { event: "error", data: { error: "the model provider failed", code: "model_unavailable" } }, store: false, early: true };
  if (q === Q.preference) return { ack: "Got it.", tools: [], intent: "preference", terminal: { event: "noted", data: { text: "Got it, I will keep that in mind.", kind: "preference" } }, memory: { kind: "about_me", text: "Runs renewals." } };
  if (q === Q.statement) return { ack: "Thanks, that is useful to know.", tools: [], intent: "statement", terminal: { event: "noted", data: { text: "Thanks, I have noted that.", kind: "knowledge" } }, capture: Q.statement };
  const ack = q === Q.payment ? "Let me check what we have recorded about Contoso's payment terms." : "Let me look through what's recorded about that.";
  if (q === Q.unanswered) return { ack, tools: [["search", "12 candidate nodes"], ["check_conflicts", "none open"]], terminal: { event: "unanswered", data: { text: "I could not find a reliable answer to that.", question: "q-new", reason: { kind: "no_candidates" } } } };
  if (q === Q.notAnswering) return { ack, tools: [["search", "12 candidate nodes"], ["compose", "3 claims"]], terminal: { event: "unanswered", data: { text: "I could not find a reliable answer to that.", question: "q-new", reason: { kind: "model_said_not_answerable" } } } };
  if (q === Q.clarify) return { ack, tools: [["search", "12 candidate nodes"]], terminal: { event: "clarify", data: { question: "Which contract do you mean: the Contoso renewal or the Fabrikam supply agreement?" } } };
  const answer = answerFor(q);
  const standalone = q === Q.followUp && prior ? "What is Contoso's rebate?" : null;
  return {
    ack: standalone ? "Let me look up Contoso's rebate." : ack,
    standalone,
    tools: [["search", "12 candidate nodes"], ["load_pack", "Customer: Contoso, Fabrikam and 40 more"], ["walk_graph", "3 hops from Customer"], ["check_conflicts", answer.open_conflicts.length ? "1 open" : "none open"], ["compose", `${answer.citations.length} claims`]],
    terminal: { event: "answer", data: answer },
  };
}

// --- Model providers (spec 0038): presets with our own evidence, the tenant's choice ------------
// Shapes follow the spec's route table; the part A server is built in parallel, so every field
// name here is an assumption listed in the 0038 UI report.
const PRESETS = [
  { id: "anthropic", name: "Anthropic", provider: "anthropic", base_url: null, base_url_editable: false,
    suggested_model: "claude-fable-5-2", notes: "The product's default.", default: true, evaluation: null },
  { id: "openai", name: "OpenAI", provider: "openai-compat", base_url: "https://api.openai.com", base_url_editable: false,
    suggested_model: "gpt-6.2-astra", notes: null, default: false,
    evaluation: { runs: 3, fully_green_runs: 3, checks_passed: 99, checks_total: 99, mean_seconds: 312, last_run: "2026-12-02" } },
  { id: "zai", name: "Z.ai", provider: "openai-compat", base_url: "https://api.z.ai/api/coding/paas/v4", base_url_editable: false,
    suggested_model: "glm-5.4", notes: null, default: false,
    evaluation: { runs: 3, fully_green_runs: 2, checks_passed: 97, checks_total: 99, mean_seconds: 279, last_run: "2026-12-02" } },
  { id: "self-hosted", name: "Self-hosted", provider: "openai-compat", base_url: null, base_url_editable: true,
    suggested_model: "", notes: "Runs in your own infrastructure; counts as self-hosted for regulated mode.", default: false, evaluation: null },
  { id: "custom", name: "Custom", provider: "openai-compat", base_url: null, base_url_editable: true,
    suggested_model: "", notes: "Any other service that speaks the OpenAI interface.", default: false, evaluation: null },
];
const SERVER_DEFAULT = { provider: "anthropic", model: "claude-fable-5-2" };
const evaluationFor = (model) => PRESETS.find((p) => p.suggested_model === model && model !== "")?.evaluation ?? null;
// A test is a fake: it answers per `state.models.testPlan` (one entry per call, then success).
export const TEST_ERRORS = ["unauthorized", "not_found", "rate_limited", "unreachable", "bad_response"];

const wait = (ms) => new Promise((r) => setTimeout(r, ms));

export async function startMock({ staticDir, eventDelayMs = 0 } = {}) {
  let state = initialState();
  // The ask stream pauses twice: after `ack` (until releaseTools) and before the terminal
  // event (until releaseAsk). releaseAsk also releases the first pause. `eventDelayMs`
  // spaces the events out (400 when the app is looked at by hand; 0 in the tests, which
  // use the gates instead of the clock).
  let toolsGate, answerGate, toolsOpen, answerOpen, releaseHeld = () => {};
  const newGates = () => {
    toolsGate = new Promise((r) => { toolsOpen = r; });
    answerGate = new Promise((r) => { answerOpen = r; });
  };
  newGates();

  const json = (res, status, body) => {
    res.writeHead(status, { "content-type": "application/json" });
    res.end(JSON.stringify(body));
  };
  const err = (res, status, code, message, details) =>
    json(res, status, details ? { error: message, code, details } : { error: message, code });
  // Spec 0214: a file's bytes, or one range of them (206), as the server answers `/content`, so a video can seek.
  // The `Range` header of every request is kept in `state.ranges`. A video is sent as its own type, anything else as before.
  const sendBytes = (req, res, f, head) => {
    const bytes = f.bytes, len = bytes.length;
    (state.ranges ??= []).push(req.headers.range ?? null);
    const base = { ...head, "accept-ranges": "bytes", ...(String(f.mime).startsWith("video/") ? { "content-type": f.mime } : {}) };
    const m = /^bytes=(\d*)-(\d*)$/.exec(req.headers.range ?? "");
    if (!m || (m[1] === "" && m[2] === "")) { res.writeHead(200, { ...base, "content-length": len }); return res.end(bytes); }
    const start = m[1] === "" ? Math.max(0, len - Number(m[2])) : Number(m[1]);
    const end = m[1] === "" || m[2] === "" ? len - 1 : Math.min(Number(m[2]), len - 1);
    if (start >= len || end < start) { res.writeHead(416, { ...base, "content-range": `bytes */${len}` }); return res.end(); }
    res.writeHead(206, { ...base, "content-range": `bytes ${start}-${end}/${len}`, "content-length": end - start + 1 });
    return res.end(bytes.subarray(start, end + 1));
  };

  // The body as JSON; `req.rawBytes` is how many bytes arrived (a recording is not JSON).
  const readBody = (req) => new Promise((resolve) => {
    const chunks = []; req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      const raw = Buffer.concat(chunks); req.rawBytes = raw.length; req.rawBuffer = raw;
      const s = raw.toString("utf8");
      try { resolve(s ? JSON.parse(s) : {}); } catch { resolve({}); }
    });
  });

  const conflictEvidence = (c, who) => ({
    ...chipsFor(state.conflictFiles[`${c.id}`] ?? [], who),
    sides: Object.fromEntries(c.claims.map((k) => [k.id, chipsFor(state.conflictFiles[`${c.id}:${k.id}`] ?? [], who)])),
  });

  const sse = (res, event, data) => res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);

  const modelUsed = () => {
    const s = state.models.settings;
    return s ? { provider: PRESETS.find((x) => x.id === s.preset)?.provider ?? "openai-compat", model: s.model } : { ...SERVER_DEFAULT };
  };
  const TOKEN_TEAMS = { "person-ann": ["team-sales"], "person-lea": [] };
  // Spec 0231: a side chat's audience is its parent's. Its role is the parent's, except that its maker owns it (a viewer of
  // the parent stays a viewer); its people and `shared` are the parent's.
  const isSide = (th) => th.origin?.kind === "side";
  const audienceOf = (th) => (isSide(th) ? state.threads.find((x) => x.id === th.origin.parent) ?? null : th);
  const ownRole = (th, who) => (th.owner === who ? "owner" : th.members[who] ?? null);
  const hasPerson = (th, who) => { const a = audienceOf(th); return a !== null && ownRole(a, who) !== null; };
  const roleOf = (th, who) => {
    const a = audienceOf(th);
    if (a === null) return null;
    const role = ownRole(a, who);
    if (!isSide(th) || role === null || role === "viewer") return role;
    return th.owner === who ? "owner" : role;
  };
  // Spec 0227 rules 13 and 14: a fork names its parent's title only to a reader of the parent.
  const parentTitle = (th, who) => {
    if (!th.origin) return null;
    const parent = state.threads.find((x) => x.id === th.origin.parent);
    return parent && hasPerson(parent, who) ? parent.title : null;
  };
  const turnReadable = (t, who) => !(t.clearedFor && !t.clearedFor.includes(who));
  /** Spec 0229: whether the reader has a working run in the thread, and when its newest turn was stored. */
  const workingRun = (threadId, who) => state.runs.find((r) => r.thread === threadId && r.person === who && r.state === "working");
  const lastTurnAt = (th) => th.turns.reduce((m, t) => (t.at && (m === null || t.at > m) ? t.at : m), null);
  const summary = (th, who) => ({
    id: th.id, title: th.title, role: roleOf(th, who), owner: th.owner,
    shared: Object.keys((audienceOf(th) ?? th).members).length > 0, created_at: th.created ?? th.updated, updated_at: th.updated,
    origin_kind: th.origin && th.origin.kind !== "side" ? th.origin.kind : null,
    parent_title: parentTitle(th, who),
    running: workingRun(th.id, who) !== undefined,
    last_turn_at: lastTurnAt(th),
  });
  /** Spec 0231: `from_side.title` is the side chat's title for a reader who can read it, else null. */
  const withFromSide = (out, who) => {
    if (!out.from_side) return out;
    const side = state.threads.find((x) => x.id === out.from_side.thread);
    return { ...out, from_side: { thread: out.from_side.thread, title: side && hasPerson(side, who) ? side.title : null } };
  };
  /** Spec 0231: the side chats on a conversation's turns, newest first, as GET /v1/threads/{id} lists them. */
  const sideRows = (th, who) => state.threads
    .filter((x) => isSide(x) && x.origin.parent === th.id && hasPerson(x, who))
    .sort((a, b) => b.updated.localeCompare(a.updated))
    .map((x) => ({ id: x.id, turn: x.origin.turn, title: x.title, turns: x.turns.length, updated_at: x.updated, running: workingRun(x.id, who) !== undefined }));
  const detail = (th, who) => ({
    ...summary(th, who),
    people: ((a) => [{ person: a.owner, display_name: nameOf(a.owner), role: "owner" },
      ...Object.entries(a.members).map(([person, role]) => ({ person, display_name: nameOf(person), role }))])(audienceOf(th) ?? th),
    turns: th.turns.map((t) => (!turnReadable(t, who) ? { hidden: true, index: t.index, asker: t.asker, at: t.at } : withFromSide(readerTurn(th, t, who), who))),
    attachments: chipsFor(th.files ?? [], who),
    origin: th.origin ? { kind: th.origin.kind, parent: th.origin.parent, turn: th.origin.turn, at_index: th.origin.at_index, parent_title: parentTitle(th, who) } : null,
    carried: th.carried ?? null,
    forks: state.threads
      .filter((x) => x.origin && x.origin.parent === th.id && x.origin.kind !== "side" && hasPerson(x, who))
      .sort((a, b) => b.updated.localeCompare(a.updated))
      .map((x) => ({ id: x.id, title: x.title, kind: x.origin.kind, updated_at: x.updated })),
    sides: isSide(th) ? [] : sideRows(th, who),
  });
  const publicTurn = (t) => { const { clearedFor, fileIds, ...rest } = t; return rest; };
  const canRead = (f, who) => !f.erased && f.labels.every((l) => (CLEARED[who] ?? []).includes(l)) &&
    (f.uploader === who || f.placement === "company" || (f.placement.startsWith("team:") && (TOKEN_TEAMS[who] ?? []).includes(f.placement.slice(5))) ||
      (f.placement.startsWith("thread:") && state.threads.some((t) => `thread:${t.id}` === f.placement && hasPerson(t, who))));
  const chip = (f) => ({ id: f.id, name: f.name, mime: f.mime, size: f.size, extraction: f.extraction });
  const chipsFor = (ids, who) => {
    const all = ids.map((id) => state.files.find((f) => f.id === id)).filter((f) => f && !f.erased);
    return { items: all.filter((f) => canRead(f, who)).map(chip), hidden: all.filter((f) => !canRead(f, who)).length };
  };
  /** A turn as one reader sees it: the files they may not read are a count, and their names in the answer are null. */
  const readerTurn = (th, t, who) => {
    const out = publicTurn(t);
    if (!t.fileIds?.length && !(th.files ?? []).length) return out;
    const readable = new Set(chipsFor(th.files ?? [], who).items.map((c) => c.name));
    const numbered = chipsFor(th.files ?? [], who).items.filter((c) => c.extraction.state === "done").map((c) => c.name);
    out.steps = out.steps.map((st) => (st.event === "answer" && st.data.attachments_used
      ? { ...st, data: { ...st.data, attachments_used: st.data.attachments_used.map((n) => (readable.has(n) ? n : null)) } } : st));
    const used = out.steps.find((st) => st.event === "answer")?.data.attachments_used ?? [];
    out.attachments = chipsFor(t.fileIds ?? [], who);
    out.attachment_refs = used.map((n) => ({ marker: n !== null && t.asker === who && numbered.includes(n) ? `A${numbered.indexOf(n) + 1}` : null, name: n }));
    return out;
  };

  /** Streams one ask. `thread` is null for the threadless POST /v1/ask. */
  async function ask(req, res, question, who, thread, askedFiles = []) {
    let closed = false;
    res.on("close", () => { if (!res.writableEnded) { closed = true; state.aborted += 1; } });
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
    const basePlan = planFor(question, thread);
    // Answers carry the model that wrote them (spec 0038); seeded older turns do not.
    const read = thread ? (thread.files ?? []).map((id) => state.files.find((f) => f.id === id)).filter((f) => f && !f.erased && f.extraction.state === "done") : [];
    const withModel = basePlan.terminal.event === "answer"
      ? { ...basePlan, terminal: { event: "answer", data: { ...basePlan.terminal.data, model: modelUsed() } } }
      : basePlan;
    // Attached files that were read: the answer cites them as [A1] and names them (spec 0052).
    const plan = withModel.terminal.event === "answer" && read.length > 0
      ? { ...withModel, terminal: { event: "answer", data: { ...withModel.terminal.data, text: `${withModel.terminal.data.text}\n\nThe attached file says: ${read[0].text.split("\n")[0]} [A1]`, attachments_used: read.map((f) => f.name) } } }
      : withModel;
    const step = async () => { if (eventDelayMs) await wait(eventDelayMs); };
    const tool = async (name, detail) => { await step(); if (!closed) sse(res, "tool", { tool: name, detail }); };
    sse(res, "ack", { text: plan.ack });
    if (!plan.early) await toolsGate; // paused here until the test releases it
    for (const [name, detail] of plan.tools) await tool(name, detail);
    if (!plan.early) { await answerGate; await step(); }
    if (plan.terminal.event === "answer") {
      // The answer frame is written in two pieces, to exercise the client's parser.
      const frame = `event: answer\ndata: ${JSON.stringify(plan.terminal.data)}\n\n`;
      res.write(frame.slice(0, 40));
      await wait(20);
      if (!closed) res.write(frame.slice(40));
    } else {
      sse(res, plan.terminal.event, plan.terminal.data);
    }
    if (thread && plan.store !== false && !closed) {
      let capture = null;
      if (plan.capture) {
        capture = { id: `cap-${turnSeq}`, turn: "", text: plan.capture, kind: "statement", claim: null, status: "offered" };
      }
      const turn = storedTurn(thread.turns.length, who, question, plan, 0, { ...(capture ? { capture } : {}), fileIds: askedFiles });
      if (capture) capture.turn = turn.id;
      turn.at = new Date().toISOString();
      thread.turns.push(turn);
      thread.updated = turn.at;
      // The server names a thread after its first message, trimmed to 80 characters.
      if (!thread.title) thread.title = question.trim().slice(0, 80);
      if (capture) state.proposals[capture.id] = { ...capture, thread: thread.id, turn: turn.id };
      if (plan.memory && state.memoryEnabled) {
        state.memories.push({ id: `mem-${memorySeq++}`, kind: plan.memory.kind, text: plan.memory.text, from_thread: thread.id, created_at: turn.at, updated_at: turn.at });
      }
      sse(res, "turn", readerTurn(thread, turn, who));
      if (capture) sse(res, "capture", capture);
    }
    return res.end();
  }

  // --- Runs (spec 0229): an answer in a thread is a run the server owns ------------------------------------------
  // The ask's stream is one follower of its run. Every frame is kept, so GET /v1/threads/{id}/run replays them and then
  // follows; POST /v1/threads/{id}/stop ends a working run with `stopped` (409 `finishing` once its turn is being saved).

  const frameOf = (event, data) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
  /** Writes one frame to the run's followers and keeps it. `split` writes it in two pieces (the client's parser). */
  const runWrite = async (run, event, data, split = false) => {
    const frame = frameOf(event, data);
    run.frames.push(frame);
    if (!split) {
      for (const res of run.subs) res.write(frame);
      return;
    }
    for (const res of run.subs) res.write(frame.slice(0, 40));
    await wait(20);
    for (const res of run.subs) if (!res.writableEnded) res.write(frame.slice(40));
  };
  /** The run ended: its followers' streams end; it is kept (finished) for GET /v1/runs and a late follower. */
  const runEnd = (run, end) => {
    if (run.state !== "working") return;
    run.state = end;
    run.halt();
    run.open();
    for (const res of [...run.subs]) res.end();
    run.subs.clear();
  };
  /** One more stream follows `run`: what it wrote so far, then the rest. */
  const follow = (st, run, res) => {
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
    for (const f of run.frames) res.write(f);
    if (run.state !== "working") return res.end();
    run.subs.add(res);
    res.on("close", () => {
      if (res.writableEnded || !run.subs.has(res)) return;
      run.subs.delete(res);
      if (run.state !== "working") return;
      st.aborted += 1;
      // With no one following, the answer is dropped (nothing is stored) unless runs outlive their streams.
      if (!st.runsSurviveClose && run.subs.size === 0 && !run.finishing) {
        run.state = "dropped";
        st.runs = st.runs.filter((r) => r !== run);
        run.halt();
        run.open();
      }
    });
  };

  /** POST /v1/threads/{id}/ask: starts a run (409 `already_asking`, 429 `too_many_running`) and follows it. */
  async function runAsk(req, res, question, who, thread, askedFiles = []) {
    const st = state;
    if (st.runs.some((r) => r.thread === thread.id && r.person === who && r.state === "working"))
      return err(res, 409, "already_asking", "you are already asking in this thread; wait for the answer or stop it");
    const working = st.runs.filter((r) => r.person === who && r.state === "working").length;
    if (working >= st.maxRuns)
      return err(res, 429, "too_many_running", `you already have ${working} answers running, the most at once; wait for one to finish or stop one`);
    let halt, open;
    const halted = new Promise((r) => { halt = r; });
    const gate = new Promise((r) => { open = r; });
    const run = {
      thread: thread.id, person: who, message: question, started_at: new Date().toISOString(), state: "working", turn: null,
      finishing: false, frames: [], subs: new Set(), halt, open, gate, halted,
      holdAt: st.runHold ? (st.runHold.finishing ? "finishing" : "answer") : null,
    };
    st.runs.push(run);
    follow(st, run, res);
    const gone = () => run.state !== "working";
    const until = (p) => Promise.race([p, halted]);

    const basePlan = planFor(question, thread);
    // Answers carry the model that wrote them (spec 0038); seeded older turns do not.
    const read = (thread.files ?? []).map((id) => st.files.find((f) => f.id === id)).filter((f) => f && !f.erased && f.extraction.state === "done");
    const withModel = basePlan.terminal.event === "answer"
      ? { ...basePlan, terminal: { event: "answer", data: { ...basePlan.terminal.data, model: modelUsed() } } }
      : basePlan;
    // Attached files that were read: the answer cites them as [A1] and names them (spec 0052).
    const plan = withModel.terminal.event === "answer" && read.length > 0
      ? { ...withModel, terminal: { event: "answer", data: { ...withModel.terminal.data, text: `${withModel.terminal.data.text}\n\nThe attached file says: ${read[0].text.split("\n")[0]} [A1]`, attachments_used: read.map((f) => f.name) } } }
      : withModel;
    const step = async () => { if (eventDelayMs) await until(wait(eventDelayMs)); };
    await runWrite(run, "ack", { text: plan.ack });
    if (!plan.early) await until(toolsGate); // paused here until the test releases it
    for (const [name, detail] of plan.tools) {
      await step();
      if (gone()) return;
      await runWrite(run, "tool", { tool: name, detail });
    }
    if (!plan.early) { await until(answerGate); await step(); }
    if (run.holdAt === "answer") await until(gate);
    if (st.answerDelayMs > 0) await until(wait(st.answerDelayMs));
    if (gone()) return;
    // From here the turn is being saved: a stop is refused with 409 `finishing`, and nothing drops it.
    run.finishing = true;
    if (run.holdAt === "finishing") await gate;
    if (run.state !== "working") return;
    await runWrite(run, plan.terminal.event, plan.terminal.data, plan.terminal.event === "answer");
    if (plan.store !== false) {
      let capture = null;
      if (plan.capture) {
        capture = { id: `cap-${turnSeq}`, turn: "", text: plan.capture, kind: "statement", claim: null, status: "offered" };
      }
      const turn = storedTurn(thread.turns.length, who, question, plan, 0, { ...(capture ? { capture } : {}), fileIds: askedFiles });
      if (capture) capture.turn = turn.id;
      turn.at = new Date().toISOString();
      thread.turns.push(turn);
      thread.updated = turn.at;
      run.turn = turn.id;
      // The server names a thread after its first message, trimmed to 80 characters.
      if (!thread.title) thread.title = question.trim().slice(0, 80);
      if (capture) st.proposals[capture.id] = { ...capture, thread: thread.id, turn: turn.id };
      if (plan.memory && st.memoryEnabled) {
        st.memories.push({ id: `mem-${memorySeq++}`, kind: plan.memory.kind, text: plan.memory.text, from_thread: thread.id, created_at: turn.at, updated_at: turn.at });
      }
      await runWrite(run, "turn", readerTurn(thread, turn, who));
      if (capture) await runWrite(run, "capture", capture);
    }
    runEnd(run, plan.terminal.event === "error" ? "error" : "done");
  }

  const runInfo = (r) => ({ thread: r.thread, started_at: r.started_at, state: r.state, turn: r.turn, message: r.message });

  const SESSION_COOKIE = "ko_session=mock-session";

  /** `/auth/*` as the server answers it (crates/api/src/signin.rs): config, login, logout. */
  async function authRoutes(req, res, url) {
    const a = state.auth;
    const body = req.method === "GET" ? undefined : await readBody(req);
    state.log.push({ method: req.method, path: url.pathname + url.search, body, auth: "", header: req.headers["x-requested-with"] ?? null });
    if (url.pathname === "/auth/config" && req.method === "GET")
      return json(res, 200, { oidc: a.oidc, provider_name: a.oidc ? a.name : null, dev_tokens: a.devTokens, ...(a.magic ? { magic_link: true } : {}) });
    if (url.pathname.startsWith("/auth/magic/")) {
      const done = handleMagic({ req, url, body, state, res, json, err, tokens: TOKENS, setCookie: (c) => res.setHeader("set-cookie", c) });
      if (done !== false) return;
    }
    if (url.pathname === "/auth/login" && req.method === "GET") {
      const to = url.searchParams.get("return_to") ?? "/";
      if (!/^\/(?![/\\])[^\s\\]*$/.test(to)) return err(res, 400, "bad_request", "return_to must be a path on this site");
      a.popups += 1;
      if (a.refuse) {
        res.writeHead(302, { location: `/?signin_error=${a.refuse}` });
        return res.end();
      }
      a.session = true;
      res.writeHead(302, { location: to, "set-cookie": `${SESSION_COOKIE}; Path=/; HttpOnly; SameSite=Lax` });
      return res.end();
    }
    if (url.pathname === "/auth/logout" && req.method === "POST") {
      if (req.headers["x-requested-with"] !== "ko") return err(res, 403, "csrf", "cross-site request refused");
      a.session = false;
      res.writeHead(204, { "set-cookie": "ko_session=; Path=/; HttpOnly; Max-Age=0" });
      return res.end();
    }
    return err(res, 404, "not_found", "not found");
  }

  // --- Interview work (spec 0062) --------------------------------------------------------
  const ivWaiters = [];
  const ivWake = () => { for (const w of ivWaiters.splice(0)) w(); };
  const ivUnanswered = (iv) => iv.transcript.map((e, i) => (e.speaker === "interviewee" && iv.transcript[i + 1]?.speaker !== "interviewer" ? i : -1)).filter((i) => i >= 0);
  const ivPending = (iv) => ivUnanswered(iv).length + (iv.finishRequested && iv.status !== "completed" ? 1 : 0);
  const ivSettled = (iv) => iv.work.state === "done" || iv.work.state === "failed";
  const ivBody = (iv) => {
    const said = iv.transcript.filter((e) => e.speaker === "interviewer");
    const last = said.at(-1);
    return {
      id: iv.id, topic: iv.topic, mode: "text", status: iv.status, language: iv.language, created_at: "2026-12-02T09:00:00Z",
      replies: iv.transcript.filter((e) => e.speaker === "interviewee").length, transcript: iv.transcript,
      interviewer: last?.text ?? null, done: !!iv.done, finishing: iv.finishRequested && iv.work.state !== "done", work: iv.work,
    };
  };
  /** Does the work of one interview now: answers every reply in order, then finishes. */
  const ivProcess = (iv) => {
    if (state.ivwork.fail) {
      iv.work = { state: "failed", pending: ivPending(iv), error: "The interviewer could not get an answer from the language model. Your replies are saved." };
      return ivWake();
    }
    for (const at of ivUnanswered(iv).reverse()) {
      const n = iv.transcript.slice(0, at + 1).filter((e) => e.speaker === "interviewee").length;
      const lines = iv.lines ?? ["And what happens after that?"];
      iv.transcript.splice(at + 1, 0, { speaker: "interviewer", text: iv.nextLine ?? lines[Math.min(n - 1, lines.length - 1)] });
      iv.nextLine = undefined;
      iv.done = iv.lines !== null && iv.lines !== undefined && n >= lines.length;
    }
    if (iv.finishRequested) { iv.status = "completed"; const row = state.interviews.find((x) => x.id === iv.id); if (row) { row.status = "completed"; row.resumable = false; } }
    iv.work = { state: "done", pending: 0, error: null };
    ivWake();
  };
  const ivQueued = (res, iv) => {
    if (ivPending(iv) === 0) { iv.work = { state: "done", pending: 0, error: null }; return json(res, 200, ivBody(iv)); }
    iv.work = { state: "queued", pending: ivPending(iv), error: null };
    if (state.ivwork.sync) { ivProcess(iv); return json(res, 200, ivBody(iv)); }
    if (!state.ivwork.hold) setTimeout(() => ivProcess(iv), 40);
    else iv.work = { state: "running", pending: ivPending(iv), error: null };
    const body = ivBody(iv);
    body.interviewer = null;
    return json(res, 202, body);
  };

  async function api(req, res, url) {
    const auth = (req.headers.authorization || "").replace(/^Bearer /, "");
    // A one-time download link (spec 0065): the browser opens it without any credential.
    const ticketed = req.method === "GET" && !auth && url.searchParams.get("ticket") && /^\/v1\/files\/([^/]+)\/content$/.exec(url.pathname);
    if (ticketed) {
      state.log.push({ method: req.method, path: url.pathname + url.search, body: undefined, auth, cookie: false, header: null });
      const t = state.tickets.get(url.searchParams.get("ticket"));
      state.tickets.delete(url.searchParams.get("ticket"));
      const f = state.files.find((x) => x.id === ticketed[1]);
      if (!t || t.item !== ticketed[1] || !f || f.erased) return err(res, 401, "unauthorized", "missing or invalid bearer token");
      res.writeHead(200, { "content-type": "application/octet-stream", "content-disposition": `attachment; filename="${f.name}"`, "x-content-type-options": "nosniff" });
      return res.end(f.bytes);
    }
    const body = req.method === "GET" ? undefined : await readBody(req);
    const cookie = (req.headers.cookie || "").split(/;\s*/).includes(SESSION_COOKIE) && state.auth.session;
    state.log.push({ method: req.method, path: url.pathname + url.search, body, auth, cookie: !!cookie, header: req.headers["x-requested-with"] ?? null, ifMatch: req.headers["if-match"] ?? null });
    // A request with a cookie session needs the CSRF header when it changes state, as on the server.
    if (!auth && cookie && req.method !== "GET" && req.headers["x-requested-with"] !== "ko")
      return err(res, 403, "csrf", "cross-site request refused");
    const who = TOKENS[auth] ?? (cookie ? (TOKENS[state.auth.person] ?? state.auth.people[state.auth.person]) : undefined);
    if (!who) return err(res, 401, "unauthorized", "missing or invalid bearer token");
    // An erased account (spec 0195): every request, any route, answers 403 `person_erased`, as the server does.
    if (state.personErased) return err(res, 403, "person_erased", "this account was erased");
    const reviewer = who.roles.includes("admin");
    // A new erasure is pending, due `purgeDays` after now (a fixed instant: tests never wait).
    const newErasure = (kind, sources, subject) => {
      const erased_at = "2026-12-03T09:00:00Z";
      const purge = { state: "pending", erased_at, purged_at: null, due_at: new Date(Date.parse(erased_at) + state.purgeDays * 86400000).toISOString() };
      state.erasures.unshift({ commit: `e${state.erasures.length + 1}`, kind, sources, subject, purge });
      return purge;
    };
    const p = url.pathname;
    const m = req.method;

    if (p === "/v1/me" && m === "GET") {
      const { dev, ...rest } = who;
      const named = state.ownNames[who.person];
      const name = named === undefined ? {} : { display_name: named, name_from_email: false };
      return json(res, 200, { ...rest, ...name, ...devMe(state, who), tenant: { slug: "northwind", name: state.tenantName } });
    }
    // A person names themselves (PATCH /v1/me): 400 for an empty name, as the server.
    if (p === "/v1/me" && m === "PATCH") {
      const name = typeof body.display_name === "string" ? body.display_name.trim() : "";
      if (name === "" || [...name].length > 200) return err(res, 400, "bad_request", "name must be 1 to 200 characters without control characters");
      state.ownNames[who.person] = name;
      return json(res, 200, { display_name: name });
    }
    // ---- Spec 0217: a person's own tokens for MCP clients (`state.mcpTokens`, per person; the token is shown once).
    if (p === "/v1/me/mcp-tokens" || p.startsWith("/v1/me/mcp-tokens/")) {
      const mine = ((state.mcpTokens ??= {})[who.person] ??= []);
      if (p === "/v1/me/mcp-tokens" && m === "GET") return json(res, 200, { tokens: mine.map(({ token, ...t }) => t) });
      if (p === "/v1/me/mcp-tokens" && m === "POST") {
        const name = typeof body.name === "string" ? body.name.trim() : "";
        if (name === "" || [...name].length > 60) return err(res, 400, "bad_request", "give the token a name of 1 to 60 characters");
        if (mine.length >= 10) return err(res, 429, "too_many_tokens", "you already have ten tokens; revoke one first");
        const at = "2026-12-14T09:00:00Z";
        const t = { id: `tok-${mine.length + 1}-${Date.now()}`, name, created_at: at, expires_at: "2027-03-14T09:00:00Z", last_used_at: null, token: `ko_mcp_${"x".repeat(36)}${String(mine.length).padStart(7, "0")}` };
        mine.unshift(t);
        return json(res, 201, t);
      }
      const id = decodeURIComponent(p.slice("/v1/me/mcp-tokens/".length));
      if (m === "DELETE") {
        const i = mine.findIndex((t) => t.id === id);
        if (i < 0) return err(res, 404, "not_found", "not found");
        mine.splice(i, 1);
        res.writeHead(204);
        return res.end();
      }
    }
    // Rename the workspace (spec 0185: admin only; a bad name is a 422 with the usual error body).
    if (p === "/v1/tenant" && m === "PATCH") {
      if (!who.can.includes("admin")) return err(res, 403, "forbidden", "only an admin may rename the workspace");
      state.tenantBodies.push(body);
      const name = typeof body.name === "string" ? body.name.trim() : "";
      if (name === "") return err(res, 422, "invalid_name", "the workspace name cannot be empty");
      if ([...name].length > 100) return err(res, 422, "invalid_name", "the workspace name can be at most 100 characters");
      state.tenantName = name;
      return json(res, 200, { slug: "northwind", name });
    }
    // Local mods (spec 0119 serves the switch; the search and node routes are the real server's, trimmed).
    if (p === "/v1/admin/local-mods" && m === "GET") {
      if (state.localModsFail) return err(res, 500, "internal", "something went wrong");
      return json(res, 200, { local_mods: state.localMods });
    }
    if (p === "/v1/search" && m === "GET") {
      const q = (url.searchParams.get("q") ?? "").toLowerCase();
      if (q === "") return err(res, 400, "bad_request", "q must not be empty");
      const all = [
        { id: "n1", type: "Claim", props: { text: "Northwind has 42 active customers" }, labels: [], score: 0.9 },
        { id: "n2", type: "Topic", props: { name: "Renewals" }, labels: [], score: 0.5 },
      ];
      return json(res, 200, { nodes: all.filter((n) => JSON.stringify(n.props).toLowerCase().includes(q)) });
    }
    if (p === "/v1/members" || p.startsWith("/v1/members/")) {
      if (handleMembers({ p, m, body, who, state, res, json, err }) !== false) return;
    }
    if (p.startsWith("/v1/custom/") || p.startsWith("/v1/dev/")) {
      const done = handleCustom({
        p, m, url, body, who, headers: req.headers, state, res,
        json: (status, b) => { json(res, status, b); return true; },
        err: (status, code, message, details) => { err(res, status, code, message, details); return true; },
      });
      if (done) return;
    }

    // --- Model providers (spec 0038) --------------------------------------------------
    if (p === "/v1/models/current" && m === "GET") {
      const used = modelUsed();
      return json(res, 200, { ...used, evaluation: evaluationFor(used.model) });
    }
    if (p.startsWith("/v1/settings/models")) {
      if (!who.can.includes("admin")) return err(res, 403, "forbidden", "only admins can change model settings");
      const ms = state.models;
      if (p === "/v1/settings/models" && m === "GET")
        return json(res, 200, { settings: ms.settings, key_set: ms.keySet, regulated: ms.regulated, source: ms.settings ? "tenant" : "server_default", presets: PRESETS });
      if (p === "/v1/settings/models" && m === "PUT") {
        const preset = PRESETS.find((x) => x.id === body.preset);
        if (!preset) return err(res, 400, "unknown_preset", "unknown provider example");
        if (!body.model || !String(body.model).trim()) return err(res, 400, "bad_request", "the model name must not be empty");
        if (preset.base_url_editable && body.preset !== "self-hosted" && !/^https:\/\//.test(body.base_url ?? ""))
          return err(res, 400, "bad_base_url", "the base URL must start with https://");
        if (ms.regulated && body.preset !== "self-hosted" && body.covered_by_agreement !== true)
          return err(res, 400, "not_permitted_in_regulated_mode", "Regulated workspaces may only use a self-hosted model or a provider covered by an agreement with your organisation.");
        ms.settings = {
          preset: body.preset, base_url: preset.base_url_editable ? body.base_url ?? null : preset.base_url,
          model: String(body.model).trim(), covered_by_agreement: body.covered_by_agreement === true,
          updated_at: new Date().toISOString(), updated_by: who.person,
        };
        if (typeof body.api_key === "string" && body.api_key !== "") { ms.keySet = true; ms.savedKeys.push(body.api_key); }
        return json(res, 200, { settings: ms.settings, key_set: ms.keySet });
      }
      if (p === "/v1/settings/models" && m === "DELETE") {
        ms.settings = null; ms.keySet = false;
        res.writeHead(204); return res.end();
      }
      if (p === "/v1/settings/models/test" && m === "POST") {
        ms.testBodies.push(body);
        const next = ms.testPlan.shift() ?? "ok";
        if (next === "http_429") return err(res, 429, "rate_limited", "one test every five seconds");
        if (next === "ok") return json(res, 200, { ok: true, latency_ms: 820, model_reported: body.model, structured_output: true });
        if (next === "plain") return json(res, 200, { ok: true, latency_ms: 640, model_reported: body.model, structured_output: false });
        return json(res, 200, { ok: false, latency_ms: 300, model_reported: null, structured_output: false, error_kind: next });
      }
    }

    if (p === "/v1/ask" && m === "POST") return ask(req, res, body.question, who.person, null);

    // --- Threads (spec 0033 part A) ---------------------------------------------------
    // A thread the caller is not in does not exist for them: 404, never 403.
    const mine = () => state.threads.filter((t) => hasPerson(t, who.person));
    const noThread = () => err(res, 404, "not_found", "not found");
    if (p === "/v1/threads" && m === "GET")
      return json(res, 200, { threads: mine().filter((t) => !isSide(t)).sort((a, b) => b.updated.localeCompare(a.updated)).map((t) => summary(t, who.person)) });
    if (p === "/v1/threads" && m === "POST") {
      const th = { id: `t-${threadSeq++}`, title: body.title ?? "", owner: who.person, members: {}, turns: [], updated: new Date().toISOString() };
      th.created = th.updated;
      state.threads.push(th);
      return json(res, 201, summary(th, who.person));
    }
    let r;
    if ((r = p.match(/^\/v1\/threads\/([^/]+)$/)) && m === "GET") {
      const th = mine().find((t) => t.id === r[1]);
      return th ? json(res, 200, detail(th, who.person)) : noThread();
    }
    if ((r = p.match(/^\/v1\/threads\/([^/]+)$/)) && (m === "PATCH" || m === "DELETE")) {
      const th = mine().find((t) => t.id === r[1]);
      if (!th) return noThread();
      if (th.owner !== who.person) return err(res, 403, "not_owner", "only the owner can change who is in a thread");
      if (m === "PATCH") {
        if (!body.title || !String(body.title).trim()) return err(res, 400, "bad_request", "title must not be empty");
        th.title = String(body.title).trim().slice(0, 80);
        return json(res, 200, summary(th, who.person));
      }
      state.threads = state.threads.filter((t) => t !== th && !(isSide(t) && t.origin.parent === th.id));
      res.writeHead(204); return res.end();
    }
    if ((r = p.match(/^\/v1\/threads\/([^/]+)\/ask$/)) && m === "POST") {
      const th = mine().find((t) => t.id === r[1]);
      if (!th) return noThread();
      if (roleOf(th, who.person) === "viewer") return err(res, 403, "read_only", "you can read this conversation but not ask in it");
      // Attached files: one the caller cannot read is a 404 before anything is asked.
      const ids = Array.isArray(body.attachments) ? body.attachments : [];
      const unreadable = ids.some((id) => { const f = state.files.find((x) => x.id === id); return !f || !canRead(f, who.person); });
      if (unreadable) return noThread();
      state.attachAsks.push({ thread: th.id, ids });
      th.files = [...new Set([...(th.files ?? []), ...ids])];
      return runAsk(req, res, body.message, who.person, th, ids);
    }
    // Spec 0229: the caller's own runs, working first, then finished newest first.
    if (p === "/v1/runs" && m === "GET") {
      const own = state.runs.filter((r) => r.person === who.person);
      const working = own.filter((r) => r.state === "working");
      const ended = own.filter((r) => r.state !== "working").reverse();
      return json(res, 200, { runs: [...working, ...ended].map(runInfo) });
    }
    if ((r = p.match(/^\/v1\/threads\/([^/]+)\/run$/)) && m === "GET") {
      const run = state.runs.filter((x) => x.thread === r[1] && x.person === who.person).at(-1);
      if (!run) return noThread();
      return follow(state, run, res);
    }
    if ((r = p.match(/^\/v1\/threads\/([^/]+)\/stop$/)) && m === "POST") {
      const run = workingRun(r[1], who.person);
      if (!run) return noThread();
      if (run.finishing) return err(res, 409, "finishing", "the answer is already being saved and will finish");
      state.aborted += 1;
      runWrite(run, "stopped", {});
      runEnd(run, "stopped");
      return json(res, 202, { state: "stopping" });
    }
    // Spec 0231: a side chat on one of a conversation's turns, made by an owner or a participant (a viewer gets 403
    // `read_only`). Its audience is the conversation's; it does not show in the list. 404 for a conversation the caller
    // cannot read, a side chat's own turn, or a turn of another conversation.
    if ((r = p.match(/^\/v1\/threads\/([^/]+)\/sides$/)) && m === "POST") {
      const th = mine().find((t) => t.id === r[1]);
      if (typeof body.turn !== "string" || body.turn === "") return err(res, 400, "bad_request", "turn is required");
      if (!th || isSide(th)) return noThread();
      const at = th.turns.find((t) => t.id === body.turn);
      if (!at || !turnReadable(at, who.person)) return noThread();
      if (roleOf(th, who.person) === "viewer") return err(res, 403, "read_only", "you can read this conversation but not change it");
      (state.sidesOpened ??= []).push({ thread: th.id, turn: body.turn, person: who.person });
      const now = new Date().toISOString();
      const side = { id: `t-${threadSeq++}`, title: "", owner: who.person, members: {}, turns: [], created: now, updated: now,
        origin: { kind: "side", parent: th.id, turn: at.id, at_index: at.index } };
      state.threads.push(side);
      return json(res, 201, { ...summary(side, who.person), role: "owner", origin_kind: "side", origin: detail(side, who.person).origin, turns: 0 });
    }
    // Spec 0231: Bring back posts a summary of the side chat into its main conversation, as a turn there.
    if ((r = p.match(/^\/v1\/threads\/([^/]+)\/bring-back$/)) && m === "POST") {
      const side = mine().find((t) => t.id === r[1]);
      if (!side) return noThread();
      if (!isSide(side)) return err(res, 422, "not_a_side", "this conversation is not a side chat");
      if (roleOf(side, who.person) === "viewer") return err(res, 403, "read_only", "you can read this side chat but not change it");
      const answered = side.turns.filter((t) => t.steps.some((x) => x.event === "answer"));
      if (answered.length === 0 || state.bringNothing) return err(res, 422, "nothing_to_bring", "there is nothing in this side chat to bring back");
      const parent = audienceOf(side);
      const text = `In a side chat about "${side.turns[0].message}", ${answered.length === 1 ? "one answer" : `${answered.length} answers`} came out of it: ` +
        `${answered.at(-1).steps.find((x) => x.event === "answer").data.text.replace(/\s*\[\d+\]/g, "").split("\n")[0]}`;
      // The shape of crates/api `turn_json` for a bring-back turn: no message, intent "other", `noted` null, the summary
      // as the one `noted` frame, and `from_side`.
      const turn = { id: `turn-${turnSeq++}`, index: parent.turns.length, asker: who.person, at: new Date().toISOString(), message: "",
        standalone_question: "", intent: "other", noted: null, steps: [{ event: "noted", data: { text, kind: "knowledge" } }], capture: null, rating: null, from_side: { thread: side.id, title: null } };
      parent.turns.push(turn);
      parent.updated = turn.at;
      (state.broughtBack ??= []).push({ side: side.id, parent: parent.id, turn: turn.id });
      return json(res, 201, withFromSide(publicTurn(turn), who.person));
    }
    // Spec 0227: Branch from here and New chat from here. Anyone who can read the thread may fork it (a viewer too); the
    // new thread is the caller's own and private. A branch copies the turns up to the chosen one that the caller can read;
    // a new chat copies none and carries a summary of them. `state.forkNothing` stands for the server finding nothing the
    // caller may take (answers relabelled since, spec 0218): 422 `nothing_to_carry`.
    if ((r = p.match(/^\/v1\/threads\/([^/]+)\/fork$/)) && m === "POST") {
      const th = mine().find((t) => t.id === r[1]);
      if (!th) return noThread();
      if (!["branch", "split"].includes(body.mode)) return err(res, 400, "bad_request", "mode must be branch or split");
      if (typeof body.turn !== "string" || body.turn === "") return err(res, 400, "bad_request", "turn is required");
      const at = th.turns.find((t) => t.id === body.turn);
      if (!at || !turnReadable(at, who.person)) return err(res, 404, "unknown_turn", "not found");
      (state.forks ??= []).push({ thread: th.id, turn: body.turn, mode: body.mode });
      const upTo = th.turns.filter((t) => t.index <= at.index);
      const readable = upTo.filter((t) => turnReadable(t, who.person));
      if (readable.length === 0 || state.forkNothing) return err(res, 422, "nothing_to_carry", "there is nothing here you can carry over");
      const now = new Date().toISOString();
      const fork = { id: `t-${threadSeq++}`, title: "", owner: who.person, members: {}, turns: [], created: now, updated: now,
        origin: { kind: body.mode, parent: th.id, turn: at.id, at_index: at.index } };
      if (body.mode === "branch") {
        fork.turns = readable.map((t, i) => {
          const { clearedFor, ...rest } = t;
          return { ...rest, id: `turn-${turnSeq++}`, index: i, capture: null, rating: null, steps: rest.steps.map((x) => ({ ...x })) };
        });
      } else {
        fork.carried = `The conversation so far was about ${readable.map((t) => `"${t.message.trim().replace(/[.?!]+$/, "")}"`).join(", then ")}. ` +
          "What was recorded was cited with its sources, and any open disagreement was named. The next question can pick up from there " +
          "without repeating what was already established, and anything still uncertain is worth checking again before it is quoted.";
      }
      state.threads.push(fork);
      return json(res, 201, { ...summary(fork, who.person), origin: detail(fork, who.person).origin, carried: body.mode === "branch" ? fork.turns.length : readable.length, left_out: upTo.length - readable.length });
    }
    if ((r = p.match(/^\/v1\/threads\/([^/]+)\/people\/([^/]+)$/))) {
      const th = mine().find((t) => t.id === r[1]);
      if (!th) return noThread();
      if (isSide(th)) return err(res, 409, "side_follows_parent", "a side chat has the people of its conversation");
      if (th.owner !== who.person) return err(res, 403, "not_owner", "only the owner can change who is in a thread");
      if (m === "PUT") {
        if (!PEOPLE.some((x) => x.id === r[2])) return err(res, 404, "unknown_person", "unknown person");
        if (!["viewer", "participant"].includes(body.role)) return err(res, 400, "bad_request", "role must be viewer or participant");
        th.members[r[2]] = body.role;
        return json(res, 200, { person: r[2], role: body.role });
      }
      if (m === "DELETE") { delete th.members[r[2]]; res.writeHead(204); return res.end(); }
    }
    if (p === "/v1/people" && m === "GET") {
      const q = (url.searchParams.get("q") ?? "").toLowerCase();
      return json(res, 200, { people: PEOPLE.filter((x) => x.id !== who.person && x.display_name.toLowerCase().includes(q)) });
    }

    // --- Capture, correction, rating --------------------------------------------------
    if ((r = p.match(/^\/v1\/captures\/([^/]+)\/(save|dismiss)$/)) && m === "POST") {
      const cap = state.proposals[r[1]];
      if (!cap) return err(res, 404, "not_found", "not found");
      if (cap.status !== "offered") return err(res, 409, "already_decided", "this proposal was already decided");
      cap.status = r[2] === "save" ? "saved" : "dismissed";
      for (const th of state.threads) for (const t of th.turns) if (t.capture?.id === cap.id) t.capture.status = cap.status;
      return r[2] === "save" ? json(res, 200, { id: cap.id, status: "saved", source: "src-new" }) : json(res, 200, { id: cap.id, status: "dismissed" });
    }
    if ((r = p.match(/^\/v1\/turns\/([^/]+)\/(corrections|rating)$/))) {
      const found = state.threads.flatMap((th) => th.turns.map((t) => [th, t])).find(([th, t]) => t.id === r[1] && hasPerson(th, who.person));
      if (!found) return err(res, 404, "not_found", "not found");
      const [th, turn] = found;
      if (roleOf(th, who.person) === "viewer") return err(res, 403, "read_only", "you can read this conversation but not change it");
      if (r[2] === "corrections" && m === "POST") {
        const cites = turn.steps.find((s) => s.event === "answer")?.data.citations ?? [];
        const cited = cites.find((c) => c.claim === body.claim);
        if (!cited) return err(res, 400, "not_cited", "that claim is not cited by this turn");
        state.corrections.push({ turn: turn.id, claim: body.claim, correction: body.correction, confidential: body.confidential });
        return json(res, 201, { source: "src-corr", claim: "claim-corr" });
      }
      if (r[2] === "rating" && m === "PUT") {
        if (!["helpful", "not_helpful"].includes(body.rating)) return err(res, 400, "bad_request", "rating must be helpful or not_helpful");
        turn.rating = body.rating;
        state.ratings.push({ turn: turn.id, rating: body.rating, comment: body.comment ?? null });
        return json(res, 200, { turn: turn.id, rating: body.rating });
      }
    }

    // --- Personal memory --------------------------------------------------------------
    if (p === "/v1/memory" && m === "GET") return json(res, 200, { memories: state.memories });
    if (p === "/v1/memory" && m === "POST") {
      if (!["about_me", "preference", "working_context"].includes(body.kind) || !body.text) return err(res, 400, "bad_request", "kind and text are required");
      const now = new Date().toISOString();
      const mem = { id: `mem-${memorySeq++}`, kind: body.kind, text: body.text, from_thread: null, created_at: now, updated_at: now };
      state.memories.push(mem);
      return json(res, 201, mem);
    }
    if (p === "/v1/memory/settings" && m === "GET") return json(res, 200, { enabled: state.memoryEnabled });
    if (p === "/v1/memory/settings" && m === "PUT") { state.memoryEnabled = body.enabled === true; return json(res, 200, { enabled: state.memoryEnabled }); }
    if ((r = p.match(/^\/v1\/memory\/([^/]+)$/))) {
      const mem = state.memories.find((x) => x.id === r[1]);
      if (!mem) return err(res, 404, "not_found", "not found");
      if (m === "PATCH") { mem.text = body.text; mem.updated_at = new Date().toISOString(); return json(res, 200, mem); }
      if (m === "DELETE") { state.memories = state.memories.filter((x) => x.id !== mem.id); res.writeHead(204); return res.end(); }
    }


    // --- The upload vault (spec 0052) -----------------------------------------------------
    const noFile = () => err(res, 404, "not_found", "not found");
    const vaultOff = () => err(res, 501, "no_vault", "this server keeps no uploaded files");
    const fileOf = (id) => { const f = state.files.find((x) => x.id === id); return f && canRead(f, who.person) ? f : null; };
    const placementKind = (pl) => (pl.startsWith("team:") ? "team" : pl.startsWith("interview:") ? "interview" : pl.startsWith("thread:") ? "thread" : pl);
    const itemJson = (f) => ({
      id: f.id, name: f.name, mime: f.mime, size: f.size, uploader: f.uploader, uploader_name: nameOf(f.uploader), mine: f.uploader === who.person,
      placement: f.placement, placement_kind: placementKind(f.placement), labels: f.labels, extraction: f.extraction, uploaded_at: f.uploaded_at,
      ...docFields(f),
    });
    // Spec 0205: a document (or an editable upload) carries its kind, version, whether this person may edit it, and where it came from.
    const docFields = (f) => (f.doc ? { kind: f.doc.kind, version: f.doc.versions.at(-1).n, editable: f.doc.editable !== false && (f.uploader === who.person || who.roles.includes("admin")), origin: originFor(f) } : {});
    // The origin is given only for a conversation this person can read (spec 0211).
    const originFor = (f) => { const o = f.doc?.origin; if (!o) return null; const th = state.threads.find((t) => t.id === o.thread); return th && hasPerson(th, who.person) ? o : null; };
    const conflict409 = (cur) => json(res, 409, { error: "someone saved a newer version first; read it and save again", code: "version_conflict", details: { current: cur }, current: cur });
    const versionRow = (f, v) => ({ n: v.n, author: v.author, author_name: nameOf(v.author), at: v.at, note: v.note ?? null, size: Buffer.byteLength(v.text), current: v.n === f.doc.versions.at(-1).n });
    const pushVersion = (f, text, note, author) => {
      const n = f.doc.versions.at(-1).n + 1;
      f.doc.versions.push({ n, author, at: new Date(Date.UTC(2026, 11, 3, 12, 0, 0) + n * 60000).toISOString(), note: note ?? null, text });
      f.text = text; f.size = Buffer.byteLength(text); f.bytes = Buffer.from(text);
      return n;
    };
    const visibility = (f) => {
      const who1 = f.uploader === who.person ? "Only you" : `Only ${nameOf(f.uploader)}`;
      const base = f.placement === "personal" ? who1 : f.placement === "company" ? "Everyone in the company"
        : f.placement.startsWith("team:") ? "People in the Sales team, and admins" : "Everyone in the company (it was shared in an interview)";
      return { kind: placementKind(f.placement), summary: f.labels.length ? `${base}, and only those cleared for: ${f.labels.join(", ")}` : base };
    };
    if (p.startsWith("/v1/files") || /^\/v1\/(interviews\/[^/]+\/attachments|conflicts\/[^/]+\/evidence)$/.test(p)) {
      if (state.noVault) return vaultOff();
    }
    if (p === "/v1/files" && m === "GET") {
      const sp = url.searchParams;
      const q = (sp.get("q") ?? "").toLowerCase(), own = sp.get("owner"), kind = sp.get("placement");
      // Bad values are a 400 with a plain message, as the server answers (spec 0183).
      const bad = (msg) => err(res, 400, "bad_request", msg);
      if (own && !["mine", "others"].includes(own)) return bad("owner must be mine or others");
      const terms = (sp.get("type") ?? "").split(",").map((t) => t.trim()).filter(Boolean);
      if (terms.some((t) => !FILE_GROUPS.includes(t) && !t.includes("/"))) return bad("type must be a list of pdf, documents, spreadsheets, images, audio or other");
      const when = (n) => { const raw = sp.get(n); if (!raw) return null; const t = Date.parse(raw); return Number.isNaN(t) || !/^\d{4}-\d\d-\d\dT/.test(raw) ? false : t; };
      const since = when("since"), until = when("until");
      if (since === false) return bad("since must be a time such as 2026-12-01T00:00:00Z");
      if (until === false) return bad("until must be a time such as 2026-12-01T00:00:00Z");
      const originThread = sp.get("origin_thread") || null;
      if (originThread) state.originAsked.push(originThread);
      const status = sp.get("status") || null;
      if (status && !["ready", "reading", "failed"].includes(status)) return bad("status must be ready, reading or failed");
      const sort = sp.get("sort") || "newest";
      if (!["newest", "oldest", "name", "size"].includes(sort)) return bad("sort must be newest, oldest, name or size");
      const reading = { ready: "done", reading: "pending", failed: "failed" };
      // Where the words are looked for (spec 0195): every word must be in the name or in the text read from the file.
      const inWhere = state.contentSearch ? (sp.get("in") ?? "all") : "name";
      if (!["all", "name", "content"].includes(inWhere)) return bad("in must be name, content or all");
      const words = q.split(/\s+/).filter(Boolean);
      const inName = (f) => inWhere !== "content" && words.every((w) => f.name.toLowerCase().includes(w));
      const inText = (f) => inWhere !== "name" && f.extraction.state === "done" && words.every((w) => (f.text ?? "").toLowerCase().includes(w));
      const rows = state.files.filter((f) => canRead(f, who.person))
        .filter((f) => words.length === 0 || inName(f) || inText(f))
        .filter((f) => !own || (own === "mine" ? f.uploader === who.person : f.uploader !== who.person))
        .filter((f) => !kind || placementKind(f.placement) === kind)
        .filter((f) => terms.length === 0 || terms.some((t) => (t.includes("/") ? f.mime.startsWith(t) : fileGroup(f.mime, f.name) === t)))
        .filter((f) => since === null || Date.parse(f.uploaded_at) >= since)
        .filter((f) => until === null || Date.parse(f.uploaded_at) < until)
        .filter((f) => !status || f.extraction.state === reading[status])
        // Spec 0211: `origin_thread=<id>` lists the documents made from that conversation (none for one this person cannot read).
        .filter((f) => !originThread || (f.doc?.origin?.thread === originThread && originFor(f) !== null));
      const byTime = (a, b) => a.uploaded_at.localeCompare(b.uploaded_at) || a.id.localeCompare(b.id);
      const order = { newest: (a, b) => byTime(b, a), oldest: byTime,
        name: (a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()) || a.id.localeCompare(b.id),
        size: (a, b) => b.size - a.size || b.id.localeCompare(a.id) }[sort];
      rows.sort(order);
      const limit = Number(sp.get("limit") || 50);
      const start = Number(sp.get("cursor") || 0);
      const page = rows.slice(start, start + limit);
      state.filesAsked.push({ q, n: rows.length });
      // A test can hold the answer to one search (`state.holdFiles = "<q>"`) until `releaseFiles()`:
      // a late answer to an old search must not be shown.
      if (state.holdFiles !== null && state.holdFiles === q) await state.heldFiles;
      // What matched, for a row: the name, or a passage of the text around the first word.
      const matchOf = (f) => {
        if (!state.contentSearch || words.length === 0) return {};
        if (inName(f)) return { match: { in: "name", snippet: f.name } };
        const t = (f.text ?? "").replace(/\s+/g, " ");
        const at = Math.max(0, t.toLowerCase().indexOf(words[0]));
        const from = Math.max(0, at - 40), to = Math.min(t.length, at + 80);
        return { match: { in: "content", snippet: `${from > 0 ? "…" : ""}${t.slice(from, to)}${to < t.length ? "…" : ""}` } };
      };
      return json(res, 200, { items: page.map((f) => ({ ...itemJson(f), ...matchOf(f) })), next_cursor: start + limit < rows.length ? String(start + limit) : null, total: rows.length });
    }
    // A person may only put on a file labels they are cleared for (as the server does, spec 0065):
    // admins and leads hold "confidential" and nothing else.
    const notHeld = (labels) => labels.find((l) => !(l === "confidential" && who.roles.some((x) => x === "admin" || x === "lead")));
    const LABEL_REFUSAL = "you are not cleared for that label, so you cannot put it on a file (the file would be hidden from you too); ask someone who is cleared, such as a lead or an admin";
    if (p === "/v1/files" && m === "POST") {
      const parts = parseMultipart(req.rawBuffer ?? Buffer.alloc(0), req.headers["content-type"]);
      if (!parts) return err(res, 415, "unsupported_media_type", "send the file as multipart form data");
      const file = parts.find((x) => x.name === "file");
      if (!file) return err(res, 400, "bad_request", "the form has no `file` field with the file to upload");
      const field = (n) => parts.find((x) => x.name === n)?.data.toString("utf8");
      const asked = (field("labels") ?? "").split(",").map((l) => l.trim()).filter(Boolean);
      if (notHeld(asked) !== undefined) return err(res, 403, "label_not_held", LABEL_REFUSAL);
      state.uploads.push({ name: file.filename, type: file.type, bytes: file.data.length, placement: field("placement"), labels: field("labels") ?? null, auth: auth ?? "cookie", header: req.headers["x-requested-with"] ?? null });
      if (/oversize/i.test(file.filename)) return err(res, 413, "file_too_large", "the file is larger than the limit of 25 MB", { limit: 25 * 1024 * 1024 });
      if (/quota/i.test(file.filename)) return err(res, 429, "quota_exceeded", "this workspace has reached its storage limit for uploaded files; erase a file you no longer need or ask an admin to raise the limit");
      const placement = field("placement") || "personal";
      const dup = state.files.find((f) => !f.erased && f.uploader === who.person && f.placement === placement && Buffer.compare(f.bytes, file.data) === 0);
      if (dup) return json(res, 200, { ...itemJson(dup), duplicate: true });
      const name = file.filename || "untitled";
      const pending = /pending/i.test(name);
      const extraction = pending ? { state: "pending" } : /\.(png|jpg)$/i.test(name) ? { state: "none", why: "no text found in the image" }
        : /broken/i.test(name) ? { state: "failed", why: "the file is damaged" } : { state: "done", chars: file.data.length, parts: 1 };
      const f = { id: `f-${state.fileSeq++}`, name, mime: file.type || "application/octet-stream", uploader: who.person, placement, size: file.data.length,
        labels: (field("labels") ?? "").split(",").map((l) => l.trim()).filter(Boolean), uploaded_at: new Date().toISOString(), extraction,
        text: extraction.state === "done" ? file.data.toString("utf8") : null, perceptions: [], knowledge: [], bytes: file.data };
      state.files.push(f);
      return json(res, 201, { ...itemJson(f), duplicate: false });
    }
    if (p === "/v1/files/documents" && m === "POST") {
      if (!["markdown", "table", "chart"].includes(body.kind)) return err(res, 400, "bad_request", "kind must be markdown, table or chart");
      if (typeof body.name !== "string" || body.name.trim() === "") return err(res, 400, "bad_request", "the document needs a name");
      if (body.kind === "chart") { try { JSON.parse(body.text); } catch (_) { return err(res, 422, "invalid_chart", "the text of a chart must be one chart"); } }
      if (body.origin && !state.threads.some((t) => t.id === body.origin.thread)) return err(res, 422, "unknown_origin", "that conversation or message does not exist, or you may not read it");
      const asked = body.labels ?? [];
      if (notHeld(asked) !== undefined) return err(res, 403, "label_not_held", LABEL_REFUSAL);
      state.docBodies = [...(state.docBodies ?? []), body];
      const ext = { markdown: "md", table: "csv", chart: "chart.json" }[body.kind];
      const name = /\.[a-z]+$/i.test(body.name) ? body.name : `${body.name}.${ext}`;
      const text = String(body.text ?? "");
      const f = { id: `f-${state.fileSeq++}`, name, mime: { markdown: "text/markdown", table: "text/csv", chart: "application/json" }[body.kind], uploader: who.person,
        placement: body.placement || "personal", size: Buffer.byteLength(text), labels: asked, uploaded_at: new Date().toISOString(), extraction: { state: "done", chars: text.length, parts: 1 },
        text, perceptions: [], knowledge: [], bytes: Buffer.from(text),
        doc: { kind: body.kind, origin: body.origin ?? null, versions: [{ n: 1, author: who.person, at: new Date().toISOString(), note: body.note ?? null, text }] } };
      state.files.push(f);
      return json(res, 201, { ...itemJson(f), work: null });
    }
    if ((r = p.match(/^\/v1\/files\/([^/]+)\/(text|versions)(?:\/(\d+)(?:\/(restore))?)?$/)) && (r[2] === "versions" || m === "PUT")) {
      const f = fileOf(r[1]);
      if (!f) return noFile();
      if (!f.doc) return err(res, 422, "not_editable", "this file cannot be edited as text");
      const mayEdit = f.uploader === who.person || reviewer;
      const cur = f.doc.versions.at(-1).n;
      if (r[2] === "text") {
        if (!mayEdit || f.doc.editable === false) return err(res, 422, "not_editable", "only the owner or an admin can edit this");
        if (typeof body.text !== "string" || !Number.isInteger(body.base_version)) return err(res, 400, "bad_request", "send text and base_version");
        if (body.note && String(body.note).length > 200) return err(res, 422, "note_too_long", "the note is too long");
        if (body.base_version !== cur) return conflict409(cur);
        if (f.doc.kind === "chart") { try { JSON.parse(body.text); } catch (_) { return err(res, 422, "invalid_chart", "the text of a chart must be one chart"); } }
        state.saves = [...(state.saves ?? []), { id: f.id, base: body.base_version, note: body.note ?? null }];
        pushVersion(f, body.text, body.note, who.person);
        return json(res, 200, { ...itemJson(f), work: null });
      }
      if (r[3] === undefined && m === "GET") return json(res, 200, { versions: [...f.doc.versions].reverse().filter((v) => !v.gone).map((v) => versionRow(f, v)) });
      const v = f.doc.versions.find((x) => x.n === Number(r[3]));
      if (!v) return err(res, 404, "not_found", "there is no such version");
      if (v.gone) return err(res, 410, "version_gone", "that version is no longer kept");
      if (r[4] === "restore" && m === "POST") {
        if (!mayEdit) return err(res, 422, "not_editable", "only the owner or an admin can edit this");
        if (body.base_version !== cur) return conflict409(cur);
        pushVersion(f, v.text, `Restored from version ${v.n}`, who.person);
        return json(res, 200, { ...itemJson(f), work: null });
      }
      if (r[4] === undefined && m === "GET") return json(res, 200, { ...versionRow(f, v), text: v.text });
    }
    if ((r = p.match(/^\/v1\/files\/([^/]+)(?:\/(text|content|download-link|perceptions|share|labels))?$/))) {
      const f = fileOf(r[1]);
      if (!f) return noFile();
      const sub = r[2];
      const manage = f.uploader === who.person || reviewer;
      if (!sub && m === "GET") {
        const attached = [];
        for (const th of state.threads) if ((th.files ?? []).includes(f.id) && hasPerson(th, who.person)) attached.push({ kind: "thread", id: th.id, label: th.title });
        for (const [iv, ids] of Object.entries(state.interviewFiles)) if (ids.includes(f.id)) attached.push({ kind: "interview", id: iv, label: state.interviews.find((x) => x.id === iv)?.topic ?? iv });
        return json(res, 200, { ...itemJson(f), visibility: visibility(f),
          perceptions: f.perceptions.map((v) => ({ id: v.id, author: v.author, author_name: nameOf(v.author), mine: v.author === who.person, text: v.text, at: v.at })),
          attached_to: attached, knowledge: f.knowledge, can_share: manage && f.placement !== "company", can_relabel: manage, can_erase: manage });
      }
      if (sub === "text" && m === "GET") return json(res, 200, { id: f.id, extraction: f.extraction, text: f.text, ...docFields(f) });
      if (sub === "download-link" && m === "POST") {
        const ticket = `t-${state.tickets.size + 1}-${f.id}`;
        state.tickets.set(ticket, { item: f.id, person: who.person });
        return json(res, 200, { url: `/v1/files/${f.id}/content?ticket=${ticket}`, expires_in_seconds: 60 });
      }
      if (sub === "content" && m === "GET") {
        return sendBytes(req, res, f, { "content-type": "application/octet-stream", "content-disposition": `attachment; filename="${f.name}"`, "x-content-type-options": "nosniff" });
      }
      if (sub === "perceptions" && m === "POST") {
        if (!body.text || !String(body.text).trim()) return err(res, 400, "bad_request", "your view must not be empty");
        state.perceptionBodies = [...(state.perceptionBodies ?? []), body];
        f.perceptions.push({ id: `view-${f.perceptions.length + 10}`, author: who.person, text: body.text, at: new Date().toISOString() });
        return json(res, 201, { id: `view-${f.perceptions.length + 9}`, item: f.id });
      }
      if (sub === "share" && m === "POST") {
        if (!manage) return err(res, 403, "forbidden", "not permitted");
        const rank = (pl) => (pl === "company" ? 2 : pl.startsWith("team:") ? 1 : 0);
        if (rank(body.placement) <= rank(f.placement)) return err(res, 409, "not_wider", "sharing can only widen who sees a file");
        f.placement = body.placement;
        state.shares = [...(state.shares ?? []), { id: f.id, to: body.placement }];
        return json(res, 200, itemJson(f));
      }
      if (sub === "labels" && m === "PUT") {
        if (!manage) return err(res, 403, "forbidden", "not permitted");
        if (notHeld((body.labels ?? []).filter((l) => !f.labels.includes(l))) !== undefined) return err(res, 403, "label_not_held", LABEL_REFUSAL);
        f.labels = body.labels ?? [];
        return json(res, 200, itemJson(f));
      }
      if (!sub && m === "DELETE") {
        if (!manage) return err(res, 403, "forbidden", "not permitted");
        f.erased = true; f.bytes = Buffer.alloc(0); f.text = null;
        const retracted = f.knowledge.map((k) => k.id);
        f.knowledge = [];
        state.erasedFiles = [...(state.erasedFiles ?? []), f.id];
        const purge = newErasure("file", [`src-${f.id}`], f.id);
        return json(res, 200, { id: f.id, erased: true, sources_erased: 1, retracted_claims: retracted, purge, purge_days: state.purgeDays });
      }
    }
    if ((r = p.match(/^\/v1\/interviews\/([^/]+)\/attachments$/))) {
      const row = state.interviews.find((x) => x.id === r[1] || (r[1] === "iv-1" && x.id === "iv-act"));
      if (!row || row.interviewee !== who.person) return noFile();
      const key = r[1];
      if (m === "POST") {
        const f = fileOf(body.item);
        if (!f) return noFile();
        state.interviewFiles[key] = [...new Set([...(state.interviewFiles[key] ?? []), f.id])];
        return json(res, 201, chip(f));
      }
      if (m === "GET") return json(res, 200, chipsFor(state.interviewFiles[key] ?? [], who.person));
    }
    if ((r = p.match(/^\/v1\/conflicts\/([^/]+)\/evidence$/)) && m === "POST") {
      const c = state.conflicts.find((x) => x.id === r[1]);
      const f = fileOf(body.item);
      if (!c || !f) return noFile();
      const key = body.side ? `${c.id}:${body.side}` : c.id;
      state.conflictFiles[key] = [...new Set([...(state.conflictFiles[key] ?? []), f.id])];
      return json(res, 201, chip(f));
    }

    // --- Spec 0048 ----------------------------------------------------------------------
    if (p === "/v1/interviews" && m === "GET") {
      const rows = state.interviews.map((r) => (r.own && r.interviewee === who.person ? r : { ...r, own: false, resumable: false }));
      return json(res, 200, { interviews: rows.filter((r) => r.own || reviewer) });
    }
    // Interviews (specs 0048 and 0062): start is immediate; reply and complete store and queue.
    if ((r = p.match(/^\/v1\/interviews\/(iv-1|iv-act|iv-sched)$/)) && m === "GET") {
      const iv = state.ivs[r[1]];
      if (!iv || iv.interviewee !== undefined && iv.interviewee !== who.person) return err(res, 404, "not_found", "not found");
      const wait = Math.min(Number(url.searchParams.get("wait") || 0), 1.5) * 1000;
      if (wait > 0 && !ivSettled(iv)) await new Promise((done) => { const t = setTimeout(done, wait); ivWaiters.push(() => { clearTimeout(t); done(); }); });
      return json(res, 200, ivBody(iv));
    }
    if ((r = p.match(/^\/v1\/interviews\/(iv-1|iv-act|iv-sched)\/(start|reply|voice|complete|retry)$/)) && m === "POST") {
      const iv = state.ivs[r[1]];
      const row = state.interviews.find((x) => x.id === r[1]);
      if (!iv) return err(res, 404, "not_found", "not found");
      if (r[2] === "start") {
        iv.status = "active"; if (row) row.status = "active";
        const text = r[1] === "iv-1"
          ? "Thanks for making time. Let's start with the basics: how does Contoso usually pay its invoices, and who do you deal with there?"
          : "Let's pick the returns policy apart: who decides when a return is refused?";
        iv.transcript.push({ speaker: "interviewer", text });
        return json(res, 200, { interviewer: text, done: false });
      }
      if (r[2] === "reply") {
        if (iv.finishRequested || iv.status === "completed") return err(res, 409, "wrong_status", "the interview is not in a status that allows this");
        iv.transcript.push({ speaker: "interviewee", text: body.text });
        if (r[1] === "iv-1") state.interviewReplies += 1;
        if (row) row.replies += 1;
        return ivQueued(res, iv);
      }
      if (r[2] === "complete") {
        iv.finishRequested = true;
        return ivQueued(res, iv);
      }
      if (r[2] === "retry") return ivQueued(res, iv);
      // voice: the recording is the body (still answered in the request).
      const type = String(req.headers["content-type"] ?? "").split(";")[0];
      state.voice.uploads.push({ id: row.id, type, bytes: req.rawBytes, query: url.search });
      if (!type.startsWith("audio/")) return err(res, 415, "unsupported_audio", "this audio type is not supported");
      if (!state.voice.available) return err(res, 501, "voice_unavailable", "this server has no speech-to-text provider configured");
      // Spec 0065: the transcript is the stored reply and the answer is queued like a text reply.
      row.replies += 1;
      iv.transcript.push({ speaker: "interviewee", text: "They usually pay in 45 days." });
      const heard = { text: "They usually pay in 45 days.", language: "en" };
      iv.nextLine = "Thanks. Who approves the exceptions?";
      const wait = Math.min(Number(url.searchParams.get("wait") || 0), 1.5) * 1000;
      iv.work = { state: "queued", pending: ivPending(iv), error: null };
      if (!state.ivwork.hold) setTimeout(() => ivProcess(iv), 40);
      if (wait > 0 && !state.ivwork.hold) await new Promise((done) => { const t = setTimeout(done, wait); ivWaiters.push(() => { clearTimeout(t); done(); }); });
      const settled = ivSettled(iv);
      const out = ivBody(iv);
      const spoken = settled && state.voice.withAudio;
      return json(res, settled ? 200 : 202, {
        ...out, conversation: out.transcript, transcript: heard, interviewer: settled ? out.interviewer : null,
        audio: spoken ? tinyWavBase64() : null, audio_mime: spoken ? "audio/wav" : null,
      });
    }
    if (p === "/v1/speech/transcribe" && m === "POST") {
      // Spec 0213: speech into the composer. Nothing is stored; the upload is kept for the tests.
      const type = String(req.headers["content-type"] ?? "").split(";")[0].trim().toLowerCase();
      state.voice.speech.push({ type, bytes: req.rawBytes, body: req.rawBuffer });
      if (!type.startsWith("audio/")) return err(res, 415, "unsupported_audio", "this audio type is not supported");
      if (!state.voice.available) return err(res, 501, "voice_unavailable", "voice isn't set up for this workspace yet");
      if (!req.rawBytes) return err(res, 422, "nothing_heard", "nothing was heard in the recording");
      if (state.voice.speechDelay) await new Promise((done) => setTimeout(done, state.voice.speechDelay));
      // `speechError`: [status, code, message], answered once (the provider is down, then back).
      const failure = state.voice.speechError;
      if (failure) { state.voice.speechError = null; return err(res, ...failure); }
      return json(res, 200, { text: state.voice.spoken, language: "en" });
    }
    if ((r = p.match(/^\/v1\/sources\/([^/]+)$/)) && m === "DELETE") {
      // A member may erase what they wrote ("s1"); an admin any source.
      if (!reviewer && r[1] !== "s1") return err(res, 404, "not_found", "not found");
      const already = state.erased.includes(r[1]);
      if (!already) state.erased.push(r[1]);
      const purge = newErasure("source", [r[1]], null);
      return json(res, 200, { source: r[1], already_erased: already, retracted_claims: already ? [] : ["claim-a"], purge, purge_days: state.purgeDays });
    }
    if (p === "/v1/admin/erasures" && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      return json(res, 200, { purge_days: state.purgeDays, erasures: state.erasures });
    }
    if (p === "/v1/roles" && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      return json(res, 200, { roles: state.roles });
    }
    if ((r = p.match(/^\/v1\/roles\/([^/]+)\/clearances$/)) && m === "PUT") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const role = state.roles.find((x) => x.name === decodeURIComponent(r[1]));
      if (!role) return err(res, 404, "not_found", "not found");
      state.clearanceBodies.push(body);
      if ((body.clearances ?? []).includes("internal")) return err(res, 400, "bad_request", "the system label cannot be granted to a role");
      role.clearances = body.clearances ?? [];
      return json(res, 200, { role: role.name, clearances: role.clearances });
    }
    if (p === "/v1/audit" && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const all = Array.from({ length: 5 }, (_, i) => ({
        id: hex(100 + i), at: new Date(Date.UTC(2026, 11, 3 - i, 12)).toISOString(), actor: { person: "person-lea" }, cause: "human",
        message: ["audit: audit_export", "role clearances: member", "erase source", "audit: reindex", "audit: slack_team"][i],
      }));
      const since = url.searchParams.get("since"), until = url.searchParams.get("until"), cursor = url.searchParams.get("cursor");
      let rows = all.filter((e) => (!since || e.at >= since) && (!until || e.at < until));
      if (cursor) rows = rows.slice(rows.findIndex((e) => e.id === cursor) + 1);
      const size = Math.min(Number(url.searchParams.get("limit") || 100), state.auditPageSize);
      const page = rows.slice(0, size);
      const headers = { "content-type": "application/x-ndjson" };
      if (rows.length > size) headers["x-next-cursor"] = page.at(-1).id;
      res.writeHead(200, headers);
      return res.end(page.map((e) => JSON.stringify(e) + "\n").join(""));
    }
    if (p === "/v1/admin/reindex" && m === "POST") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      state.reindexJobs += 1;
      return json(res, 202, { job: state.reindexJobs, index: true });
    }

    if (p === "/v1/interviews" && m === "POST") {
      state.ivs["iv-1"] = { id: "iv-1", topic: body.topic, status: "scheduled", language: body.language ?? "en", interviewee: who.person, transcript: [], finishRequested: false, work: { state: "done", pending: 0, error: null }, lines: IV1_LINES };
      return json(res, 201, { id: "iv-1", status: "scheduled", topic: body.topic, mode: "text", language: body.language ?? "en" });
    }

    if (p === "/v1/questions" && m === "GET") {
      const first = [
        ["What are Fabrikam's payment terms?", "claim-a"],
        ["Who owns the Meridian renewal?", null],
        ["Which suppliers deliver the frozen range?", null],
        ["How long does the credit check normally take?", null],
        ["What happens when a delivery is refused at the dock?", null],
      ];
      const questions = Array.from({ length: 2000 }, (_, i) => ({
        id: `q-${i}`,
        text: i < first.length ? first[i][0] : `Question ${i}: what is the term for supplier ${i}?`,
        status: "open", priority: 3, score: 2000 - i, asks: 1,
        target: i < first.length ? first[i][1] : null,
      }));
      return json(res, 200, { questions });
    }

    // Spec 0201: `count=1` is `{ open }`; the list takes `limit` (1..200, default 50) and `cursor` (opaque: here `o<offset>`)
    // and sends `next_cursor` only while more follow.
    if (p === "/v1/conflicts" && m === "GET" && url.searchParams.get("count") === "1")
      return json(res, 200, { open: state.conflicts.filter((c) => c.status === "open").length });
    if (p === "/v1/conflicts" && m === "GET") {
      const closed = url.searchParams.get("include") === "closed";
      const limit = url.searchParams.has("limit") ? Number(url.searchParams.get("limit")) : 50;
      if (!Number.isInteger(limit) || limit < 1) return err(res, 400, "bad_request", "limit must be a positive number");
      const cur = url.searchParams.get("cursor");
      if (cur !== null && !/^o\d+$/.test(cur)) return err(res, 400, "bad_request", "bad cursor");
      const at = cur === null ? 0 : Number(cur.slice(1));
      const all = state.conflicts.filter((c) => (closed ? c.status !== "open" : c.status === "open"));
      const page = all.slice(at, at + Math.min(limit, 200));
      const out = {
        conflicts: page.map((c) => (closed ? { closed_reason: null, ...c } : { ...c, evidence: conflictEvidence(c, who.person) })),
      };
      if (at + page.length < all.length) out.next_cursor = `o${at + page.length}`;
      return json(res, 200, out);
    }
    // Spec 0199: the re-check of saved statements (admin). A pass is a record the tests move with `recheckSet`.
    if (p === "/v1/conflicts/recheck" && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      return json(res, 200, state.recheck);
    }
    if (p === "/v1/conflicts/recheck" && m === "POST") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      if (state.recheck.status === "running") return err(res, 409, "recheck_running", "a re-check pass is already running", { pass: state.recheck.pass });
      if (state.recheckRefuse) return err(res, state.recheckRefuse.status, state.recheckRefuse.code, "refused");
      state.recheckSeq += 1;
      state.recheck = {
        status: "running", pass: `pass-${state.recheckSeq}`, full: body?.full === true, statements_checked: 0,
        statements_total: body?.full === true ? state.recheckTotal * 2 : state.recheckTotal, statements_unchecked: 0,
        model_calls: 0, max_model_calls: body?.max_model_calls ?? 500, conflicts_found: 0, contradictions_found: 0,
        started_at: "2026-12-05T10:00:00+00:00", finished_at: null,
      };
      return json(res, 202, { pass: state.recheck.pass, status: "running", statements_total: state.recheck.statements_total,
        max_model_calls: state.recheck.max_model_calls, full: state.recheck.full, resumed: false });
    }
    if ((r = p.match(/^\/v1\/conflicts\/([^/]+)\/resolve$/)) && m === "POST") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const c = state.conflicts.find((x) => x.id === r[1]);
      if (!c) return err(res, 404, "not_found", "not found");
      c.status = "resolved";
      return json(res, 200, { id: c.id, status: "resolved", winner: body.winner ?? null, commit: "c-resolved" });
    }

    if (p === "/v1/ontology" && m === "GET")
      return json(res, 200, { ontology: { types: state.ontologyTypes, relations: ONTOLOGY.relations } });
    if (p === "/v1/ontology/proposals" && m === "POST") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const branch = `ontology/${body.slug}`;
      if (!state.branches.some((b) => b.name === branch)) state.branches.push({ name: branch, head: "c10" });
      return json(res, 201, { branch, commit: "c10", rationale: "Customers and their contracts.", ontology: {}, diff: "+ type Company: A company\n" });
    }
    if (p === "/v1/branches" && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      return json(res, 200, { branches: state.branches });
    }
    if ((r = p.match(/^\/v1\/branches\/(.+)\/diff$/)) && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const name = decodeURIComponent(r[1]);
      if (!state.branches.some((b) => b.name === name)) return err(res, 404, "not_found", "not found");
      return json(res, 200, {
        entries: [{ kind: "node", id: "n1", change: "added", type: "Renewal" }, { kind: "edge", id: "e1", change: "added", type: "renews" }],
        ontology_diff: "+ type Renewal: A scheduled renewal of a contract\n    + prop due_date: date (required)\n    + prop owner: text\n+ relation renews: Renewal -> Contract\n~ type Contract\n    + prop auto_renews: boolean\n- type Legacy\n",
      });
    }
    if ((r = p.match(/^\/v1\/branches\/(.+)\/merge$/)) && m === "POST") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const name = decodeURIComponent(r[1]);
      state.ontologyTypes = [...state.ontologyTypes, { name: "Renewal", description: "A scheduled renewal of a contract.", props: [{ name: "due_date", kind: "date", required: true, description: "" }] }];
      state.branches = state.branches.filter((b) => b.name !== name);
      return json(res, 200, { outcome: "fast_forward", commit: "c-merged" });
    }

    if (p === "/v1/ledger" && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const n = Math.min(Number(url.searchParams.get("limit") || 50), 500);
      const now = Date.now();
      const minutes = [3, 11, 38, 95, 240, 600, 1500, 3100];
      const commits = Array.from({ length: n }, (_, i) => ({
        id: hex(i + 1), actor: ACTORS[i % ACTORS.length], cause: CAUSES[i % CAUSES.length],
        message: MESSAGES[i % MESSAGES.length],
        at: new Date(now - (minutes[i] ?? 3100 + i * 90) * 60000).toISOString(),
      }));
      return json(res, 200, { commits });
    }
    return err(res, 404, "not_found", "not found");
  }

  function serveStatic(req, res, url) {
    if (!staticDir) return err(res, 404, "not_found", "no static dir");
    let rel = decodeURIComponent(url.pathname);
    if (rel.includes("..")) return err(res, 400, "bad_request", "bad path");
    let file = path.join(staticDir, rel);
    // Deep links: an extensionless path serves the app's index.html.
    if (!path.extname(rel) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) {
      if (!path.extname(rel)) file = path.join(staticDir, "index.html");
    }
    if (!fs.existsSync(file)) return err(res, 404, "not_found", "not found");
    res.writeHead(200, { "content-type": TYPES[path.extname(file)] || "application/octet-stream" });
    fs.createReadStream(file).pipe(res);
  }

  const server = http.createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    (url.pathname.startsWith("/v1/") ? api(req, res, url)
      : url.pathname.startsWith("/auth/") ? authRoutes(req, res, url)
      : Promise.resolve(serveStatic(req, res, url)))
      .catch((e) => { try { err(res, 500, "internal", String(e)); } catch { /* closed */ } });
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const port = server.address().port;
  return {
    url: `http://127.0.0.1:${port}`,
    get log() { return state.log; },
    /** How many ask streams the client closed before the server finished them. */
    get aborted() { return state.aborted; },
    releaseTools: () => { toolsOpen(); },
    releaseAsk: () => { toolsOpen(); answerOpen(); },
    /** Spec 0230: new runs wait before their answer (`{ finishing: true }`: after it began to be saved) until released. */
    holdRuns: (opts = {}) => { state.runHold = { finishing: opts.finishing === true }; },
    /** The held run in one thread goes on. */
    releaseRun: (thread) => { for (const r of state.runs) if (r.thread === thread) r.open(); },
    /** Every held run goes on, and new ones are not held. */
    releaseRuns: () => { state.runHold = null; for (const r of state.runs) r.open(); },
    /** The runs as GET /v1/runs lists them (all people). */
    get runs() { return state.runs.map((r) => ({ ...runInfo(r), person: r.person, finishing: r.finishing })); },
    /** A file that is still being read finishes (spec 0052). */
    /** Holds the answer to the file search for `q` until `releaseFiles()` (a stale answer must not show). */
    holdFiles: (q) => { state.holdFiles = q; state.heldFiles = new Promise((r) => { releaseHeld = r; }); },
    releaseFiles: () => { state.holdFiles = null; releaseHeld(); },
    finishReading: (id) => { const f = state.files.find((x) => x.id === id); if (f) { f.extraction = { state: "done", chars: 20, parts: 1 }; f.text = "Read at last."; } },
    /** Interview work that was held (state.ivwork.hold) is worked now, and fails if state.ivwork.fail. */
    finishInterviewWork: () => { state.ivwork.hold = false; for (const iv of Object.values(state.ivs)) if (iv.work.state !== "done") ivProcess(iv); },
    /** A conflict that was closed because one side was erased (spec 0065). */
    addWithdrawnConflict: () => { state.conflicts.push({
      id: "conflict-w", status: "dismissed", closed_reason: "a side was withdrawn", owner: null,
      summary: "These statements disagreed; one of them has since been withdrawn.", opened_at: "2026-11-30T09:00:00Z",
      claims: [
        { id: "claim-w1", statement: "[erased]", kind: "fact", probability: 0.55 },
        { id: "claim-w2", statement: "Northwind ships on Fridays.", kind: "fact", probability: 0.5 },
      ],
    }); },
    /** Spec 0202: `n` open conflicts, oldest first as the server orders them. */
    setOpenConflicts: (n) => {
      state.conflicts = state.conflicts.filter((c) => c.status !== "open").concat(Array.from({ length: n }, (_, i) => ({
        id: `c-${String(i).padStart(3, "0")}`, status: "open", owner: null, summary: `Disagreement ${i + 1}`,
        opened_at: new Date(Date.UTC(2026, 10, 1) + i * 60000).toISOString(),
        claims: [{ id: `a-${i}`, statement: `Statement A${i + 1}`, kind: "fact", probability: 0.5 }, { id: `b-${i}`, statement: `Statement B${i + 1}`, kind: "fact", probability: 0.5 }],
      })));
    },
    /** Spec 0202: `n` closed (resolved) conflicts. */
    setClosedConflicts: (n) => {
      state.conflicts = state.conflicts.filter((c) => c.status === "open").concat(Array.from({ length: n }, (_, i) => ({
        id: `x-${String(i).padStart(3, "0")}`, status: "resolved", owner: null, summary: `Settled ${i + 1}`,
        opened_at: new Date(Date.UTC(2026, 9, 1) + i * 60000).toISOString(),
        claims: [{ id: `xa-${i}`, statement: `Old A${i + 1}`, kind: "fact", probability: 0.5 }, { id: `xb-${i}`, statement: `Old B${i + 1}`, kind: "fact", probability: 0.5 }],
      })));
    },
    /** Spec 0199: moves the latest re-check pass (what the server's worker does between two polls). */
    recheckSet: (patch) => { state.recheck = { ...state.recheck, ...patch }; },
    addSecondConflict: () => { state.conflicts.push(conflictTwo()); },
    /** A file the tests add directly (spec 0198: Markdown, CSV and big texts). `text` is its extracted text. */
    addFile: (f) => {
      const text = f.text ?? "";
      const file = { id: f.id ?? `f-${state.fileSeq++}`, name: f.name, mime: f.mime ?? "text/markdown", uploader: f.uploader ?? "person-ann",
        placement: f.placement ?? "company", labels: [], size: f.size ?? Buffer.byteLength(text), uploaded_at: "2026-12-03T10:00:00Z",
        extraction: { state: "done", chars: text.length, parts: 1 }, text, perceptions: [], knowledge: [], bytes: Buffer.from(text) };
      state.files.push(file);
      return file.id;
    },
    /**
     * Spec 0214: a conversation the tests add directly, of answered turns (`[{ question, answer }]`, `answer` in the
     * shape of the `answer` event), owned by `owner` (Ann by default).
     */
    addThread: (t) => {
      const owner = t.owner ?? "person-ann";
      const turns = t.turns.map((x, i) => storedTurn(i, owner, x.question, { ack: null, tools: [], terminal: { event: "answer", data: x.answer } }, 5));
      state.threads.push({ id: t.id, title: t.title, owner, members: {}, updated: iso(5), turns });
      return t.id;
    },
    /**
     * Spec 0231: a side chat the tests add directly, on the turn at `at` of `parent`, made by `owner` (Ann by default), of
     * answered turns (`[{ question }]`, answered as the mock answers that question).
     */
    addSide: (t) => {
      const parent = state.threads.find((x) => x.id === t.parent);
      const anchor = parent.turns[t.at ?? 0];
      const owner = t.owner ?? "person-ann";
      const mins = t.minutesAgo ?? 5;
      const turns = (t.turns ?? []).map((x, i) => storedTurn(i, owner, x.question, planFor(x.question, { turns: [] }), mins));
      state.threads.push({ id: t.id, title: t.title ?? (turns[0]?.message ?? "").slice(0, 80), owner, members: {}, turns, created: iso(mins), updated: iso(mins),
        origin: { kind: "side", parent: parent.id, turn: anchor.id, at_index: anchor.index } });
      return t.id;
    },
    /** Spec 0207: a document the tests add directly. `versions` is a list of texts (the last is current). */
    addDoc: (d) => {
      const versions = (d.versions ?? [d.text ?? ""]).map((text, i) => ({ n: i + 1, author: d.author ?? d.uploader ?? "person-ann", at: new Date(Date.UTC(2026, 11, 3, 10, i)).toISOString(), note: d.notes?.[i] ?? null, text }));
      const text = versions.at(-1).text;
      const kind = d.kind ?? "markdown";
      const f = { id: d.id ?? `f-${state.fileSeq++}`, name: d.name, mime: d.mime ?? { markdown: "text/markdown", table: "text/csv", chart: "application/json" }[kind], uploader: d.uploader ?? "person-ann",
        placement: d.placement ?? "personal", labels: [], size: Buffer.byteLength(text), uploaded_at: "2026-12-03T10:00:00Z", extraction: { state: "done", chars: text.length, parts: 1 },
        text, perceptions: [], knowledge: [], bytes: Buffer.from(text), doc: { kind: d.upload ? null : kind, origin: d.origin ?? null, editable: d.editable, versions } };
      state.files.push(f);
      return f.id;
    },
    /** Another person saves a version of a document (what makes the next save a 409). */
    saveElsewhere: (id, text, note = "Their edit") => {
      const f = state.files.find((x) => x.id === id);
      const n = f.doc.versions.at(-1).n + 1;
      f.doc.versions.push({ n, author: "person-lea", at: new Date(Date.UTC(2026, 11, 4, 9, n)).toISOString(), note, text });
      f.text = text; f.size = Buffer.byteLength(text);
      return n;
    },
    /** A version the server no longer keeps (410). */
    dropVersion: (id, n) => { const f = state.files.find((x) => x.id === id); f.doc.versions.find((v) => v.n === n).gone = true; },
    /** Customisation: an item the tests seed directly (it skips the server's checks, as a stored item can). */
    seedItem: (it) => seedItem(state, it),
    /** Mock state the tests look at: corrections, ratings, memories, threads. */
    get state() { return state; },
    reset: () => { state = initialState(); newGates(); },
    close: () => new Promise((r) => { server.closeAllConnections?.(); server.close(r); }),
  };
}

// `node tests/mock-api.mjs <static-dir>` runs the server by hand for looking at the app.
if (import.meta.url === `file://${process.argv[1]}`) {
  const m = await startMock({ staticDir: process.argv[2], eventDelayMs: 400 });
  m.addSecondConflict();
  console.log(`mock API and app on ${m.url}  (tokens: ann-token member, lea-token admin)`);
  m.releaseAsk();
}
