// The dev routes of the mock API (specs 0097, 0100 and 0220 to 0223), kept to the shared contract in
// docs/specs/0220-dev-requests-end-to-end.md (C1 to C9). The server builds the same routes in crates/api/src/dev*.
// Change both together. Everything is in memory and deterministic: no clock but the mock's own, no network.
//
// Who is who: Dan (`dan-token`) is an engineer (his token's mock flag), Sam (`sam-token`) a shaper and Otto
// (`otto-token`) an operator without a role. Tests change `state.dev.roles` and `state.dev.operators` for others.
import zlib from "node:zlib";

const TENANT = "northwind";
const NAMES = { "person-dan": "Dan", "person-sam": "Sam Ortega", "person-otto": "Otto", "person-ann": "Ann", "person-lea": "Lea" };
const EMAILS = { "person-dan": "dan@example.com", "person-sam": "sam@example.com", "person-otto": "otto@example.com", "person-ann": "ann@example.com", "person-lea": "lea@example.com" };

const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);

export function devState() {
  return {
    requests: [],
    seq: 0,
    // What a build that may start does: "dispatched", "waiting" (no free slot), "not_configured" or "failed".
    dispatch: "not_configured",
    failReason: "The build could not be started. An engineer needs to check the setup.",
    canary: null,
    canaryBundles: [],
    rateLimited: false,
    // Roles by person (C1); a token's own `dev: true` makes an engineer. Operators edit the access list.
    roles: { "person-sam": "shaper" },
    operators: ["person-otto"],
    // The assistant: "off" (the lead's default: the plan is the person's own words) or "on" (the script below).
    shaping: "off",
    // With shaping on: while `hold` is true a request stays "thinking"; each round then takes the next step of
    // `script` ({ questions: [...] } or { plan: {...} } or { fail: "..." }); an empty script makes a plan.
    hold: false,
    script: [],
    shapeLimited: false,
    // Builds this month (C5).
    limits: { runs_limit: 10, everyone_limit: 40, max_running: 1, shapes_limit: 30 },
    used: {},
    everyoneUsed: 3,
    resetsAt: "2027-01-01T00:00:00Z",
    // Filing refused over the monthly cap (an older server that counted a build at filing, 0220).
    fileBudgetSpent: null,
    notifications: [],
    // Pictures by request id: { before: true, after: true }; a missing one is a 404.
    pictures: {},
    // The access list (0223): entries made in the app; `envPeople` stand for KO_DEV_ACCESS.
    access: [],
    envPeople: [{ tenant_slug: TENANT, email: "dan@example.com" }],
    audit: [],
    accessSeq: 0,
    workspaces: [TENANT, "contoso"],
    clock: 0,
  };
}

/** The role of the caller: an app entry, a role set by a test, or the token's own flag (an engineer). */
export function roleOf(state, who) {
  const dev = state.dev;
  if (who.person in dev.roles) return dev.roles[who.person];
  if (who.dev === true) return "engineer";
  const email = EMAILS[who.person];
  const entry = dev.access.find((a) => a.tenant_slug === TENANT && a.email === email);
  return entry ? entry.role : null;
}

/** The dev fields of `GET /v1/me` (0220 C6). */
export function devMe(state, who) {
  const role = roleOf(state, who);
  const operator = state.dev.operators.includes(who.person);
  const unread = role ? state.dev.notifications.filter((n) => n.person === who.person && !n.read).length : 0;
  return { dev_access: role !== null, dev_role: role, dev_operator: operator, dev_unread: unread, canary: role ? state.dev.canary : null };
}

