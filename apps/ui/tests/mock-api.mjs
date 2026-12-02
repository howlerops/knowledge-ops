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

function initialState() {
  return {
    log: [], // every API request: { method, path, body, auth }
    conflicts: [{
      id: CONFLICT_ID, status: "open", summary: "Acme payment terms disagree", owner: null,
      opened_at: "2026-12-01T10:00:00Z",
      claims: [
        { id: CLAIM_A, statement: "Acme pays net 30.", kind: "fact", probability: 0.9 },
        { id: CLAIM_B, statement: "Acme pays net 60.", kind: "fact", probability: 0.4 },
      ],
    }],
    ontologyTypes: [],
    branches: [{ name: "main", head: "c0" }, { name: "ontology/first", head: "c9" }],
    interviewReplies: 0,
  };
}

export async function startMock({ staticDir } = {}) {
  let state = initialState();
  // The ask stream pauses twice: after `ack` (until releaseTools) and before `answer`
  // (until releaseAsk). releaseAsk also releases the first pause.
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
      return json(res, 200, { ...who, tenant: { slug: "acme", name: "Acme" } });

    if (p === "/v1/ask" && m === "POST") {
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
      sse(res, "ack", { text: "Looking into it." });
      if (body.question === "break") {
        sse(res, "tool", { tool: "search", detail: "searching for break" });
        sse(res, "error", { error: "the model provider failed", code: "model_unavailable" });
        return res.end();
      }
      await toolsGate; // paused here until the test releases it
      sse(res, "tool", { tool: "search", detail: "3 candidate nodes" });
      sse(res, "tool", { tool: "compose", detail: "2 claims" });
      await answerGate;
      // The answer frame is written in two pieces, to exercise the client's parser.
      const frame = `event: answer\ndata: ${JSON.stringify({
        text: "Acme pays net 30 [1], though one source says net 60 [2].",
        citations: [
          { index: 1, claim: CLAIM_A, statement: "Acme pays net 30.", probability: 0.9, kind: "fact", sources: ["s1"] },
          { index: 2, claim: CLAIM_B, statement: "Acme pays net 60.", probability: 0.4, kind: "fact", sources: ["s2"] },
        ],
        confidence: 0.72, open_conflicts: [CONFLICT_ID], packs_used: [],
      })}\n\n`;
      res.write(frame.slice(0, 40));
      await new Promise((r) => setTimeout(r, 20));
      res.write(frame.slice(40));
      return res.end();
    }

    if (p === "/v1/interviews" && m === "POST")
      return json(res, 201, { id: "iv-1", status: "scheduled", topic: body.topic, mode: "text", language: body.language ?? "en" });
    if (p === "/v1/interviews/iv-1/start" && m === "POST")
      return json(res, 200, { interviewer: "Tell me about how Acme pays invoices.", done: false });
    if (p === "/v1/interviews/iv-1/reply" && m === "POST") {
      state.interviewReplies += 1;
      return json(res, 200, { interviewer: `Thanks. Anything else? (${state.interviewReplies})`, done: state.interviewReplies >= 2 });
    }
    if (p === "/v1/interviews/iv-1/complete" && m === "POST")
      return json(res, 200, { id: "iv-1", status: "completed", replies: state.interviewReplies });

    if (p === "/v1/questions" && m === "GET") {
      const questions = Array.from({ length: 2000 }, (_, i) => ({
        id: `q-${i}`, text: `Question ${i}: what is the term for supplier ${i}?`, status: "open",
        priority: 3, score: 2000 - i, target: null,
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
      return json(res, 200, { ontology: { types: state.ontologyTypes, relations: [] } });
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
        entries: [{ kind: "node", id: "n1", change: "added", type: "Company" }],
        ontology_diff: "+ type Company: A company\n    + prop name: text (required)\n+ relation signed_with: Contract -> Company\n~ type Person\n- type Legacy\n",
      });
    }
    if ((r = p.match(/^\/v1\/branches\/(.+)\/merge$/)) && m === "POST") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const name = decodeURIComponent(r[1]);
      state.ontologyTypes = [{ name: "Company", description: "A company", props: [{ name: "name", kind: "text", required: true, description: "" }] }];
      state.branches = state.branches.filter((b) => b.name !== name);
      return json(res, 200, { outcome: "fast_forward", commit: "c-merged" });
    }

    if (p === "/v1/ledger" && m === "GET") {
      if (!reviewer) return err(res, 403, "forbidden", "not permitted");
      const n = Math.min(Number(url.searchParams.get("limit") || 50), 500);
      const commits = Array.from({ length: n }, (_, i) => ({
        id: `commit-${i}`, actor: i % 3 === 0 ? "system" : { person: "person-ann" },
        cause: i % 2 === 0 ? { interview: "iv-1" } : "human",
        message: i === 0 ? "interview reply" : `change number ${i}`, at: new Date(Date.UTC(2026, 11, 1, 12, 0, 0) - i * 60000).toISOString(),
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
    releaseTools: () => { toolsOpen(); },
    releaseAsk: () => { toolsOpen(); answerOpen(); },
    reset: () => { state = initialState(); newGates(); },
    close: () => new Promise((r) => { server.closeAllConnections?.(); server.close(r); }),
  };
}

// `node tests/mock-api.mjs <static-dir>` runs the server by hand for looking at the app.
if (import.meta.url === `file://${process.argv[1]}`) {
  const m = await startMock({ staticDir: process.argv[2] });
  console.log(`mock API and app on ${m.url}  (tokens: ann-token member, lea-token admin)`);
  m.releaseAsk();
}
