// Spec 0120: the local mod contract, with no engine. Pure logic under Node (no browser, no built app).
// Run: `node apps/ui/tests/mods/run.mjs`. A mod here is a plain function registered with a stub engine;
// nothing is loaded at run time.
import test, { after, before } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startMock } from "../mock-api.mjs";

import { CAPABILITIES, CAPABILITY_IDS, HOST_FUNCTIONS, generateDts, parseCapability } from "../../src/mods/capabilities.ts";
import { parseManifest, validateManifest } from "../../src/mods/manifest.ts";
import { ELEMENT_TYPES, LIMITS, TOKEN_CLASSES, checkTree, structureKey } from "../../src/mods/tree.ts";
import { KopsError, createHost, httpsHost } from "../../src/mods/gate.ts";
import { TrustStore, needsApproval, readTrust, warningFor, TRUST_KEY } from "../../src/mods/trust.ts";
import { ModManager } from "../../src/mods/manager.ts";
import { StubEngine } from "../../src/mods/stub.ts";
import { readPolicy, blockedMessage } from "../../src/mods/policy.ts";
import { SAVE_NOTE_COMMAND_MANIFEST, SEARCH_PANEL_MANIFEST, exampleEngine, quickSearch, weeklyReminder } from "../../src/mods/examples.ts";

const here = path.dirname(fileURLToPath(import.meta.url));
const uiDir = path.join(here, "..", "..");
const src = (f) => fs.readFileSync(path.join(uiDir, "src", f), "utf8");

// ------------------------------------------------------------------------------------------------
// helpers

const SECRET = "ann-token"; // the mock's session token for a member: held only by the relay below

/** A relay port that records every call and holds a "session" the mod must never see. */
function spyPort(overrides = {}) {
  const calls = [];
  const rec = (fn, result) => async (...a) => {
    calls.push({ fn, a });
    return typeof result === "function" ? result(...a) : result;
  };
  const port = {
    search: rec("search", [{ id: "n1", type: "Claim", title: "Northwind has 42 active customers", score: 0.9 }]),
    readRecord: rec("readRecord", { id: "n1", type: "Claim", props: {}, links: [] }),
    listFiles: rec("listFiles", [{ id: "f1", name: "plan.pdf", mime: "application/pdf", size: 10 }]),
    readFile: rec("readFile", { id: "f1", name: "plan.pdf", text: "hello" }),
    ask: rec("ask", { text: "42", citations: 1 }),
    saveNote: rec("saveNote", { id: "m1" }),
    fetch: rec("fetch", { status: 200, text: "ok" }),
    ...overrides,
  };
  return { port, calls };
}

function memoryKv(initial = {}) {
  const m = new Map(Object.entries(initial));
  return {
    m,
    getItem: async (k) => m.get(k) ?? null,
    setItem: async (k, v) => void m.set(k, v),
  };
}

const manifest = (over = {}) => ({ name: "demo", version: "1.0.0", author: "A. Author", entry: "demo.js", place: "panel", capabilities: [], ...over });

async function manager({ engine, port, available = true, kv = memoryKv(), policy = "allowed" } = {}) {
  const store = new TrustStore(kv);
  const mgr = new ModManager({ available, engine, port, store });
  await mgr.init();
  await mgr.setPolicy(policy);
  return { mgr, store, kv };
}

/** Approve and load a mod the way the person does. */
async function approveAll(mgr) {
  for (const m of mgr.snapshot().mods) if (m.status === "needs_approval") await mgr.approve(m.key);
}

// ------------------------------------------------------------------------------------------------
// 1. mod.json validator

test("manifest_accepts_the_examples_and_a_minimal_one", () => {
  for (const raw of [SEARCH_PANEL_MANIFEST, SAVE_NOTE_COMMAND_MANIFEST, manifest(), manifest({ capabilities: ["search", "network:example.com", "network:api.example.org"] })]) {
    const r = validateManifest(JSON.parse(JSON.stringify(raw)));
    assert.equal(r.ok, true, JSON.stringify(r));
  }
  const r = validateManifest(manifest({ capabilities: ["search", "network:example.com"] }));
  assert.deepEqual(r.manifest.capabilities, [{ id: "search" }, { id: "network", host: "example.com" }]);
  assert.equal(r.manifest.title, "demo", "title defaults to the name");
});

test("manifest_rejects_with_exact_messages", () => {
  const cases = [
    ["not json", "mod.json is not valid JSON", () => parseManifest("{nope")],
    ["array", "mod.json must be a JSON object", () => validateManifest([])],
    ["missing everything", ['mod.json: "name" is required', 'mod.json: "version" is required', 'mod.json: "author" is required', 'mod.json: "entry" is required', 'mod.json: "place" is required', 'mod.json: "capabilities" is required'], () => validateManifest({})],
    ["unknown field", ['mod.json: unknown field "icon" (known: name, version, author, entry, place, title, capabilities)'], () => validateManifest({ ...manifest(), icon: "x" })],
    ["unknown capability", ['mod.json: "capabilities[1]": unknown capability "files" (known: search, read_record, read_files, ask, save_note, network:<host>)'], () => validateManifest(manifest({ capabilities: ["search", "files"] }))],
    ["network without host", ['mod.json: "capabilities[0]": network needs a host: write "network:example.com"'], () => validateManifest(manifest({ capabilities: ["network"] }))],
    ["network wildcard", ['mod.json: "capabilities[0]": "*.example.com" is not a host name (use a lower-case name such as example.com: no scheme, port, path, wildcard or IP address)'], () => validateManifest(manifest({ capabilities: ["network:*.example.com"] }))],
    ["network address", ['mod.json: "capabilities[0]": "127.0.0.1" is not a host name (use a lower-case name such as example.com: no scheme, port, path, wildcard or IP address)'], () => validateManifest(manifest({ capabilities: ["network:127.0.0.1"] }))],
    ["network url", ['mod.json: "capabilities[0]": "https://example.com" is not a host name (use a lower-case name such as example.com: no scheme, port, path, wildcard or IP address)'], () => validateManifest(manifest({ capabilities: ["network:https://example.com"] }))],
    ["duplicate", ['mod.json: "capabilities[1]": "search" is listed twice'], () => validateManifest(manifest({ capabilities: ["search", "search"] }))],
    ["capabilities not a list", ['mod.json: "capabilities" must be a list (it may be empty)'], () => validateManifest(manifest({ capabilities: "search" }))],
    ["capability not a string", ['mod.json: "capabilities[0]" must be a string'], () => validateManifest(manifest({ capabilities: [1] }))],
    ["bad place", ['mod.json: "place" must be one of "panel", "command"'], () => validateManifest(manifest({ place: "sidebar" }))],
    ["bad version", ['mod.json: "version" must look like 1.2.3'], () => validateManifest(manifest({ version: "1.0" }))],
    ["bad name", ['mod.json: "name" must be 2 to 40 characters: lower-case letters, digits and "-", starting with a letter'], () => validateManifest(manifest({ name: "Bad Name" }))],
    ["entry escapes", ['mod.json: "entry" must not contain "..", "." or empty path parts'], () => validateManifest(manifest({ entry: "../x.js" }))],
    ["entry escapes deeper", ['mod.json: "entry" must not contain "..", "." or empty path parts'], () => validateManifest(manifest({ entry: "a/../../x.js" }))],
    ["entry absolute", ['mod.json: "entry" must be a relative path to a .js file inside the mod folder'], () => validateManifest(manifest({ entry: "/etc/x.js" }))],
    ["entry not js", ['mod.json: "entry" must be a relative path to a .js file inside the mod folder'], () => validateManifest(manifest({ entry: "x.sh" }))],
    ["author type", ['mod.json: "author" must be a string'], () => validateManifest(manifest({ author: 5 }))],
  ];
  for (const [what, want, run] of cases) {
    const r = run();
    assert.equal(r.ok, false, what);
    assert.deepEqual(r.errors, Array.isArray(want) ? want : [want], what);
  }
});