/** A small PNG of one colour, `w` by `h`. */
function png(w, h, [r, g, b]) {
  const crcTable = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (buf) => {
    let c = 0xffffffff;
    for (const x of buf) c = crcTable[(c ^ x) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type, data) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const td = Buffer.concat([Buffer.from(type), data]);
    const c = Buffer.alloc(4);
    c.writeUInt32BE(crc(td));
    return Buffer.concat([len, td, c]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  const row = Buffer.concat([Buffer.from([0]), Buffer.from(Array.from({ length: w }, () => [r, g, b]).flat())]);
  const raw = Buffer.concat(Array.from({ length: h }, () => row));
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
}
const PICTURES = { before: png(64, 40, [220, 220, 228]), after: png(64, 40, [90, 120, 220]) };

const tick = (dev) => new Date(Date.UTC(2026, 11, 14, 9, 0, ++dev.clock)).toISOString();

/** The plan a request gets with no assistant (0221 rule 4): the person's own words. */
function ownPlan(x) {
  return {
    summary: x.title,
    will_change: x.description.split("\n").map((l) => l.trim()).filter((l) => l !== "").slice(0, 6).map((l) => l.slice(0, 200)),
    will_not_change: [],
    screens: x.route ? [x.route] : [],
    outside_ui: false,
    confidence: "not_checked",
    confidence_why: "No assistant checked this request.",
    edited: false,
  };
}

const assistantPlan = (x, p = {}) => ({
  summary: `Change ${x.title.toLowerCase()}`,
  will_change: ["The words on the button"],
  will_not_change: ["What the button does"],
  screens: x.route ? [x.route] : [],
  outside_ui: false,
  confidence: "high",
  confidence_why: "The request names the screen and the words.",
  edited: false,
  ...p,
});

function event(dev, x, kind, text = null) {
  x.events = x.events ?? [];
  x.events.push({ at: tick(dev), kind, iteration: x.iteration ?? 1, text });
}

/** Starts (or restarts) the assistant on a request: thinking, or a plan from the person's words when it is off. */
function shape(dev, x) {
  if (dev.shaping === "off") {
    x.status = "planned";
    x.shape = { state: "plan", questions: [], plan: ownPlan(x), rounds: 0, error: null };
    event(dev, x, "plan_ready");
    return;
  }
  x.status = "shaping";
  x.shape = { state: "thinking", questions: [], plan: null, rounds: 0, error: null };
  if (!dev.hold) step(dev, x);
}

/** One round of the scripted assistant. */
function step(dev, x) {
  if (x.status !== "shaping" || x.shape.state !== "thinking") return;
  const next = dev.script.shift() ?? { plan: {} };
  x.shape.rounds += 1;
  if (next.fail) {
    x.shape = { ...x.shape, state: "failed", error: next.fail };
  } else if (next.questions) {
    x.shape = { ...x.shape, state: "questions", questions: next.questions.map((text, i) => ({ id: `q${i + 1}`, text, answer: null })) };
    event(dev, x, "questions_asked");
  } else {
    x.status = "planned";
    x.shape = { ...x.shape, state: "plan", plan: assistantPlan(x, next.plan) };
    event(dev, x, "plan_ready");
  }
}

const budgetOf = (dev, who) => {
  const entry = dev.access.find((a) => a.email === EMAILS[who.person]);
  const runsLimit = entry && entry.monthly_runs !== null ? entry.monthly_runs : dev.limits.runs_limit;
  return {
    runs_used: dev.used[who.person] ?? 0,
    runs_limit: runsLimit,
    everyone_used: dev.everyoneUsed,
    everyone_limit: dev.limits.everyone_limit,
    running: dev.requests.filter((r) => r.status === "dispatched").length,
    max_running: dev.limits.max_running,
    resets_at: dev.resetsAt,
    shapes_today: 0,
    shapes_limit: dev.limits.shapes_limit,
  };
};

/** A build is counted and started (or made to wait), as approve and ask-for-a-change do (0220 rule 3). */
function build(dev, x, who, err) {
  const b = budgetOf(dev, who);
  if (b.runs_used >= b.runs_limit) return err(429, "run_budget_spent", "monthly builds used up", { scope: "person", resets_at: dev.resetsAt });
  if (b.everyone_used >= b.everyone_limit) return err(429, "run_budget_spent", "monthly builds used up", { scope: "everyone", resets_at: dev.resetsAt });
  dev.used[who.person] = b.runs_used + 1;
  dev.everyoneUsed += 1;
  x.reason = null;
  x.waiting = null;
  let dispatch = dev.dispatch;
  if (dispatch === "dispatched") {
    x.status = "dispatched";
    event(dev, x, "build_started");
  } else if (dispatch === "waiting") {
    x.status = "queued";
    x.waiting = "slot";
  } else if (dispatch === "failed") {
    x.status = "failed";
    x.reason = dev.failReason;
    dev.used[who.person] -= 1;
    dev.everyoneUsed -= 1;
    event(dev, x, "failed");
  } else {
    x.status = "queued";
    x.waiting = "not_configured";
    dispatch = "not_configured";
  }
  return { dispatch };
}

export function view(state, who, x, withEvents = false) {
  const out = {
    id: x.id, status: x.status, title: x.title, description: x.description, route: x.route ?? null,
    has_screenshot: !!x.has_screenshot, reason: x.reason ?? null, branch: x.branch ?? null,
    pull_request_url: x.pull_request_url ?? null, canary_id: x.canary_id ?? null, created_at: x.created_at, updated_at: x.updated_at,
    lane: x.lane ?? "ui", iteration: x.iteration ?? 1, waiting: x.status === "queued" ? (x.waiting ?? null) : null,
    run_url: x.run_url ?? null, ci: x.ci ?? null, mine: x.person === who.person,
    requested_by: { tenant_slug: x.tenant_slug ?? TENANT, name: NAMES[x.person] ?? "Someone" },
    kind: x.kind ?? null, pointed: x.pointed ?? null, shape: x.shape ?? null,
    handoff: x.handoff ?? null, screenshots: x.screenshots ?? null,
  };
  if (withEvents) out.events = x.events ?? [];
  return out;
}

const POINTED_KEYS = ["route", "label", "role", "component", "text", "viewport", "theme"];
function pointedOk(p) {
  if (!isObj(p) || Object.keys(p).some((k) => !POINTED_KEYS.includes(k))) return false;
  if (typeof p.route !== "string" || p.route.length > 512) return false;
  for (const [k, n] of [["label", 200], ["role", 40], ["component", 120], ["text", 200]]) if (p[k] !== null && (typeof p[k] !== "string" || p[k].length > n)) return false;
  if (!isObj(p.viewport) || !Number.isInteger(p.viewport.width) || !Number.isInteger(p.viewport.height)) return false;
  return p.theme === "light" || p.theme === "dark";
}

/** Handles /v1/dev/*. Returns true when it answered. */
export function handleDev({ p, m, url, body, who, state, json, err, res }) {
  const dev = state.dev;
  const role = roleOf(state, who);
  const operator = dev.operators.includes(who.person);
  const engineer = role === "engineer";
  let r;

  // ---- access list (0223): operators only; everyone else gets the same 404 as an unknown path
  if (p === "/v1/dev/access" || p.startsWith("/v1/dev/access/")) {
    if (!operator) return err(404, "not_found", "not found");
    const entryView = (a) => ({ ...a, runs_this_month: Object.entries(dev.used).filter(([person]) => EMAILS[person] === a.email).reduce((n, [, v]) => n + v, 0) });
    const envView = (e, i) => ({ id: `env:${i}`, tenant_slug: e.tenant_slug, email: e.email, role: "engineer", monthly_runs: null, runs_this_month: Object.entries(dev.used).filter(([person]) => EMAILS[person] === e.email).reduce((n, [, v]) => n + v, 0), source: "server_settings", added_at: null, updated_at: null });
    const audit = (action, a, before) => dev.audit.unshift({
      id: `dc_${String(dev.audit.length + 1).padStart(4, "0")}`, at: tick(dev), by: EMAILS[who.person] ?? "operator@example.com", action,
      tenant_slug: a.tenant_slug, email: a.email, role_before: before?.role ?? null, role: action === "removed" ? null : a.role,
      monthly_runs_before: before ? before.monthly_runs : null, monthly_runs: action === "removed" ? null : a.monthly_runs,
    });
    if (p === "/v1/dev/access" && m === "GET") {
      const sorted = [...dev.access].sort((a, b) => (a.tenant_slug + a.email < b.tenant_slug + b.email ? -1 : 1));
      return json(200, { people: [...dev.envPeople.map(envView), ...sorted.map(entryView)], default_monthly_runs: dev.limits.runs_limit, everyone_monthly_runs: dev.limits.everyone_limit, everyone_used: dev.everyoneUsed });
    }
    if (p === "/v1/dev/access/audit" && m === "GET") {
      const limit = Math.max(1, Math.min(200, Number(url.searchParams.get("limit") ?? 50) || 50));
      return json(200, { changes: dev.audit.slice(0, limit) });
    }
    const runsOk = (v) => v === undefined || v === null || (Number.isInteger(v) && v >= 0 && v <= 1000);
    if (p === "/v1/dev/access" && m === "POST") {
      if (!isObj(body) || Object.keys(body).some((k) => !["tenant_slug", "email", "role", "monthly_runs"].includes(k))) return err(400, "bad_request", "the body is not a valid access entry");
      if (typeof body.tenant_slug !== "string" || !/^[a-z0-9-]{1,63}$/.test(body.tenant_slug)) return err(422, "invalid_request", "tenant_slug is not valid");
      if (!dev.workspaces.includes(body.tenant_slug)) return err(422, "unknown_workspace", "no such workspace");
      if (typeof body.email !== "string" || !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(body.email)) return err(422, "invalid_request", "email is not valid");
      if (body.role !== "shaper" && body.role !== "engineer") return err(422, "invalid_request", "role must be shaper or engineer");
      if (!runsOk(body.monthly_runs)) return err(422, "invalid_request", "monthly_runs must be 0 to 1000");
      const email = body.email.trim().toLowerCase();
      if (dev.access.some((a) => a.tenant_slug === body.tenant_slug && a.email === email) || dev.envPeople.some((e) => e.tenant_slug === body.tenant_slug && e.email === email)) return err(409, "already_listed", "already listed");
      const at = tick(dev);
      const a = { id: `da_${String(++dev.accessSeq).padStart(22, "A")}`, tenant_slug: body.tenant_slug, email, role: body.role, monthly_runs: body.monthly_runs ?? null, source: "app", added_at: at, updated_at: at };
      dev.access.push(a);
      audit("added", a, null);
      return json(201, entryView(a));
    }
    if ((r = p.match(/^\/v1\/dev\/access\/([^/]+)$/))) {
      const id = decodeURIComponent(r[1]);
      if (id.startsWith("env:")) {
        if (m === "PATCH" || m === "DELETE") return err(409, "wrong_state", "This person is listed in the server settings. Change them there.", { status: "server_settings" });
        return err(404, "not_found", "not found");
      }
      const a = dev.access.find((x) => x.id === id);
      if (!a) return err(404, "not_found", "not found");
      if (m === "PATCH") {
        if (!isObj(body) || Object.keys(body).some((k) => !["role", "monthly_runs"].includes(k))) return err(400, "bad_request", "the body is not a valid change");
        if (body.role !== undefined && body.role !== "shaper" && body.role !== "engineer") return err(422, "invalid_request", "role must be shaper or engineer");
        if (!runsOk(body.monthly_runs)) return err(422, "invalid_request", "monthly_runs must be 0 to 1000");
        const before = { ...a };
        if (body.role !== undefined) a.role = body.role;
        if ("monthly_runs" in body) a.monthly_runs = body.monthly_runs;
        if (before.role !== a.role || before.monthly_runs !== a.monthly_runs) {
          a.updated_at = tick(dev);
          audit("changed", a, before);
        }
        return json(200, entryView(a));
      }
      if (m === "DELETE") {
        dev.access = dev.access.filter((x) => x !== a);
        audit("removed", a, a);
        return json(200, { removed: true });
      }
    }
    return err(404, "not_found", "not found");
  }

  // ---- everything else needs a role
  if (!role) return err(404, "not_found", "not found");

  const own = (id) => dev.requests.find((y) => y.id === id && y.person === who.person);
  const readable = (id) => dev.requests.find((y) => y.id === id && (y.person === who.person || engineer));
  const filedBody = (x, dispatch) => ({ id: x.id, status: x.status, dispatch, ...(x.reason && dispatch === "failed" ? { reason: x.reason } : {}), request: view(state, who, x) });

  if (p === "/v1/dev/requests" && m === "POST") {
    const allowed = ["title", "description", "route", "screenshot_png_base64", "kind", "pointed"];
    if (!isObj(body) || Object.keys(body).some((k) => !allowed.includes(k))) return err(400, "bad_request", "the body is not a valid change request");
    if (typeof body.title !== "string" || body.title.trim() === "" || body.title.length > 120) return err(422, "invalid_request", "the title must be 1 to 120 characters");
    if (typeof body.description !== "string" || body.description.trim() === "" || body.description.length > 8000) return err(422, "invalid_request", "the description must be 1 to 8000 characters");
    if (body.kind !== undefined && !["words", "looks", "broken", "idea"].includes(body.kind)) return err(422, "invalid_request", "kind is not valid");
    if (body.pointed !== undefined && !pointedOk(body.pointed)) return err(422, "invalid_request", "pointed is not valid");
    if (dev.rateLimited) return err(429, "rate_limited", "too many change requests; try again later", { retry_after_seconds: 1800 });
    if (dev.fileBudgetSpent) return err(429, "run_budget_spent", "monthly builds used up", { scope: dev.fileBudgetSpent, resets_at: dev.resetsAt });
    const id = `cr_mock${String(++dev.seq).padStart(4, "0")}`;
    const at = new Date(Date.UTC(2026, 11, 5, 10, 0, dev.seq)).toISOString();
    const x = { id, person: who.person, title: body.title, description: body.description, route: body.route ?? null, has_screenshot: !!body.screenshot_png_base64, reason: null, created_at: at, updated_at: at, kind: body.kind ?? null, pointed: body.pointed ?? null, lane: "ui", iteration: 1 };
    event(dev, x, "filed");
    shape(dev, x);
    dev.requests.unshift(x);
    return json(201, filedBody(x, "not_yet"));
  }
  if (p === "/v1/dev/requests" && m === "GET") {
    const all = engineer && url.searchParams.get("scope") === "all";
    return json(200, { requests: dev.requests.filter((x) => all || x.person === who.person).map((x) => view(state, who, x)), budget: budgetOf(dev, who) });
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)$/)) && m === "GET") {
    const x = readable(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (x.status === "shaping" && x.shape?.state === "thinking" && !dev.hold) step(dev, x);
    return json(200, view(state, who, x, true));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)$/)) && m === "PATCH") {
    const x = own(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (!isObj(body) || Object.keys(body).some((k) => !["title", "description", "kind", "pointed"].includes(k))) return err(400, "bad_request", "the body is not a valid change");
    if (!["shaping", "planned"].includes(x.status)) return err(409, "wrong_state", "not in a state that allows this", { status: x.status });
    for (const k of ["title", "description", "kind", "pointed"]) if (k in body) x[k] = body[k];
    shape(dev, x);
    return json(200, view(state, who, x));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/shape$/)) && m === "POST") {
    const x = own(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (x.status !== "shaping" || x.shape?.state !== "failed") return err(409, "wrong_state", "not in a state that allows this", { status: x.status });
    if (dev.shapeLimited) return err(429, "shape_limit", "too many checks today", { resets_at: "2026-12-15T00:00:00Z" });
    x.shape = { ...x.shape, state: "thinking", error: null };
    if (!dev.hold) step(dev, x);
    return json(202, view(state, who, x));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/answers$/)) && m === "POST") {
    const x = own(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (x.status !== "shaping" || x.shape?.state !== "questions") return err(409, "wrong_state", "not in a state that allows this", { status: x.status });
    if (dev.shapeLimited) return err(429, "shape_limit", "too many checks today", { resets_at: "2026-12-15T00:00:00Z" });
    const answers = Array.isArray(body?.answers) ? body.answers : null;
    if (!answers || x.shape.questions.some((q) => !answers.find((a) => a.id === q.id && typeof a.answer === "string" && a.answer.trim() !== ""))) return err(422, "invalid_request", "answers must answer every question");
    x.shape.questions = x.shape.questions.map((q) => ({ ...q, answer: answers.find((a) => a.id === q.id).answer }));
    x.shape.state = "thinking";
    event(dev, x, "answered");
    if (!dev.hold) step(dev, x);
    return json(202, view(state, who, x));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/approve$/)) && m === "POST") {
    const x = own(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (x.status !== "planned") return err(409, "wrong_state", "not in a state that allows this", { status: x.status });
    if (x.shape.plan.outside_ui && (x.lane ?? "ui") === "ui") return err(409, "needs_engineer", "an engineer must allow changes beyond the screens");
    const before = x.shape.plan;
    if (body?.plan) {
      x.shape.plan = { ...before, ...body.plan, edited: true };
    }
    const out = build(dev, x, who, err);
    if (out === true) { x.shape.plan = before; return true; }
    if (body?.plan) event(dev, x, "plan_edited");
    event(dev, x, "approved");
    return json(200, filedBody(x, out.dispatch));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/cancel$/)) && m === "POST") {
    const x = own(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (!["queued", "dispatched", "shaping", "planned"].includes(x.status)) return err(409, "not_cancellable", "the change request can no longer be cancelled");
    x.status = "cancelled";
    event(dev, x, "cancelled");
    return json(200, view(state, who, x));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/lane$/)) && m === "POST") {
    if (!engineer) return err(404, "not_found", "not found");
    const x = dev.requests.find((y) => y.id === r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (["dispatched", "merged", "closed", "cancelled"].includes(x.status)) return err(409, "wrong_state", "not in a state that allows this", { status: x.status });
    if (body?.lane !== "ui" && body?.lane !== "wide") return err(422, "invalid_request", "lane must be ui or wide");
    if ((x.lane ?? "ui") !== body.lane) event(dev, x, body.lane === "wide" ? "lane_widened" : "lane_narrowed");
    x.lane = body.lane;
    return json(200, view(state, who, x));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/revise$/)) && m === "POST") {
    const x = own(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (typeof body?.message !== "string" || body.message.trim() === "" || body.message.length > 4000) return err(422, "invalid_request", "message must be 1 to 4000 characters");
    if (!["opened", "check_failed", "refused", "failed"].includes(x.status) || x.handoff) return err(409, "wrong_state", "not in a state that allows this", { status: x.status });
    const prev = { iteration: x.iteration, canary_id: x.canary_id, reason: x.reason, status: x.status };
    x.iteration = (x.iteration ?? 1) + 1;
    x.canary_id = null;
    const out = build(dev, x, who, err);
    if (out === true) { Object.assign(x, prev); return true; }
    event(dev, x, "change_asked", body.message);
    return json(200, filedBody(x, out.dispatch));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/looks-good$/)) && m === "POST") {
    const x = own(r[1]);
    if (!x) return err(404, "not_found", "not found");
    if (!["opened", "check_failed"].includes(x.status) || x.handoff) return err(409, "wrong_state", "not in a state that allows this", { status: x.status });
    if (dev.dispatch === "not_configured") return err(409, "not_configured", "no dispatcher");
    x.handoff = "asked";
    event(dev, x, "looks_good");
    return json(200, view(state, who, x));
  }
  if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/screenshots\/(before|after)$/)) && m === "GET") {
    const x = readable(r[1]);
    const has = x && dev.pictures[x.id]?.[r[2]];
    if (!has) return err(404, "not_found", "not found");
    res.writeHead(200, { "content-type": "image/png", "cache-control": "private, no-store" });
    res.end(PICTURES[r[2]]);
    return true;
  }
  if (p === "/v1/dev/notifications" && m === "GET") {
    const mineN = dev.notifications.filter((n) => n.person === who.person);
    return json(200, { unread: mineN.filter((n) => !n.read).length, items: mineN.map(({ person, ...n }) => n) });
  }
  if (p === "/v1/dev/notifications/read" && m === "POST") {
    for (const n of dev.notifications) if (n.person === who.person && (body?.all === true || (body?.ids ?? []).includes(n.id))) n.read = true;
    return json(200, { unread: dev.notifications.filter((n) => n.person === who.person && !n.read).length });
  }
  if (p === "/v1/dev/canary" && m === "POST") {
    const mineC = dev.requests.find((y) => y.person === who.person && y.canary_id === body?.canary_id);
    if (!mineC || !dev.canaryBundles.includes(body.canary_id)) return err(404, "not_found", "not found");
    dev.canary = body.canary_id; dev.canarySwitches = (dev.canarySwitches ?? 0) + 1;
    return json(200, { canary_id: dev.canary });
  }
  if (p === "/v1/dev/canary" && m === "DELETE") { dev.canary = null; return json(200, { canary_id: null }); }
  return err(404, "not_found", "not found");
}
