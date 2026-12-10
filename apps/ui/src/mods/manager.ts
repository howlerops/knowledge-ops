// The mod manager (spec 0120): which mods exist, which are approved and on, what each one drew last.
//
// It is the only place that connects the four parts: the engine (a stub here, QuickJS later), the
// gate (what a mod can call), the trust record (what the person approved) and the tree check (what
// the renderer may draw). It holds no `nsh` signals so Node can test it; `state.ts` mirrors its
// snapshot into signals for the screens.
//
// Nothing here loads code: `ModEngine.instantiate` is given a manifest and returns an instance. In
// this item the engine is a registry of plain functions (`stub.ts`).

import type { ModApiPort } from "./capabilities";
import { createHost } from "./gate";
import type { AuditEntry, Kops } from "./gate";
import { validateManifest } from "./manifest";
import type { Manifest } from "./manifest";
import { checkTree } from "./tree";
import type { Issue, Node } from "./tree";
import { needsApproval, warningFor } from "./trust";
import type { Approval, TrustStore, Warning } from "./trust";

export interface ModEvent {
  value?: string;
}

/** What a loaded mod is: a tree on demand, handlers by id, and for a command something to run. */
export interface ModInstance {
  view?(): unknown;
  handlers?: Record<string, (event: ModEvent) => void | Promise<void>>;
  run?(): void | Promise<void>;
  dispose?(): void;
}

export interface ModEngine {
  /** The raw `mod.json` objects of the mods this engine could load (not yet validated). */
  discover(): unknown[];
  /** Builds the mod, handing it `kops` and nothing else. Throwing is a load error shown to the person. */
  instantiate(manifest: Manifest, kops: Kops): ModInstance | Promise<ModInstance>;
}

/** The organisation switch as the client knows it. Only `allowed` lets anything load. */
export type Policy = "pending" | "allowed" | "off" | "unreachable";

export type Blocked = "unavailable" | "pending" | "org_off" | "org_unreachable" | "killed" | null;

export type Status = "invalid" | "needs_approval" | "off" | "running" | "error";

export interface ModView {
  key: string;
  name: string;
  title: string;
  manifest: Manifest | null;
  /** The validator's messages for a manifest that is refused. */
  errors: string[];
  status: Status;
  approval: Approval;
  enabled: boolean;
  /** Tree drawn last (the last good one). */
  tree: Node | null;
  /** What was dropped from the last good tree. */
  issues: Issue[];
  /** The mod's current error, shown to its owner. The last good tree stays. */
  error: string | null;
  audit: AuditEntry[];
}

export interface Snapshot {
  available: boolean;
  policy: Policy;
  blocked: Blocked;
  /** The loader UI shows only when true. */
  visible: boolean;
  killed: boolean;
  /** At least one mod is running: the persistent "Local mods on" marker. */
  anyRunning: boolean;
  /** Saving the approvals failed (they last for this run only). */
  storageError: string | null;
  mods: ModView[];
}

interface Slot {
  key: string;
  manifest: Manifest | null;
  errors: string[];
  instance: ModInstance | null;
  live: boolean;
  tree: Node | null;
  issues: Issue[];
  handlers: string[];
  error: string | null;
  audit: AuditEntry[];
  title: string;
}

const AUDIT_KEEP = 100;

export interface ManagerOptions {
  /** `LOCAL_MODS_AVAILABLE`. False: the manager does nothing and reads nothing. */
  available: boolean;
  engine: ModEngine;
  port: ModApiPort;
  store: TrustStore;
}

export class ModManager {
  private opts: ManagerOptions;
  private slots = new Map<string, Slot>();
  private policy: Policy = "pending";
  private storageError: string | null = null;
  private listeners = new Set<(s: Snapshot) => void>();
  private ready = false;

  constructor(opts: ManagerOptions) {
    this.opts = opts;
  }

  subscribe(fn: (s: Snapshot) => void): () => void {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  }

  private emit(): void {
    const s = this.snapshot();
    for (const fn of this.listeners) fn(s);
  }

  blocked(): Blocked {
    if (!this.opts.available) return "unavailable";
    if (this.policy === "pending") return "pending";
    if (this.policy === "off") return "org_off";
    if (this.policy === "unreachable") return "org_unreachable";
    if (this.opts.store.data.killed) return "killed";
    return null;
  }

  /** The feature can show and load: built in, and the organisation allows it. (The kill switch still shows the list.) */
  reachable(): boolean {
    return this.opts.available && this.policy === "allowed";
  }

  /** Reads the device's trust record. Does nothing when the feature is not built in. */
  async init(): Promise<void> {
    if (!this.opts.available) return;
    await this.opts.store.load();
    this.ready = true;
    if (this.policy === "allowed") await this.refresh();
    this.emit();
  }