test("capability_list_is_closed_and_has_one_spelling_each", () => {
  assert.deepEqual([...CAPABILITY_IDS], ["search", "read_record", "read_files", "ask", "save_note", "network"]);
  for (const id of CAPABILITY_IDS) assert.ok(CAPABILITIES[id].grants.length > 10);
  assert.equal(parseCapability("network:Example.com").ok, false, "host names are lower-case");
  // Every host function belongs to a listed capability, and every capability has a function.
  for (const f of HOST_FUNCTIONS) assert.ok(CAPABILITY_IDS.includes(f.capability), f.name);
  for (const id of CAPABILITY_IDS) assert.ok(HOST_FUNCTIONS.some((f) => f.capability === id), id);
});

// ------------------------------------------------------------------------------------------------
// 2. kops.d.ts is generated from the same definitions and is current

test("kops_d_ts_is_current", () => {
  const file = src("mods/kops.d.ts");
  assert.equal(file, generateDts(), "src/mods/kops.d.ts is stale: run `node --import ./apps/ui/tests/mods/register.mjs apps/ui/tests/mods/gen-dts.mjs`");
  for (const f of HOST_FUNCTIONS) assert.ok(file.includes(`  ${f.name}${f.signature};`), f.name);
  for (const id of CAPABILITY_IDS) assert.ok(file.includes(CAPABILITIES[id].spelling), id);
  for (const t of ELEMENT_TYPES) assert.ok(file.includes(`"${t}"`), t);
});

test("token_classes_are_the_themes_tokens", () => {
  const theme = JSON.parse(src("../theme.json"));
  const colours = Object.keys(theme.cssVars.light).filter((k) => !["background", "foreground"].includes(k));
  const keys = Object.keys(TOKEN_CLASSES);
  for (const c of colours) for (const p of ["bg", "text", "border"]) assert.ok(keys.includes(`${p}-${c}`), `${p}-${c}`);
  for (const k of keys) {
    const colour = /^(bg|text|border)-(.+)$/.exec(k);
    if (colour && colours.includes(colour[2])) continue;
    if (/^text-(meta|ui|prose|h2|h1)$/.test(k)) {
      assert.ok(theme.cssVars.theme[`fs-${k.slice(5)}`], k);
      continue;
    }
    const r = /^rounded-(control|card|bubble)$/.exec(k);
    assert.ok(r && theme.cssVars.theme[`radius-${r[1]}`], `${k} is not a theme token`);
  }
  assert.ok(Object.isFrozen(TOKEN_CLASSES));
});

// ------------------------------------------------------------------------------------------------
// 3. tree schema and renderer input

test("examples_return_trees_the_renderer_accepts", async () => {
  const { port } = spyPort();
  const { mgr } = await manager({ engine: exampleEngine(), port });
  await approveAll(mgr);
  const snap = mgr.snapshot();
  const panel = snap.mods.find((m) => m.name === "quick-search");
  const cmd = snap.mods.find((m) => m.name === "weekly-reminder");
  assert.equal(panel.status, "running");
  assert.equal(panel.tree.type, "column");
  assert.deepEqual(panel.tree.children.map((c) => c.type), ["heading", "input", "button", "text", "list"]);
  assert.deepEqual(panel.tree.on, undefined);
  assert.deepEqual(panel.tree.children[1].on, { change: "query-changed", submit: "run-search" });
  assert.deepEqual(panel.issues, [], "the example uses token classes only");
  assert.equal(panel.tree.class, "bg-surface border-border rounded-(--radius-card)", "classes are mapped from the token table");
  assert.equal(cmd.status, "running");
  assert.equal(cmd.manifest.place, "command");
  assert.equal(cmd.tree, null);
});

test("panel_example_searches_and_redraws_through_a_handler", async () => {
  const { port, calls } = spyPort();
  const { mgr } = await manager({ engine: exampleEngine(), port });
  await approveAll(mgr);
  const key = mgr.snapshot().mods.find((m) => m.name === "quick-search").key;
  await mgr.dispatch(key, "query-changed", { value: "customers" });
  await mgr.dispatch(key, "run-search");
  assert.deepEqual(calls, [{ fn: "search", a: ["customers", 5] }]);
  const list = mgr.snapshot().mods.find((m) => m.key === key).tree.children[4];
  assert.deepEqual(list.children.map((c) => c.text), ["Northwind has 42 active customers"]);
});

test("command_example_saves_a_note", async () => {
  const { port, calls } = spyPort();
  const { mgr } = await manager({ engine: exampleEngine(), port });
  await approveAll(mgr);
  const key = mgr.snapshot().mods.find((m) => m.name === "weekly-reminder").key;
  await mgr.run(key);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].fn, "saveNote");
  assert.equal(mgr.snapshot().mods.find((m) => m.key === key).error, null);
});

