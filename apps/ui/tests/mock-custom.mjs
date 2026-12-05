// The customisation and dev-access routes of the mock API (specs 0098, 0097 and 0100), kept to the
// shapes and refusals of crates/api (custom.rs, custom/schema.rs, dev.rs). Change both together.
import crypto from "node:crypto";

export const TEAMS = { "team-sales": "Sales", "team-ops": "Operations" };

const SCREENS = ["ask", "interview", "vault", "questions", "conflicts", "ontology", "ledger", "memory", "settings"];
const PANELS = ["topbar", "sidebar", "main", "thread", "composer", "evidence"];
const COMMANDS = [...SCREENS.map((s) => `nav.${s}`), "thread.new", "composer.focus", "sidebar.toggle", "evidence.toggle"];
const COLOURS = ["bg", "surface", "surface-2", "border", "text", "text-2", "accent", "accent-soft", "on-accent", "warn", "warn-soft", "danger", "danger-soft", "ok", "background", "foreground"];
const LENGTHS = ["radius", "radius-control", "radius-card", "radius-bubble", "radius-composer"];
const FONTS = ["font-sans", "font-mono"];
const SETTINGS = {
  theme_mode: ["system", "light", "dark"], density: ["compact", "comfortable"], text_size: ["small", "medium", "large"],
  ui_scale_percent: [80, 150], sidebar_collapsed: "bool", reduce_motion: "bool", send_on_enter: "bool",
  start_screen: ["ask", "interview", "vault", "questions", "conflicts", "ontology", "ledger", "memory"],
};
const KEY_NAMES = ["enter", "escape", "tab", "space", "backspace", "delete", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "plus"];
const PUNCT = "/,.;[]-=?";
const MODS = ["mod", "ctrl", "alt", "shift", "meta"];
const BUILT_IN_SETTINGS = { theme_mode: "system", density: "comfortable", text_size: "medium", ui_scale_percent: 100, sidebar_collapsed: false, reduce_motion: false, send_on_enter: true, start_screen: "ask" };
const BUILT_IN_KEYS = { "composer.focus": "/" };