  /** The organisation's answer. Anything but `allowed` unloads every mod and empties the list. */
  async setPolicy(p: Policy): Promise<void> {
    if (!this.opts.available) return;
    this.policy = p;
    if (p !== "allowed") {
      this.unloadAll();
      this.slots.clear();
      this.emit();
      return;
    }
    await this.refresh();
  }

  /** Looks at what the engine offers and loads what is approved and on. */
  async refresh(): Promise<void> {
    if (!this.reachable() || !this.ready) return;
    const seen = new Set<string>();
    let n = 0;
    for (const raw of this.opts.engine.discover()) {
      n++;
      const v = validateManifest(raw);
      if (!v.ok) {
        const label = typeof (raw as { name?: unknown } | null)?.name === "string" ? String((raw as { name: string }).name) : `(unnamed mod ${n})`;
        const key = `invalid:${n}`;
        seen.add(key);
        this.slots.set(key, this.blank(key, null, v.errors, label));
        continue;
      }
      const m = v.manifest;
      if (seen.has(m.name)) {
        const key = `invalid:${n}`;
        seen.add(key);
        this.slots.set(key, this.blank(key, null, [`mod.json: a mod named "${m.name}" is already listed`], m.name));
        continue;
      }
      seen.add(m.name);
      const prev = this.slots.get(m.name);
      if (prev?.manifest != null && JSON.stringify(prev.manifest) === JSON.stringify(m)) continue;
      if (prev !== undefined) this.unload(prev);
      this.slots.set(m.name, this.blank(m.name, m, [], m.title));
    }
    for (const k of [...this.slots.keys()]) {
      if (!seen.has(k)) {
        const s = this.slots.get(k);
        if (s !== undefined) this.unload(s);
        this.slots.delete(k);
      }
    }
    for (const slot of this.slots.values()) {
      if (slot.manifest !== null) {
        this.opts.store.narrow(slot.manifest);
        await this.maybeLoad(slot);
      }
    }
    await this.persist();
    this.emit();
  }

  private blank(key: string, manifest: Manifest | null, errors: string[], title: string): Slot {
    return { key, manifest, errors, instance: null, live: false, tree: null, issues: [], handlers: [], error: null, audit: [], title };
  }

  private rec(name: string) {
    return this.opts.store.data.mods[name];
  }

  private canLoad(slot: Slot): boolean {
    const m = slot.manifest;
    if (m === null || this.blocked() !== null) return false;
    const r = this.rec(m.name);
    return r !== undefined && r.enabled && needsApproval(m, this.opts.store.data) === null;
  }

  private async maybeLoad(slot: Slot): Promise<void> {
    if (slot.live || !this.canLoad(slot)) return;
    await this.load(slot);
  }

  private async load(slot: Slot): Promise<void> {
    const m = slot.manifest;
    if (m === null) return;
    const kops = createHost({
      mod: m.name,
      declared: m.capabilities,
      approved: this.rec(m.name)?.approved ?? [],
      port: this.opts.port,
      live: () => slot.live,
      record: (e) => {
        slot.audit.push(e);
        if (slot.audit.length > AUDIT_KEEP) slot.audit.splice(0, slot.audit.length - AUDIT_KEEP);
      },
    });
    slot.live = true;
    slot.error = null;
    try {
      const inst = await this.opts.engine.instantiate(m, kops);
      if (m.place === "panel" && typeof inst.view !== "function") throw new Error('a panel mod must return an instance with view()');
      if (m.place === "command" && typeof inst.run !== "function") throw new Error('a command mod must return an instance with run()');
      if (!slot.live) {
        // Unloaded while it was being built.
        inst.dispose?.();
        return;
      }
      slot.instance = inst;
      if (m.place === "panel") this.draw(slot);
    } catch (e) {
      slot.live = false;
      slot.instance = null;
      slot.error = `could not load: ${msg(e)}`;
    }
  }

  /** Calls view() and keeps the result only if it passes the tree check; otherwise the last good tree stays. */
  private draw(slot: Slot): void {
    const inst = slot.instance;
    if (inst === null || typeof inst.view !== "function") return;
    let raw: unknown;
    try {
      raw = inst.view();
    } catch (e) {
      slot.error = `view() failed: ${msg(e)}`;
      return;
    }
    const r = checkTree(raw);
    if (!r.ok) {
      slot.error = `the tree was refused: ${r.error}`;
      return;
    }
    slot.tree = r.tree;
    slot.issues = r.dropped;
    slot.handlers = r.handlers;
    slot.error = null;
  }

  private unload(slot: Slot): void {
    slot.live = false;
    const inst = slot.instance;
    slot.instance = null;
    slot.tree = null;
    slot.issues = [];
    slot.handlers = [];
    slot.error = null;
    try {
      inst?.dispose?.();
    } catch (_) {
      // a mod that fails to dispose is already unloaded
    }
  }

  private unloadAll(): void {
    for (const s of this.slots.values()) this.unload(s);
  }

  private async persist(): Promise<void> {
    const ok = await this.opts.store.save();
    this.storageError = ok ? null : "Your choice could not be saved on this device. It holds for now, and you will be asked again next time.";
  }