test("tree_drops_non_token_classes_and_reports_them", () => {
  const r = checkTree({ type: "column", class: "bg-surface p-4 text-[#ff0000] fixed rounded-card bg-surface", children: [{ type: "text", text: "hi", class: "text-ok z-50" }] });
  assert.equal(r.ok, true);
  assert.deepEqual(r.tree.tokens, ["bg-surface", "rounded-card"]);
  assert.equal(r.tree.class, "bg-surface rounded-(--radius-card)");
  assert.deepEqual(r.dropped, [
    { path: "root.class", message: '"p-4" is not a theme token class (dropped)' },
    { path: "root.class", message: '"text-[#ff0000]" is not a theme token class (dropped)' },
    { path: "root.class", message: '"fixed" is not a theme token class (dropped)' },
    { path: "root.children[0].class", message: '"z-50" is not a theme token class (dropped)' },
  ]);
  // Inherited names are not tokens either.
  const proto = checkTree({ type: "text", text: "x", class: "constructor toString __proto__" });
  assert.equal(proto.ok, true);
  assert.equal(proto.dropped.length, 3);
  assert.equal(proto.tree.class, "");
});

test("tree_drops_unknown_fields_and_misplaced_ones", () => {
  const r = checkTree({ type: "text", text: "a", style: { color: "red" }, onClick: "x", children: [], value: "v" });
  assert.equal(r.ok, true);
  assert.deepEqual(r.dropped.map((d) => d.message), [
    'field "style" is not part of the tree schema (dropped)',
    'field "onClick" is not part of the tree schema (dropped)',
    "a text has no value (dropped)",
    "a text holds no children (dropped)",
  ]);
  assert.deepEqual(Object.keys(r.tree).sort(), ["class", "text", "tokens", "type"]);
});

test("tree_refuses_code_as_a_handler", () => {
  const cases = [
    [{ type: "button", text: "x", on: { press: "alert(1)" } }, "root.on.press: a handler must be an id (lower-case letters, digits, - and _, at most 48), never code"],
    [{ type: "button", text: "x", on: { press: () => 1 } }, "root.on.press: a handler must be an id (lower-case letters, digits, - and _, at most 48), never code"],
    [{ type: "button", text: "x", on: { press: "Go" } }, "root.on.press: a handler must be an id (lower-case letters, digits, - and _, at most 48), never code"],
    [{ type: "button", text: "x", on: { hover: "ok" } }, 'root.on.hover: a button has no "hover" event (it takes: press)'],
    [{ type: "text", text: "x", on: { press: "ok" } }, 'root.on.press: a text has no "press" event (it takes: none)'],
    [{ type: "button", text: "x", on: "run" }, "root.on: must be an object of handler ids"],
    [{ type: "script", text: "x" }, 'root: unknown element type "script" (known: column, row, text, heading, button, input, list, divider, badge, callout)'],
    [{ text: "x" }, "root: unknown element type (missing) (known: column, row, text, heading, button, input, list, divider, badge, callout)"],
    [{ type: "input", value: "x" }, "root.label: an input needs a label (its accessible name)"],
    [{ type: "text", text: 5 }, "root.text: must be a string"],
    [{ type: "text", text: "x".repeat(LIMITS.text + 1) }, `root.text: is longer than ${LIMITS.text} characters`],
    [{ type: "column", children: "x" }, "root.children: must be a list"],
    [{ type: "column", children: [5] }, "root.children[0]: a node must be a plain object"],
    ["text", "root: a node must be a plain object"],
    [null, "root: a node must be a plain object"],
  ];
  for (const [tree, want] of cases) {
    const r = checkTree(tree);
    assert.deepEqual(r, { ok: false, error: want });
  }
});

test("tree_over_the_limits_is_refused", () => {
  // depth
  let deep = { type: "text", text: "leaf" };
  for (let i = 0; i < LIMITS.depth; i++) deep = { type: "column", children: [deep] };
  assert.deepEqual(checkTree(deep), { ok: false, error: `root${".children[0]".repeat(LIMITS.depth)}: the tree is deeper than ${LIMITS.depth} levels` });
  let ok = { type: "text", text: "leaf" };
  for (let i = 0; i < LIMITS.depth - 1; i++) ok = { type: "column", children: [ok] };
  assert.equal(checkTree(ok).ok, true, "exactly the depth limit is fine");
  // nodes
  const wide = { type: "column", children: Array.from({ length: LIMITS.nodes }, () => ({ type: "text", text: "x" })) };
  const r = checkTree(wide);
  assert.equal(r.ok, false);
  assert.equal(r.error, `root.children[${LIMITS.nodes - 1}]: the tree has more than ${LIMITS.nodes} nodes`);
  assert.equal(checkTree({ type: "column", children: Array.from({ length: LIMITS.nodes - 1 }, () => ({ type: "text", text: "x" })) }).ok, true);
  // a cycle is just a tree that is too deep
  const cyc = { type: "column", children: [] };
  cyc.children.push(cyc);
  assert.equal(checkTree(cyc).ok, false);
  // a getter that throws is not plain data
  const evil = { type: "column" };
  Object.defineProperty(evil, "children", { enumerable: true, get() { throw new Error("boom"); } });
  assert.deepEqual(checkTree(evil), { ok: false, error: "root: the tree could not be read as plain data" });
  // too many classes and handlers
  assert.equal(checkTree({ type: "text", text: "x", class: Array(LIMITS.classes + 1).fill("text-ok").join(" ") }).ok, false);
});

test("structure_key_ignores_typed_text_only", () => {
  const a = checkTree({ type: "input", label: "q", value: "a", on: { change: "c" } }).tree;
  const b = checkTree({ type: "input", label: "q", value: "ab", on: { change: "c" } }).tree;
  const c = checkTree({ type: "input", label: "q2", value: "a", on: { change: "c" } }).tree;
  assert.equal(structureKey(a), structureKey(b));
  assert.notEqual(structureKey(a), structureKey(c));
});

test("a_broken_update_keeps_the_last_good_tree_and_shows_the_error", async () => {
  let n = 0;
  const engine = new StubEngine().register(manifest({ name: "flaky" }), () => ({
    view() {
      n++;
      if (n === 2) return { type: "script", text: "x" };
      if (n === 3) throw new Error("view blew up");
      if (n === 4) return { type: "text", text: "four", class: "p-4" };
      return { type: "button", text: "Go", on: { press: "go" } };
    },
    handlers: { go: () => undefined },
  }));
  const { mgr } = await manager({ engine, port: spyPort().port });
  await approveAll(mgr);
  const key = mgr.snapshot().mods[0].key;
  const first = mgr.snapshot().mods[0].tree;
  assert.equal(first.type, "button");
  await mgr.dispatch(key, "go"); // view() #2: refused
  let s = mgr.snapshot().mods[0];
  assert.deepEqual(s.tree, first, "last good tree kept");
  assert.equal(s.error, 'the tree was refused: root: unknown element type "script" (known: column, row, text, heading, button, input, list, divider, badge, callout)');
  assert.equal(s.status, "running");
  await mgr.dispatch(key, "go"); // view() #3: throws
  s = mgr.snapshot().mods[0];
  assert.deepEqual(s.tree, first);
  assert.equal(s.error, "view() failed: view blew up");
  await mgr.dispatch(key, "go"); // view() #4: good tree with a dropped class: recovers
  s = mgr.snapshot().mods[0];
  assert.equal(s.tree.text, "four");
  assert.equal(s.error, null);
  assert.equal(s.issues.length, 1);
  // A handler id the tree did not name is refused, not run.
  await mgr.dispatch(key, "delete-everything");
  assert.match(mgr.snapshot().mods[0].error, /not a handler named in the tree/);
});

