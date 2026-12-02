// A mock of the knowledge-ops HTTP API plus a static file server, on 127.0.0.1, using only
// Node's standard library. It implements the routes the screens use, with the JSON shapes
// of crates/api (routes.rs, views.rs) and the SSE format of POST /v1/ask.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";

const TOKENS = {
  "ann-token": { person: "person-ann", display_name: "Ann", roles: ["member"] },
  "lea-token": { person: "person-lea", display_name: "Lea", roles: ["admin"] },
};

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
  error: "break",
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

function initialState() {
  return {
    log: [], // every API request: { method, path, body, auth }
    aborted: 0,
    conflicts: [conflictOne()],
    ontologyTypes: ONTOLOGY.types.map((t) => ({ ...t })),
    branches: [{ name: "main", head: "c0" }, { name: "ontology/add-renewal", head: "c9" }],
    interviewReplies: 0,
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

function answerFor(question) {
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

const wait = (ms) => new Promise((r) => setTimeout(r, ms));

export async function startMock({ staticDir, eventDelayMs = 0 } = {}) {
  let state = initialState();
  // The ask stream pauses twice: after `ack` (until releaseTools) and before the terminal
  // event (until releaseAsk). releaseAsk also releases the first pause. `eventDelayMs`
  // spaces the events out (400 when the app is looked at by hand; 0 in the tests, which
  // use the gates instead of the clock).
  let toolsGate, answerGate, toolsOpen, answerOpen;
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

  const readBody = (req) => new Promise((resolve) => {
    let s = ""; req.on("data", (c) => (s += c)); req.on("end", () => { try { resolve(s ? JSON.parse(s) : {}); } catch { resolve({}); } });
  });

  const sse = (res, event, data) => res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);

  async function ask(req, res, body) {
    let closed = false;
    res.on("close", () => { if (!res.writableEnded) { closed = true; state.aborted += 1; } });
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
    const q = body.question;
    const step = async () => { if (eventDelayMs) await wait(eventDelayMs); };
    const tool = async (name, detail) => { await step(); if (!closed) sse(res, "tool", { tool: name, detail }); };
    sse(res, "ack", { text: q === Q.payment ? "Let me check what we have recorded about Contoso's payment terms." : "Let me look through what's recorded about that." });
    if (q === Q.error) {
      await tool("search", "searching for break");
      sse(res, "error", { error: "the model provider failed", code: "model_unavailable" });
      return res.end();
    }
    await toolsGate; // paused here until the test releases it
    await tool("search", "12 candidate nodes");
    if (q === Q.unanswered) {
      await tool("check_conflicts", "none open");
      await answerGate;
      await step();
      sse(res, "unanswered", { text: "I could not find a reliable answer to that.", question: "q-new" });
      return res.end();
    }
    if (q === Q.clarify) {
      await answerGate;
      await step();
      sse(res, "clarify", { question: "Which contract do you mean: the Contoso renewal or the Fabrikam supply agreement?" });
      return res.end();
    }
    await tool("load_pack", "Customer: Contoso, Fabrikam and 40 more");
    await tool("walk_graph", "3 hops from Customer");
    await tool("check_conflicts", q === Q.payment ? "1 open" : "none open");
    await tool("compose", "4 claims");
    await answerGate;
    await step();
    // The answer frame is written in two pieces, to exercise the client's parser.
    const frame = `event: answer\ndata: ${JSON.stringify(answerFor(q))}\n\n`;
    res.write(frame.slice(0, 40));
    await wait(20);
    if (!closed) res.write(frame.slice(40));
    return res.end();
  }

  async function api(req, res, url) {
    const auth = (req.headers.authorization || "").replace(/^Bearer /, "");
    const body = req.method === "GET" ? undefined : await readBody(req);
    state.log.push({ method: req.method, path: url.pathname + url.search, body, auth });
    const who = TOKENS[auth];
    if (!who) return err(res, 401, "unauthorized", "missing or invalid bearer token");
    const reviewer = who.roles.includes("admin");
    const p = url.pathname;
    const m = req.method;

    if (p === "/v1/me" && m === "GET")
      return json(res, 200, { ...who, tenant: { slug: "northwind", name: "Northwind" } });

    if (p === "/v1/ask" && m === "POST") return ask(req, res, body);

    if (p === "/v1/interviews" && m === "POST")
      return json(res, 201, { id: "iv-1", status: "scheduled", topic: body.topic, mode: "text", language: body.language ?? "en" });
    if (p === "/v1/interviews/iv-1/start" && m === "POST")
      return json(res, 200, { interviewer: "Thanks for making time. Let's start with the basics: how does Contoso usually pay its invoices, and who do you deal with there?", done: false });
    if (p === "/v1/interviews/iv-1/reply" && m === "POST") {
      state.interviewReplies += 1;
      const lines = ["That is useful. When a payment is late, what happens next on your side?", "Thank you. Is there anything about their terms that people often get wrong?"];
      return json(res, 200, { interviewer: lines[Math.min(state.interviewReplies - 1, 1)], done: state.interviewReplies >= 2 });
    }
    if (p === "/v1/interviews/iv-1/complete" && m === "POST")
      return json(res, 200, { id: "iv-1", status: "completed", replies: state.interviewReplies });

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
        status: "open", priority: 3, score: 2000 - i,
        target: i < first.length ? first[i][1] : null,
      }));
      return json(res, 200, { questions });
    }

    if (p === "/v1/conflicts" && m === "GET")
      return json(res, 200, { conflicts: state.conflicts.filter((c) => c.status === "open") });
    let r;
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
    (url.pathname.startsWith("/v1/") ? api(req, res, url) : Promise.resolve(serveStatic(req, res, url)))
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
    addSecondConflict: () => { state.conflicts.push(conflictTwo()); },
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