  // ---- what the screens call -----------------------------------------------------------

  /** The approval question for a mod, or null when none is due. */
  approvalFor(key: string): { approval: Exclude<Approval, null>; warning: Warning } | null {
    const m = this.slots.get(key)?.manifest;
    if (m === undefined || m === null) return null;
    const a = needsApproval(m, this.opts.store.data);
    return a === null ? null : { approval: a, warning: warningFor(m, a) };
  }

  /** The person pressed "Load on this device" on the warning. Stores exactly what is declared now. */
  async approve(key: string): Promise<void> {
    const slot = this.slots.get(key);
    if (slot?.manifest == null || !this.reachable()) return;
    this.opts.store.approve(slot.manifest);
    this.opts.store.setEnabled(slot.manifest.name, true);
    await this.persist();
    await this.maybeLoad(slot);
    this.emit();
  }

  /**
   * The switch. Turning on a mod that needs approval does not load it: it returns the question
   * (`needs`) for the screen to ask; `approve` finishes it.
   */
  async setEnabled(key: string, on: boolean): Promise<{ needs: Approval }> {
    const slot = this.slots.get(key);
    if (slot?.manifest == null || !this.reachable()) return { needs: null };
    const m = slot.manifest;
    if (!on) {
      this.opts.store.setEnabled(m.name, false);
      this.unload(slot);
      await this.persist();
      this.emit();
      return { needs: null };
    }
    const needs = needsApproval(m, this.opts.store.data);
    if (needs !== null) return { needs };
    this.opts.store.setEnabled(m.name, true);
    await this.persist();
    await this.maybeLoad(slot);
    this.emit();
    return { needs: null };
  }

  /** The kill switch: unloads every mod now and keeps nothing loading until `resume`. */
  async killAll(): Promise<void> {
    if (!this.opts.available) return;
    this.opts.store.setKilled(true);
    this.unloadAll();
    await this.persist();
    this.emit();
  }

  async resume(): Promise<void> {
    if (!this.opts.available) return;
    this.opts.store.setKilled(false);
    await this.persist();
    await this.refresh();
    this.emit();
  }

  /** A handler id from the tree was used (a button pressed, an input changed). Ids the tree did not name are refused. */
  async dispatch(key: string, id: string, event: ModEvent = {}): Promise<void> {
    const slot = this.slots.get(key);
    if (slot === undefined || !slot.live || slot.instance === null || this.blocked() !== null) return;
    if (!slot.handlers.includes(id)) {
      slot.error = `"${id.slice(0, 48)}" is not a handler named in the tree`;
      this.emit();
      return;
    }
    const fn = slot.instance.handlers?.[id];
    if (typeof fn !== "function") {
      slot.error = `the tree names the handler "${id}" but the mod has none`;
      this.emit();
      return;
    }
    const clean: ModEvent = typeof event.value === "string" ? { value: event.value.slice(0, 2000) } : {};
    try {
      await fn(clean);
    } catch (e) {
      slot.error = `handler "${id}" failed: ${msg(e)}`;
      this.emit();
      return;
    }
    if (slot.live) this.draw(slot);
    this.emit();
  }

  /** Runs a command mod. */
  async run(key: string): Promise<void> {
    const slot = this.slots.get(key);
    if (slot === undefined || !slot.live || slot.instance === null || slot.manifest?.place !== "command" || this.blocked() !== null) return;
    try {
      slot.error = null;
      await slot.instance.run?.();
    } catch (e) {
      slot.error = `run() failed: ${msg(e)}`;
    }
    this.emit();
  }

  snapshot(): Snapshot {
    const blocked = this.blocked();
    const visible = this.reachable();
    const mods: ModView[] = [];
    if (visible) {
      for (const s of this.slots.values()) {
        const m = s.manifest;
        const approval = m === null ? null : needsApproval(m, this.opts.store.data);
        const enabled = m !== null && this.rec(m.name)?.enabled === true;
        const status: Status = m === null ? "invalid" : approval !== null ? "needs_approval" : s.live ? (s.error !== null && s.tree === null && m.place === "panel" ? "error" : "running") : s.error !== null ? "error" : "off";
        mods.push({
          key: s.key,
          name: m?.name ?? s.title,
          title: s.title,
          manifest: m,
          errors: s.errors,
          status,
          approval,
          enabled: enabled && approval === null,
          tree: s.tree,
          issues: s.issues.slice(),
          error: s.error,
          audit: s.audit.slice(),
        });
      }
    }
    return {
      available: this.opts.available,
      policy: this.policy,
      blocked,
      visible,
      killed: this.opts.available && this.opts.store.data.killed,
      anyRunning: visible && mods.some((m) => m.status === "running"),
      storageError: this.storageError,
      mods,
    };
  }
}

function msg(e: unknown): string {
  const s = e instanceof Error ? e.message : String(e);
  return s.slice(0, 300);
}