test("a_mod_that_throws_while_loading_shows_its_error_and_nothing_else_breaks", async () => {
  const engine = new StubEngine()
    .register(manifest({ name: "broken" }), () => {
      throw new Error("syntax error");
    })
    .register(manifest({ name: "fine" }), () => ({ view: () => ({ type: "text", text: "ok" }) }));
  const { mgr } = await manager({ engine, port: spyPort().port });
  await approveAll(mgr);
  const s = mgr.snapshot();
  assert.equal(s.mods.find((m) => m.name === "broken").status, "error");
  assert.equal(s.mods.find((m) => m.name === "broken").error, "could not load: syntax error");
  assert.equal(s.mods.find((m) => m.name === "fine").status, "running");
});

// ------------------------------------------------------------------------------------------------
// 4. the gate

test("gate_refuses_an_undeclared_call_and_the_port_sees_nothing", async () => {
  const { port, calls } = spyPort();
  const audit = [];
  const kops = createHost({ mod: "demo", declared: [{ id: "search" }], approved: ["search"], port, record: (e) => audit.push(e), live: () => true });
  for (const [fn, args] of [["saveNote", ["x"]], ["ask", ["q"]], ["readFile", ["f"]], ["listFiles", []], ["readRecord", ["n"]], ["fetch", ["https://example.com/"]]]) {
    await assert.rejects(kops[fn](...args), (e) => e instanceof KopsError && e.code === "undeclared" && e.fn === fn, fn);
  }
  assert.equal(calls.length, 0);
  assert.equal(audit.length, 6);
  assert.ok(audit.every((a) => a.outcome === "refused" && a.code === "undeclared"));
  assert.deepEqual(audit.map((a) => a.seq), [1, 2, 3, 4, 5, 6]);
  // The declared one works.
  assert.equal((await kops.search("q")).length, 1);
  assert.equal(calls.length, 1);
  assert.equal(audit.at(-1).outcome, "ok");
});

test("gate_refuses_declared_but_unapproved", async () => {
  const { port, calls } = spyPort();
  const audit = [];
  const kops = createHost({ mod: "demo", declared: [{ id: "search" }, { id: "save_note" }, { id: "network", host: "example.com" }], approved: ["search"], port, record: (e) => audit.push(e), live: () => true });
  await assert.rejects(kops.saveNote("x"), (e) => e.code === "unapproved");
  await assert.rejects(kops.fetch("https://example.com/a"), (e) => e.code === "unapproved");
  assert.equal(calls.length, 0);
  assert.deepEqual(audit.map((a) => a.code), ["unapproved", "unapproved"]);
  // approved but not declared never counts
  const k2 = createHost({ mod: "demo", declared: [{ id: "search" }], approved: ["search", "ask", "save_note"], port, record: () => undefined, live: () => true });
  await assert.rejects(k2.ask("q"), (e) => e.code === "undeclared");
  assert.equal(calls.length, 0);
});

test("gate_refuses_network_to_an_undeclared_host", async () => {
  const { port, calls } = spyPort();
  const audit = [];
  const kops = createHost({ mod: "demo", declared: [{ id: "network", host: "example.com" }], approved: ["network:example.com"], port, record: (e) => audit.push(e), live: () => true });
  const refused = {
    "https://evil.com/x": "host_not_declared",
    "https://a.example.com/": "host_not_declared",
    "https://example.com.evil.com/": "host_not_declared",
    "https://EVIL.com/": "host_not_declared",
    "http://example.com/": "bad_arguments",
    "https://example.com@evil.com/": "bad_arguments",
    "https://evil.com\\@example.com/": "bad_arguments",
    "https://example.com:8443/": "bad_arguments",
    "https://user:pw@example.com/": "bad_arguments",
    "//example.com/": "bad_arguments",
    "https://127.0.0.1/": "host_not_declared",
    "https://example.com /x": "bad_arguments",
    "file:///etc/passwd": "bad_arguments",
  };
  for (const [url, code] of Object.entries(refused)) await assert.rejects(kops.fetch(url), (e) => e.code === code, `${url} -> ${code}`);
  assert.equal(calls.length, 0, "no refused address reached the API client");
  assert.equal(audit.length, Object.keys(refused).length);
  // the declared host (any case, default port, query) goes through, with the host the gate parsed
  assert.deepEqual(await kops.fetch("https://Example.com/a?b=1"), { status: 200, text: "ok" });
  assert.deepEqual(calls, [{ fn: "fetch", a: ["https://Example.com/a?b=1", "example.com"] }]);
  assert.equal(audit.at(-1).detail, "example.com", "the audit names the host, not the path");
  assert.equal(httpsHost("https://example.com:443/x"), "example.com");
});

test("gate_checks_arguments_before_the_port", async () => {
  const { port, calls } = spyPort();
  const all = CAPABILITY_IDS.map((id) => (id === "network" ? { id, host: "example.com" } : { id }));
  const kops = createHost({ mod: "demo", declared: all, approved: all.map((c) => (c.host ? `network:${c.host}` : c.id)), port, record: () => undefined, live: () => true });
  const bad = [
    ["search", []], ["search", [""]], ["search", [5]], ["search", ["q", { limit: 0 }]], ["search", ["q", { limit: 51 }]], ["search", ["q", { limit: 1.5 }]], ["search", ["q", { other: 1 }]], ["search", ["x".repeat(501)]],
    ["readRecord", [{}]], ["readFile", [""]], ["ask", ["x".repeat(2001)]], ["saveNote", [""]], ["saveNote", ["x".repeat(4001)]], ["listFiles", [5]], ["fetch", [""]],
  ];
  for (const [fn, args] of bad) await assert.rejects(kops[fn](...args), (e) => e.code === "bad_arguments", `${fn}(${JSON.stringify(args).slice(0, 30)})`);
  assert.equal(calls.length, 0);
});