class Invalid extends Error {
  constructor(path, reason) { super(reason); this.path = path; this.reason = reason; }
}
const bad = (path, reason) => { throw new Invalid(path, reason); };
const isObj = (v) => typeof v === "object" && v !== null && !Array.isArray(v);
const dangerous = (s) => /[<>\\]|javascript:|url\(|data:|:\/\/|@import/i.test(s) || /[\u0000-\u001f]/.test(s);

function chord(path, s) {
  const parts = s.split("+");
  const key = parts.pop();
  const seen = new Set();
  for (const m of parts) if (!MODS.includes(m) || seen.has(m)) bad(path, "unknown or repeated modifier"); else seen.add(m);
  const ok = (key.length === 1 && (/[a-z0-9]/.test(key) || PUNCT.includes(key))) || /^f([1-9]|1[0-2])$/.test(key) || KEY_NAMES.includes(key);
  if (!ok) bad(path, "unknown key");
}

/** The server's schema, ported: throws Invalid with a JSON pointer relative to the content. */
export function validate(kind, content) {
  if (JSON.stringify(content).length > 64 * 1024) bad("", "content is larger than 64 KiB");
  if (!isObj(content)) bad("", "must be an object");
  if (kind === "settings") {
    for (const [k, v] of Object.entries(content)) {
      const rule = SETTINGS[k];
      if (rule === undefined) bad(`/${k}`, "unknown setting");
      if (rule === "bool") { if (typeof v !== "boolean") bad(`/${k}`, "must be true or false"); }
      else if (rule.length === 2 && typeof rule[0] === "number") { if (!Number.isInteger(v) || v < rule[0] || v > rule[1]) bad(`/${k}`, "must be an integer in the allowed range"); }
      else if (typeof v !== "string" || !rule.includes(v)) bad(`/${k}`, "not one of the allowed values");
    }
  } else if (kind === "keys") {
    const used = new Set();
    for (const [k, v] of Object.entries(content)) {
      if (!COMMANDS.includes(k)) bad(`/${k}`, "unknown command id");
      if (v === null) continue;
      if (typeof v !== "string") bad(`/${k}`, "must be a string");
      chord(`/${k}`, v);
      if (used.has(v)) bad(`/${k}`, "this chord is already bound in this item");
      used.add(v);
    }
  } else if (kind === "theme") {
    for (const [g, tokens] of Object.entries(content)) {
      if (!["theme", "light", "dark"].includes(g)) bad(`/${g}`, "unknown theme group (theme, light or dark)");
      if (!isObj(tokens)) bad(`/${g}`, "must be an object");
      for (const [t, v] of Object.entries(tokens)) {
        const path = `/${g}/${t}`;
        if (typeof v !== "string" || dangerous(v)) bad(path, "must be a string without markup");
        if (g === "theme") {
          if (LENGTHS.includes(t)) { if (!/^(0|\d{1,3}(\.\d{1,2})?(px|rem|em))$/.test(v)) bad(path, "must be a length in px, rem or em"); }
          else if (FONTS.includes(t)) { if (!/^[A-Za-z0-9 ,'_.-]{1,200}$/.test(v)) bad(path, "not a plain list of font families"); }
          else bad(path, "unknown theme token");
        } else if (COLOURS.includes(t)) {
          if (!/^#([0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/.test(v)) bad(path, "must be a hex colour such as #3B4CCA");
        } else bad(path, "unknown colour token");
      }
    }
  } else if (kind === "layout") {
    for (const k of Object.keys(content)) if (k !== "root") bad(`/${k}`, "unknown field");
    if (content.root === undefined) bad("/root", "missing");
    const seen = new Set();
    let count = 0;
    const node = (path, n, depth) => {
      if (depth > 6) bad(path, "nested too deeply");
      if (++count > 64) bad(path, "too many nodes");
      if (!isObj(n)) bad(path, "must be an object");
      for (const k of Object.keys(n)) if (!["id", "size", "grow", "direction", "children"].includes(k)) bad(`${path}/${k}`, "unknown field");
      if (n.id === undefined) bad(`${path}/id`, "missing");
      const screen = SCREENS.includes(n.id);
      if (!screen && !PANELS.includes(n.id)) bad(`${path}/id`, "unknown screen or panel id");
      if (seen.has(n.id)) bad(`${path}/id`, "each id may appear once");
      seen.add(n.id);
      for (const [name, max] of [["size", 2000], ["grow", 12]]) if (n[name] !== undefined && !(Number.isInteger(n[name]) && n[name] >= 0 && n[name] <= max)) bad(`${path}/${name}`, "must be a whole number in the allowed range");
      if (n.direction !== undefined && !["row", "column"].includes(n.direction)) bad(`${path}/direction`, "must be row or column");
      if (n.children !== undefined) {
        if (screen) bad(`${path}/children`, "a screen cannot have children");
        if (!Array.isArray(n.children)) bad(`${path}/children`, "must be a list");
        n.children.forEach((c, i) => node(`${path}/children/${i}`, c, depth + 1));
      }
    };
    node("/root", content.root, 1);
  }
}

function nameOk(name) {
  if (typeof name !== "string" || name.length < 1 || name.length > 64 || name.trim() !== name || !/^[A-Za-z0-9 .\-_]+$/.test(name)) bad("/name", "must be 1 to 64 characters of letters, digits, space, dot, dash and underscore");
}

const canon = (v) => (Array.isArray(v) ? `[${v.map(canon).join(",")}]` : isObj(v) ? `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${canon(v[k])}`).join(",")}}` : JSON.stringify(v));
const sha = (content) => crypto.createHash("sha256").update(canon(content)).digest("hex");

const tick = (state) => new Date(Date.UTC(2026, 11, 5, 9, 0, 0) + (state.custom.seq++) * 1000).toISOString();
const scopeOf = (it) => it.scope;
const uuidRe = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function customState() {
  return { items: [], enables: new Set(), seq: 0, effectiveFails: 0, skipNote: null };
}

/** An item as the tests seed it (no validation): `scope` personal, org or team:<id>. */
export function seedItem(state, it) {
  const row = { id: it.id ?? crypto.randomUUID(), kind: it.kind, name: it.name, scope: it.scope, author: it.author ?? null, version: it.version ?? 1, content: it.content, mandatory: !!it.mandatory, updated_at: tick(state), ...(it.shared_from ? { shared_from: it.shared_from } : {}) };
  state.custom.items.push(row);
  return row;
}

const view = (it, withContent, enabled) => {
  const { content, ...rest } = it;
  return { ...rest, content_sha256: sha(it.content), ...(withContent ? { content } : {}), ...(enabled === undefined ? {} : { enabled }) };
};

function teamsOf(who) { return (who.teams ?? []).map((t) => t.id); }
function sees(state, who, it) {
  if (it.scope === "personal") return it.author === who.person;
  if (it.scope === "org") return true;
  const team = it.scope.slice(5);
  return teamsOf(who).includes(team) || who.can.includes("admin");
}

function effective(state, who) {
  const tier = (it) => (it.scope === "org" && it.mandatory ? 0 : it.scope === "personal" ? 1 : it.scope.startsWith("team:") ? 2 : 3);
  const cands = state.custom.items.filter((it) => (it.scope === "org" ? true : it.scope === "personal" ? it.author === who.person : teamsOf(who).includes(it.scope.slice(5)) && state.custom.enables.has(`${who.person}|${it.id}`)));
  cands.sort((a, b) => tier(a) - tier(b) || (a.updated_at < b.updated_at ? 1 : a.updated_at > b.updated_at ? -1 : 0) || (a.id < b.id ? -1 : 1));
  const skipped = [];
  const valid = [];
  for (const it of cands) {
    try { validate(it.kind, it.content); valid.push(it); } catch (e) {
      if (!(e instanceof Invalid)) throw e;
      skipped.push({ id: it.id, kind: it.kind, name: it.name, scope: it.scope, version: it.version, reason: e.reason, path: `/content${e.path}` });
    }
  }
  const SRC = ["org_mandatory", "personal", "team", "org"];
  const fromOf = (it) => ({ source: SRC[tier(it)], item: it.id, name: it.name, scope: it.scope, version: it.version });
  const out = {};
  for (const kind of ["settings", "keys", "theme", "layout"]) {
    const items = valid.filter((i) => i.kind === kind);
    if (kind !== "layout") {
      const values = {}; const from = {};
      for (const it of items) {
        const flat = kind === "theme" ? Object.entries(it.content).flatMap(([g, t]) => Object.entries(t).map(([k, v]) => [`${g}.${k}`, v])) : Object.entries(it.content);
        for (const [k, v] of flat) if (!(k in from)) { values[k] = v; from[k] = fromOf(it); }
      }
      const builtin = kind === "settings" ? BUILT_IN_SETTINGS : kind === "keys" ? BUILT_IN_KEYS : {};
      for (const [k, v] of Object.entries(builtin)) if (!(k in from)) { values[k] = v; from[k] = { source: "default" }; }
      let value = values;
      if (kind === "theme") { value = {}; for (const [k, v] of Object.entries(values)) { const [g, t] = k.split("."); (value[g] ??= {})[t] = v; } }
      out[kind] = { rule: "merged by key: the highest source that sets a key wins that key", value, from };
    } else {
      out[kind] = items[0]
        ? { rule: "taken whole from the highest source that has one", value: items[0].content, from: fromOf(items[0]) }
        : { rule: "taken whole from the highest source that has one", value: null, from: { source: "default" } };
    }
  }
  return { ...out, order: ["org_mandatory", "personal", "team", "org", "default"], skipped };
}

/** The dev routes and canary: a 404 for everyone without the flag, as the server answers. */
export function devState() {
  return { requests: [], seq: 0, dispatch: "not_configured", failReason: "the dispatcher answered HTTP 502", canary: null, canaryBundles: [], rateLimited: false };
}

/** Handles /v1/custom/* and /v1/dev/*. Returns true when it answered. */
export function handleCustom({ p, m, url, body, who, headers, state, json, err }) {
  const respondInvalid = (e) => err(422, "invalid_item", "the item is not valid", { path: e.path, reason: e.reason });
  const wrap = (fn) => { try { return fn(); } catch (e) { if (e instanceof Invalid) return respondInvalid(e); throw e; } };
  const find = (id) => { const it = state.custom.items.find((x) => x.id === id); return it && sees(state, who, it) ? it : null; };
  let r;

  if (p === "/v1/custom/effective" && m === "GET") {
    if (state.custom.effectiveFails > 0) { state.custom.effectiveFails -= 1; return err(500, "internal", "something went wrong"); }
    json(200, effective(state, who)); return true;
  }
  if (p === "/v1/custom/items" && m === "GET") {
    const scope = url.searchParams.get("scope"); const kind = url.searchParams.get("kind");
    const rows = state.custom.items.filter((i) => sees(state, who, i) && (!kind || i.kind === kind) && (!scope || (scope === "team" ? i.scope.startsWith("team:") : i.scope === scope)));
    rows.sort((a, b) => (a.kind + a.name + a.id < b.kind + b.name + b.id ? -1 : 1));
    json(200, { items: rows.map((i) => view(i, false, i.scope.startsWith("team:") ? state.custom.enables.has(`${who.person}|${i.id}`) : undefined)) });
    return true;
  }
  if ((r = p.match(/^\/v1\/custom\/items\/([^/]+)$/))) {
    const id = r[1];
    if (!uuidRe.test(id)) return err(404, "not_found", "not found");
    if (m === "GET") {
      const it = find(id);
      if (!it) return err(404, "not_found", "not found");
      json(200, view(it, true, it.scope.startsWith("team:") ? state.custom.enables.has(`${who.person}|${it.id}`) : undefined)); return true;
    }
    if (m === "PUT") {
      return wrap(() => {
        if (!isObj(body)) bad("", "the body must be an object");
        for (const k of Object.keys(body)) if (!["kind", "name", "scope", "content", "mandatory"].includes(k)) bad(`/${k}`, "unknown field");
        for (const k of ["kind", "name", "scope", "content"]) if (body[k] === undefined) bad(`/${k}`, "missing");
        if (!["settings", "keys", "theme", "layout"].includes(body.kind)) bad("/kind", "must be settings, keys, theme or layout");
        if (body.scope !== "personal" && body.scope !== "org") bad("/scope", body.scope?.startsWith?.("team:") ? "team items are made with POST /v1/custom/items/{id}/share" : "must be personal or org");
        if (body.scope === "org" && !who.can.includes("admin")) return err(403, "forbidden", "not permitted");
        const existing = state.custom.items.find((x) => x.id === id);
        const visible = existing && sees(state, who, existing) ? existing : null;
        const ifMatch = headers["if-match"];
        if (visible) {
          if (ifMatch === undefined) return err(428, "if_match_required", "send If-Match with the version you are replacing");
          if (Number(ifMatch) !== visible.version) return err(412, "version_mismatch", "the item has changed; read it again", { current_version: visible.version });
          if (visible.kind !== body.kind || visible.scope !== body.scope) return err(409, "conflict", "kind and scope never change");
          if (visible.scope === "personal" && visible.author !== who.person) return err(404, "not_found", "not found");
          if (visible.scope === "org" && !who.can.includes("admin")) return err(403, "forbidden", "not permitted");
        } else if (ifMatch !== undefined) return err(412, "version_mismatch", "the item has changed; read it again", { current_version: 0 });
        nameOk(body.name);
        try { validate(body.kind, body.content); } catch (e) { if (e instanceof Invalid) bad(`/content${e.path}`, e.reason); throw e; }
        state.custom.puts = (state.custom.puts ?? 0) + 1;
        if (visible) {
          Object.assign(visible, { name: body.name, content: body.content, version: visible.version + 1, mandatory: body.scope === "org" && body.mandatory === true, updated_at: tick(state) });
          json(200, view(visible, true)); return true;
        }
        const row = seedItem(state, { id, kind: body.kind, name: body.name, scope: body.scope, author: who.person, content: body.content, mandatory: body.scope === "org" && body.mandatory === true });
        json(201, view(row, true)); return true;
      });
    }
    if (m === "DELETE") {
      const it = find(id);
      if (!it) return err(404, "not_found", "not found");
      const allowed = it.scope === "personal" ? it.author === who.person : it.scope === "org" ? who.can.includes("admin") : it.author === who.person || who.can.includes("admin");
      if (!allowed) return err(403, "forbidden", "not permitted");
      state.custom.items = state.custom.items.filter((x) => x.id !== id);
      json(200, { deleted: id }); return true;
    }
  }
  if ((r = p.match(/^\/v1\/custom\/items\/([^/]+)\/share$/)) && m === "POST") {
    return wrap(() => {
      const it = find(r[1]);
      if (!it) return err(404, "not_found", "not found");
      if (typeof body?.team !== "string") bad("/team", "must be a team id");
      if (!teamsOf(who).includes(body.team)) return err(403, "not_in_team", "you can only share with a team you are in");
      if (it.scope !== "personal") return err(409, "not_personal", "only a personal item can be shared");
      validate(it.kind, it.content);
      const copyId = crypto.createHash("sha1").update(`${body.team}|${it.id}`).digest("hex").replace(/^(.{8})(.{4}).(.{3}).(.{4})(.{12}).*$/, "$1-$2-4$3-a$4-$5");
      const prev = state.custom.items.find((x) => x.id === copyId);
      if (prev) { Object.assign(prev, { content: it.content, name: it.name, version: prev.version + 1, shared_from: { item: it.id, version: it.version }, updated_at: tick(state) }); json(200, view(prev, true, state.custom.enables.has(`${who.person}|${prev.id}`))); return true; }
      const row = seedItem(state, { id: copyId, kind: it.kind, name: it.name, scope: `team:${body.team}`, author: who.person, content: it.content, shared_from: { item: it.id, version: it.version } });
      state.custom.shares = (state.custom.shares ?? 0) + 1;
      json(201, view(row, true, false)); return true;
    });
  }
  if ((r = p.match(/^\/v1\/custom\/items\/([^/]+)\/(enable|disable)$/)) && m === "POST") {
    const it = find(r[1]);
    if (!it) return err(404, "not_found", "not found");
    const on = r[2] === "enable";
    if (it.scope === "org" && it.mandatory) {
      if (on) { json(200, { id: it.id, enabled: true }); return true; }
      return err(409, "mandatory", "this item is set by your organisation and cannot be turned off");
    }
    if (!it.scope.startsWith("team:") || !teamsOf(who).includes(it.scope.slice(5))) {
      if (it.scope.startsWith("team:")) return err(404, "not_found", "not found");
      return err(409, "not_team_item", "only a team item can be turned on or off");
    }
    if (on) state.custom.enables.add(`${who.person}|${it.id}`); else state.custom.enables.delete(`${who.person}|${it.id}`);
    json(200, { id: it.id, enabled: on }); return true;
  }

  // ---- dev access: the same 404 as an unknown path for anyone without the flag
  if (p.startsWith("/v1/dev/")) {
    if (!who.dev) return err(404, "not_found", "not found");
    const dev = state.dev;
    const view1 = (x) => ({ id: x.id, status: x.status, title: x.title, description: x.description, route: x.route ?? null, has_screenshot: x.has_screenshot, reason: x.reason ?? null, branch: x.branch ?? null, pull_request_url: x.pull_request_url ?? null, canary_id: x.canary_id ?? null, created_at: x.created_at, updated_at: x.updated_at });
    if (p === "/v1/dev/requests" && m === "POST") {
      const allowed = ["title", "description", "route", "screenshot_png_base64"];
      if (!isObj(body) || Object.keys(body).some((k) => !allowed.includes(k))) return err(400, "bad_request", "the body is not a valid change request");
      if (typeof body.title !== "string" || body.title.trim() === "" || body.title.length > 120) return err(422, "invalid_request", "the title must be 1 to 120 characters");
      if (typeof body.description !== "string" || body.description.trim() === "" || body.description.length > 8000) return err(422, "invalid_request", "the description must be 1 to 8000 characters");
      if (dev.rateLimited) return err(429, "rate_limited", "too many change requests; try again later", { retry_after_seconds: 1800 });
      const id = `cr_mock${String(++dev.seq).padStart(4, "0")}`;
      const at = new Date(Date.UTC(2026, 11, 5, 10, 0, dev.seq)).toISOString();
      const status = dev.dispatch === "dispatched" ? "dispatched" : dev.dispatch === "failed" ? "failed" : "queued";
      dev.requests.unshift({ id, person: who.person, status, title: body.title, description: body.description, route: body.route ?? null, has_screenshot: !!body.screenshot_png_base64, reason: dev.dispatch === "failed" ? dev.failReason : null, created_at: at, updated_at: at });
      const out = { id, status, dispatch: dev.dispatch };
      if (dev.dispatch === "failed") out.reason = dev.failReason;
      if (dev.dispatch === "not_configured") out.message = "dispatch is not configured; the request stays queued";
      json(201, out); return true;
    }
    if (p === "/v1/dev/requests" && m === "GET") { json(200, { requests: dev.requests.filter((x) => x.person === who.person).map(view1) }); return true; }
    if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)\/cancel$/)) && m === "POST") {
      const x = dev.requests.find((y) => y.id === r[1] && y.person === who.person);
      if (!x) return err(404, "not_found", "not found");
      if (!["queued", "dispatched"].includes(x.status)) return err(409, "not_cancellable", "the change request can no longer be cancelled");
      x.status = "cancelled"; json(200, view1(x)); return true;
    }
    if ((r = p.match(/^\/v1\/dev\/requests\/([^/]+)$/)) && m === "GET") {
      const x = dev.requests.find((y) => y.id === r[1] && y.person === who.person);
      if (!x) return err(404, "not_found", "not found");
      json(200, view1(x)); return true;
    }
    if (p === "/v1/dev/canary" && m === "POST") {
      const own = dev.requests.find((y) => y.person === who.person && y.canary_id === body?.canary_id);
      if (!own || !dev.canaryBundles.includes(body.canary_id)) return err(404, "not_found", "not found");
      dev.canary = body.canary_id; dev.canarySwitches = (dev.canarySwitches ?? 0) + 1;
      json(200, { canary_id: dev.canary }); return true;
    }
    if (p === "/v1/dev/canary" && m === "DELETE") { dev.canary = null; json(200, { canary_id: null }); return true; }
    return err(404, "not_found", "not found");
  }
  return false;
}