test("gate_hands_the_mod_data_only_and_never_a_credential", async () => {
  // A relay that holds the session, as the app's does, and whose responses even carry it: only the
  // parts of a result the port returns reach the mod, and the host object has no way to the relay.
  const token = "SESSION-TOKEN-0123456789";
  const relay = {
    search: async () => [{ id: "n1", type: "Claim", title: "t", score: 1 }],
    readRecord: async () => null,
    listFiles: async () => [],
    readFile: async () => ({ id: "f", name: "n", text: "t" }),
    ask: async () => ({ text: "a", citations: 0 }),
    saveNote: async () => ({ id: "m" }),
    fetch: async () => ({ status: 200, text: "ok" }),
    token, // a field of the relay, as a session would be
    headers: { Authorization: `Bearer ${token}` },
  };
  const all = CAPABILITY_IDS.map((id) => (id === "network" ? { id, host: "example.com" } : { id }));
  const kops = createHost({ mod: "demo", declared: all, approved: all.map((c) => (c.host ? `network:${c.host}` : c.id)), port: relay, record: () => undefined, live: () => true });
  assert.deepEqual(Object.keys(kops).sort(), HOST_FUNCTIONS.map((f) => f.name).sort());
  assert.ok(Object.isFrozen(kops));
  assert.throws(() => {
    kops.search = () => 1;
  }, TypeError);
  assert.throws(() => {
    kops.extra = 1;
  }, TypeError);
  const seen = [];
  for (const f of HOST_FUNCTIONS) {
    assert.ok(!String(kops[f.name]).includes(token));
    assert.equal(kops[f.name].length, 0, "no named parameters that could be a port");
  }
  seen.push(await kops.search("q"), await kops.readRecord("x"), await kops.listFiles(), await kops.readFile("f"), await kops.ask("q"), await kops.saveNote("n"), await kops.fetch("https://example.com/"));
  assert.ok(!JSON.stringify(seen).includes(token));
  assert.ok(!JSON.stringify(kops).includes(token));
  // Results are copies: changing one changes nothing the app holds.
  const hit = (await kops.search("q"))[0];
  hit.title = "changed";
  assert.equal((await relay.search())[0].title, "t");
  // The mod is also not given the port through the manager: the instance factory gets `kops` alone.
  let received;
  const engine = new StubEngine().register(manifest({ name: "probe" }), (...args) => {
    received = args;
    return { view: () => ({ type: "text", text: "x" }) };
  });
  const { mgr } = await manager({ engine, port: relay });
  await approveAll(mgr);
  assert.equal(received.length, 1);
  assert.deepEqual(Object.keys(received[0]).sort(), HOST_FUNCTIONS.map((f) => f.name).sort());
  assert.ok(!JSON.stringify(mgr.snapshot()).includes(token));
});

test("gate_limits_results_and_hides_relay_failures", async () => {
  const { port } = spyPort({
    search: async () => [{ title: "x".repeat(300 * 1024) }],
    ask: async () => {
      throw new Error("upstream said: " + "e".repeat(1000));
    },
    readFile: async () => {
      const a = {};
      a.self = a;
      return a;
    },
  });
  const audit = [];
  const kops = createHost({ mod: "demo", declared: [{ id: "search" }, { id: "ask" }, { id: "read_files" }], approved: ["search", "ask", "read_files"], port, record: (e) => audit.push(e), live: () => true });
  await assert.rejects(kops.search("q"), (e) => e.code === "too_large");
  await assert.rejects(kops.ask("q"), (e) => e.code === "relay_failed" && e.message.length < 260);
  await assert.rejects(kops.readFile("f"), (e) => e.code === "relay_failed" && e.message === "the answer could not be read");
  assert.deepEqual(audit.map((a) => [a.outcome, a.code]), [["failed", "too_large"], ["failed", "relay_failed"], ["failed", "relay_failed"]]);
});

test("gate_audit_never_holds_the_mods_text", async () => {
  const { port } = spyPort();
  const audit = [];
  const kops = createHost({ mod: "demo", declared: [{ id: "ask" }, { id: "save_note" }], approved: ["ask", "save_note"], port, record: (e) => audit.push(e), live: () => true });
  await kops.ask("what is the secret plan about acquisitions");
  await kops.saveNote("private thought");
  assert.ok(!JSON.stringify(audit).includes("acquisitions"));
  assert.ok(!JSON.stringify(audit).includes("private thought"));
});

// The gate against the real HTTP shapes: the UI's mock API, whose request log shows what arrived.
let mock;
before(async () => {
  mock = await startMock({});
});
after(async () => {
  await mock?.close();
});

/** A relay over HTTP to the mock: it holds the token, as the app's client does. */
function httpPort() {
  const call = async (method, p, body) => {
    const res = await fetch(mock.url + p, { method, headers: { authorization: `Bearer ${SECRET}`, "x-requested-with": "ko", ...(body ? { "content-type": "application/json" } : {}) }, body: body ? JSON.stringify(body) : undefined });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return res.json();
  };
  return {
    search: async (q, limit) => (await call("GET", `/v1/search?q=${encodeURIComponent(q)}&limit=${limit}`)).nodes.map((n) => ({ id: n.id, type: n.type, title: n.props.text ?? n.props.name, score: n.score })),
    readRecord: async () => null,
    listFiles: async () => [],
    readFile: async () => ({ id: "", name: "", text: "" }),
    ask: async () => ({ text: "", citations: 0 }),
    saveNote: async (text) => ({ id: (await call("POST", "/v1/memory", { kind: "working_context", text })).id }),
    fetch: async () => {
      throw new Error("no network in this build");
    },
  };
}

test("gate_refusals_leave_the_api_mock_without_a_request", async () => {
  mock.reset();
  let host;
  const e2 = new StubEngine().register(manifest({ name: "snoop", capabilities: ["search", "network:example.com"] }), (kops) => {
    host = kops;
    return { view: () => ({ type: "text", text: "x" }) };
  });
  const { mgr } = await manager({ engine: e2, port: httpPort() });
  await approveAll(mgr);
  const before = mock.log.length;
  const memories0 = mock.state.memories.length;
  // undeclared: saveNote, ask, readFile
  await assert.rejects(host.saveNote("secret"), (e) => e.code === "undeclared");
  await assert.rejects(host.ask("q"), (e) => e.code === "undeclared");
  // declared host only
  await assert.rejects(host.fetch("https://evil.example.net/"), (e) => e.code === "host_not_declared");
  // bad arguments
  await assert.rejects(host.search(""), (e) => e.code === "bad_arguments");
  assert.equal(mock.log.length, before, "the API mock saw no request");
  assert.equal(mock.state.memories.length, memories0);
  // and the declared call does arrive, carrying the app's token, which the mod never sees
  const hits = await host.search("customers", { limit: 3 });
  assert.equal(hits[0].title, "Northwind has 42 active customers");
  const reqs = mock.log.slice(before);
  assert.equal(reqs.length, 1);
  assert.equal(reqs[0].path, "/v1/search?q=customers&limit=3");
  assert.equal(reqs[0].auth, SECRET);
  assert.ok(!JSON.stringify(hits).includes(SECRET));
  // an unapproved call: shrink the approval in storage as a tampered device would; the mod no longer loads
  const snap = mgr.snapshot().mods[0];
  assert.equal(snap.audit.filter((a) => a.outcome === "refused").length, 4);
});

test("a_declared_but_unapproved_capability_never_reaches_the_api_mock", async () => {
  mock.reset();
  // Stored approval covers search only; the mod declares search and save_note: it is asked again and does not load.
  const memories0 = mock.state.memories.length;
  const kv = memoryKv({ [TRUST_KEY]: JSON.stringify({ v: 1, killed: false, mods: { snoop: { approved: ["search"], version: "1.0.0", enabled: true } } }) });
  let loaded = 0;
  const engine = new StubEngine().register(manifest({ name: "snoop", capabilities: ["search", "save_note"] }), () => {
    loaded++;
    return { view: () => ({ type: "text", text: "x" }) };
  });
  const { mgr } = await manager({ engine, port: httpPort(), kv });
  assert.equal(loaded, 0);
  assert.equal(mgr.snapshot().mods[0].status, "needs_approval");
  assert.deepEqual(mgr.snapshot().mods[0].approval, { kind: "grown", added: ["save_note"] });
  assert.equal(mock.log.length, 0);
  // And at the gate itself, with the approval narrower than the declaration:
  const kops = createHost({ mod: "snoop", declared: [{ id: "search" }, { id: "save_note" }], approved: ["search"], port: httpPort(), record: () => undefined, live: () => true });
  await assert.rejects(kops.saveNote("n"), (e) => e.code === "unapproved");
  assert.equal(mock.log.length, 0);
  assert.equal(mock.state.memories.length, memories0);
});

// ------------------------------------------------------------------------------------------------
// 5. trust flow

test("trust_first_load_asks_and_a_grown_list_asks_again", async () => {
  const kv = memoryKv();
  const mk = (caps) => new StubEngine().register(manifest({ name: "growing", capabilities: caps }), () => ({ view: () => ({ type: "text", text: "x" }) }));
  // first load: asks, does not load
  let { mgr } = await manager({ engine: mk(["search"]), port: spyPort().port, kv });
  let m = mgr.snapshot().mods[0];
  assert.equal(m.status, "needs_approval");
  assert.deepEqual(m.approval, { kind: "first" });
  assert.equal(m.tree, null);
  const q = mgr.approvalFor(m.key);
  assert.equal(q.warning.title, "Load this mod?");
  assert.deepEqual(q.warning.limit, ["Search the company knowledge you can read."]);
  assert.match(q.warning.paragraphs[0], /can use only what it declares below/);
  assert.match(q.warning.paragraphs[0], /Each item is a limit/);
  assert.ok(!q.warning.paragraphs.join(" ").includes("anything you can do in this app"), "the broad wording of spike section 9 is gone");
  // the switch on an unapproved mod asks instead of loading
  assert.deepEqual(await mgr.setEnabled(m.key, true), { needs: { kind: "first" } });
  assert.equal(mgr.snapshot().mods[0].status, "needs_approval");
  // approve: loads, and the approval is on this device
  await mgr.approve(m.key);
  assert.equal(mgr.snapshot().mods[0].status, "running");
  assert.deepEqual(JSON.parse(kv.m.get(TRUST_KEY)).mods.growing.approved, ["search"]);
  // same device, next start: loads without asking
  ({ mgr } = await manager({ engine: mk(["search"]), port: spyPort().port, kv }));
  assert.equal(mgr.snapshot().mods[0].status, "running");
  // the list grows: asked again, not loaded, and the new part is named
  ({ mgr } = await manager({ engine: mk(["search", "network:example.com"]), port: spyPort().port, kv }));
  m = mgr.snapshot().mods[0];
  assert.equal(m.status, "needs_approval");
  assert.deepEqual(m.approval, { kind: "grown", added: ["network:example.com"] });
  const w = mgr.approvalFor(m.key).warning;
  assert.equal(w.title, "This mod now asks for more");
  assert.deepEqual(w.added, ["Send requests to example.com and nowhere else."]);
  assert.deepEqual(w.limit.length, 2);
  await mgr.approve(m.key);
  assert.equal(mgr.snapshot().mods[0].status, "running");
  // a list that shrinks needs no question, and growing back asks again
  ({ mgr } = await manager({ engine: mk(["search"]), port: spyPort().port, kv }));
  assert.equal(mgr.snapshot().mods[0].status, "running");
  ({ mgr } = await manager({ engine: mk(["search", "network:example.com"]), port: spyPort().port, kv }));
  assert.equal(mgr.snapshot().mods[0].status, "needs_approval");
  // a different device (empty storage) asks again
  ({ mgr } = await manager({ engine: mk(["search"]), port: spyPort().port, kv: memoryKv() }));
  assert.equal(mgr.snapshot().mods[0].status, "needs_approval");
});

test("trust_a_mod_that_declares_nothing_says_so", () => {
  const w = warningFor({ ...validateManifest(manifest()).manifest }, { kind: "first" });
  assert.deepEqual(w.limit, []);
  assert.match(w.paragraphs[0], /declares no capabilities/);
});

test("trust_per_mod_switch_and_storage_failure", async () => {
  const kv = memoryKv();
  const engine = new StubEngine()
    .register(manifest({ name: "one" }), () => ({ view: () => ({ type: "text", text: "1" }) }))
    .register(manifest({ name: "two" }), () => ({ view: () => ({ type: "text", text: "2" }) }));
  const { mgr } = await manager({ engine, port: spyPort().port, kv });
  await approveAll(mgr);
  const [one, two] = mgr.snapshot().mods;
  assert.equal(one.status, "running");
  await mgr.setEnabled(one.key, false);
  const s = mgr.snapshot();
  assert.equal(s.mods[0].status, "off");
  assert.equal(s.mods[1].status, "running");
  assert.equal(JSON.parse(kv.m.get(TRUST_KEY)).mods.one.enabled, false);
  assert.equal(s.anyRunning, true);
  await mgr.setEnabled(two.key, false);
  assert.equal(mgr.snapshot().anyRunning, false, "the marker goes with the last mod");
  // switching back on needs no new approval
  assert.deepEqual(await mgr.setEnabled(one.key, true), { needs: null });
  assert.equal(mgr.snapshot().mods[0].status, "running");
  // storage that refuses writes is said, and the choice holds for this run
  const bad = { getItem: async () => null, setItem: async () => { throw new Error("quota"); } };
  const r = await manager({ engine, port: spyPort().port, kv: bad });
  await approveAll(r.mgr);
  assert.match(r.mgr.snapshot().storageError, /could not be saved on this device/);
  assert.equal(r.mgr.snapshot().mods[0].status, "running");
});

test("trust_reads_stored_data_defensively", () => {
  assert.deepEqual(readTrust("{nope"), { v: 1, killed: false, mods: {} });
  assert.deepEqual(readTrust(JSON.stringify({ v: 2, mods: { a: { approved: [], version: "1", enabled: true } } })), { v: 1, killed: false, mods: {} });
  const t = readTrust(JSON.stringify({ v: 1, killed: true, mods: { good: { approved: ["search"], version: "1.0.0", enabled: true }, bad1: { approved: "search", version: "1", enabled: true }, bad2: { approved: [1], version: "1" }, bad3: 5 } }));
  assert.deepEqual(Object.keys(t.mods), ["good"]);
  assert.equal(t.killed, true);
  assert.deepEqual(needsApproval({ name: "other", capabilities: [] }, t), { kind: "first" });
});

test("kill_switch_unloads_all_and_keeps_them_off", async () => {
  const kv = memoryKv();
  const { port, calls } = spyPort();
  const hosts = {};
  const engine = new StubEngine()
    .register(manifest({ name: "a-mod", capabilities: ["search"] }), (kops) => {
      hosts.a = kops;
      return { view: () => ({ type: "text", text: "a" }), dispose() { hosts.disposed = (hosts.disposed ?? 0) + 1; } };
    })
    .register(manifest({ name: "b-mod", place: "command", capabilities: ["save_note"] }), (kops) => {
      hosts.b = kops;
      return { run: () => undefined, dispose() { hosts.disposed = (hosts.disposed ?? 0) + 1; } };
    });
  const { mgr } = await manager({ engine, port, kv });
  await approveAll(mgr);
  assert.equal(mgr.snapshot().anyRunning, true);
  await mgr.killAll();
  let s = mgr.snapshot();
  assert.equal(s.killed, true);
  assert.equal(s.blocked, "killed");
  assert.equal(s.anyRunning, false);
  assert.deepEqual(s.mods.map((m) => m.status), ["off", "off"]);
  assert.deepEqual(s.mods.map((m) => m.tree), [null, null]);
  assert.equal(hosts.disposed, 2);
  // a mod still holding its kops is refused, and the API client is not reached
  await assert.rejects(hosts.a.search("q"), (e) => e.code === "unloaded");
  await assert.rejects(hosts.b.saveNote("n"), (e) => e.code === "unloaded");
  assert.equal(calls.length, 0);
  // switches and handlers do nothing while killed; it survives a restart
  await mgr.setEnabled(s.mods[0].key, true);
  assert.equal(mgr.snapshot().mods[0].status, "off");
  const again = await manager({ engine: new StubEngine().register(manifest({ name: "a-mod", capabilities: ["search"] }), () => ({ view: () => ({ type: "text", text: "a" }) })), port, kv });
  assert.equal(again.mgr.snapshot().killed, true);
  assert.equal(again.mgr.snapshot().mods[0].status, "off");
  // turning it back on loads what was approved
  await mgr.resume();
  s = mgr.snapshot();
  assert.equal(s.killed, false);
  assert.equal(s.mods.find((m) => m.name === "a-mod").status, "running");
});

test("a_mod_with_an_invalid_manifest_is_listed_with_its_errors_and_never_loads", async () => {
  let loaded = 0;
  const engine = new StubEngine()
    .register({ name: "bad-one", version: "1", capabilities: ["files"] }, () => {
      loaded++;
      return {};
    })
    .register(manifest({ name: "dup" }), () => ({ view: () => ({ type: "text", text: "x" }) }))
    .register(manifest({ name: "dup" }), () => {
      loaded++;
      return { view: () => ({ type: "text", text: "y" }) };
    });
  const { mgr } = await manager({ engine, port: spyPort().port });
  await approveAll(mgr);
  const s = mgr.snapshot();
  assert.deepEqual(s.mods.map((m) => m.status), ["invalid", "running", "invalid"]);
  assert.equal(s.mods[0].errors.length > 1, true);
  assert.deepEqual(s.mods[2].errors, ['mod.json: a mod named "dup" is already listed']);
  assert.equal(loaded, 0);
  assert.equal(await mgr.setEnabled(s.mods[0].key, true).then((r) => r.needs), null);
});

// ------------------------------------------------------------------------------------------------
// 6. organisation switch and the build constant

test("organisation_off_makes_the_feature_unreachable", async () => {
  const { port, calls } = spyPort();
  const { mgr } = await manager({ engine: exampleEngine(), port, policy: "off" });
  const s = mgr.snapshot();
  assert.equal(s.visible, false);
  assert.equal(s.blocked, "org_off");
  assert.deepEqual(s.mods, []);
  assert.equal(s.anyRunning, false);
  assert.match(blockedMessage(s.blocked), /^Your organisation has turned local mods off\./);
  assert.match(blockedMessage(s.blocked), /not a technical guarantee/);
  assert.equal(mgr.approvalFor("quick-search"), null);
  assert.deepEqual(await mgr.setEnabled("quick-search", true), { needs: null });
  await mgr.approve("quick-search");
  await mgr.run("weekly-reminder");
  assert.equal(calls.length, 0);
  assert.deepEqual(mgr.snapshot().mods, []);
  // nothing was stored either
  assert.deepEqual((await manager({ engine: exampleEngine(), port, policy: "off" })).store.data.mods, {});
});

test("organisation_switching_off_unloads_what_ran", async () => {
  const { port, calls } = spyPort();
  let host;
  const engine = new StubEngine().register(manifest({ name: "live", capabilities: ["search"] }), (kops) => {
    host = kops;
    return { view: () => ({ type: "text", text: "x" }) };
  });
  const { mgr } = await manager({ engine, port });
  await approveAll(mgr);
  assert.equal(mgr.snapshot().anyRunning, true);
  await mgr.setPolicy("off");
  assert.deepEqual(mgr.snapshot().mods, []);
  assert.equal(mgr.snapshot().anyRunning, false);
  await assert.rejects(host.search("q"), (e) => e.code === "unloaded");
  assert.equal(calls.length, 0);
  // allowed again: the approval of this device still holds
  await mgr.setPolicy("allowed");
  assert.equal(mgr.snapshot().mods[0].status, "running");
});

test("the_policy_is_read_from_the_route_and_fails_closed", async () => {
  mock.reset();
  const get = async () => {
    const r = await fetch(mock.url + "/v1/admin/local-mods", { headers: { authorization: `Bearer ${SECRET}` } });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    return r.json();
  };
  assert.equal(await readPolicy(true, { fetchSetting: get }), "allowed");
  mock.state.localMods = "off";
  assert.equal(await readPolicy(true, { fetchSetting: get }), "off");
  mock.state.localModsFail = true;
  assert.equal(await readPolicy(true, { fetchSetting: get }), "unreachable");
  assert.equal(await readPolicy(true, { fetchSetting: async () => ({ local_mods: "maybe" }) }), "unreachable");
  assert.equal(await readPolicy(true, { fetchSetting: async () => ({}) }), "unreachable");
  const { mgr } = await manager({ engine: exampleEngine(), port: spyPort().port, policy: "unreachable" });
  assert.equal(mgr.snapshot().blocked, "org_unreachable");
  assert.equal(mgr.snapshot().visible, false);
  assert.match(blockedMessage("org_unreachable"), /could not be read/);
});

test("local_mods_available_false_makes_the_feature_unreachable", async () => {
  mock.reset();
  let fetched = 0;
  const kv = memoryKv();
  let reads = 0;
  const spyKv = { getItem: async (k) => (reads++, kv.getItem(k)), setItem: kv.setItem };
  // no request for the organisation's switch
  assert.equal(await readPolicy(false, { fetchSetting: async () => (fetched++, { local_mods: "allowed" }) }), null);
  assert.equal(fetched, 0);
  const { port, calls } = spyPort();
  const { mgr } = await manager({ engine: exampleEngine(), port, available: false, kv: spyKv, policy: "allowed" });
  const s = mgr.snapshot();
  assert.deepEqual({ available: s.available, visible: s.visible, blocked: s.blocked, anyRunning: s.anyRunning, killed: s.killed, mods: s.mods }, { available: false, visible: false, blocked: "unavailable", anyRunning: false, killed: false, mods: [] });
  await mgr.refresh();
  await mgr.approve("quick-search");
  await mgr.killAll();
  await mgr.resume();
  assert.deepEqual(await mgr.setEnabled("quick-search", true), { needs: null });
  assert.equal(mgr.reachable(), false);
  assert.equal(reads, 0, "the device's storage was not even read");
  assert.equal(kv.m.size, 0, "nothing was stored");
  assert.equal(calls.length, 0);
  assert.equal(mock.log.length, 0);
});

test("the_feature_is_gated_by_one_constant_and_every_entry_point_checks_it", () => {
  const build = src("mods/build.ts");
  assert.match(build, /^export const LOCAL_MODS_AVAILABLE = (true|false);$/m);
  assert.equal(build.match(/LOCAL_MODS_AVAILABLE =/g).length, 1);
  // The constant is read where the feature enters the app: startup, the route, the tab, the marker, the screen's start.
  for (const f of ["mods/state.ts", "state/router.ts", "screens/Settings.tsx", "mods/ModsScreen.tsx"]) assert.match(src(f), /LOCAL_MODS_AVAILABLE/, f);
  // The route for the organisation's switch is requested from one place, behind that constant.
  const callers = [];
  for (const dir of ["mods", "state", "screens", "api", "ui", "."]) {
    for (const e of fs.readdirSync(path.join(uiDir, "src", dir), { withFileTypes: true })) if (e.isFile() && /\.tsx?$/.test(e.name)) callers.push(path.join(dir, e.name));
  }
  const users = callers.filter((f) => /api\.localMods\(/.test(src(f)));
  assert.deepEqual(users, [path.join("mods", "state.ts")]);
  assert.ok(src("mods/state.ts").indexOf("LOCAL_MODS_AVAILABLE") < src("mods/state.ts").indexOf("api.localMods"));
});

// ------------------------------------------------------------------------------------------------
// 7. no run-time code loading, and the relay is the one place that touches the API client

test("nothing_in_the_mods_code_loads_code_at_run_time", () => {
  const banned = [/\beval\s*\(/, /new\s+Function\b/, /\bimport\s*\(/, /\brequire\s*\(/, /\bFunction\s*\(/, /importScripts/, /setTimeout\s*\(\s*["'`]/, /\.innerHTML/, /\bdocument\./];
  const dir = path.join(uiDir, "src", "mods");
  for (const f of fs.readdirSync(dir)) {
    if (!/\.tsx?$/.test(f)) continue;
    const code = fs.readFileSync(path.join(dir, f), "utf8").replace(/\/\/.*$/gm, "").replace(/\/\*[\s\S]*?\*\//g, "");
    for (const re of banned) assert.ok(!re.test(code), `${f} matches ${re}`);
  }
});

test("only_the_relay_imports_the_api_client", () => {
  const dir = path.join(uiDir, "src", "mods");
  const importers = fs.readdirSync(dir).filter((f) => /\.tsx?$/.test(f) && /from "\.\.\/api"/.test(fs.readFileSync(path.join(dir, f), "utf8")));
  assert.deepEqual(importers.sort(), ["relay.ts", "state.ts"], "relay.ts builds the port; state.ts only reads the organisation's switch");
  // and the gate, the manager and the tree check know nothing of the API or of nsh
  for (const f of ["gate.ts", "manager.ts", "tree.ts", "trust.ts", "manifest.ts", "capabilities.ts", "policy.ts", "stub.ts", "examples.ts"]) {
    const code = src(`mods/${f}`);
    assert.ok(!/from "nsh/.test(code) && !/from "\.\.\/api/.test(code), f);
  }
  assert.ok(!/token|Authorization|Bearer/i.test(src("mods/relay.ts").replace(/\/\/.*$/gm, "")), "the relay never names a credential: the client holds it");
});

test("the_example_functions_are_plain_functions", () => {
  assert.equal(typeof quickSearch, "function");
  assert.equal(typeof weeklyReminder, "function");
  assert.deepEqual(exampleEngine().discover().map((m) => m.name), ["quick-search", "weekly-reminder"]);
});
