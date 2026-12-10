// The trust record and the warning (spec 0120, ADR 0015 decision 3).
//
// Approval is stored per device (this storage is the device's) and per mod (by name). It is asked for
// the first time a mod loads and again whenever the declared list grows; a list that shrinks needs no
// question but narrows what is stored, so growing it back asks again. The warning names the declared
// capabilities as the LIMIT of what the mod can do through the app.
//
// Pure TypeScript with no `nsh` import: storage is a port.

import { capKey, describeCapability } from "./capabilities";
import type { Manifest } from "./manifest";

export interface TrustRecord {
  /** Canonical capability strings the person approved, a subset of what the mod declares. */
  approved: string[];
  /** The version that was approved (informational: a new version with the same list is not asked again). */
  version: string;
  /** The switch in Local mods. Off means it does not load, approved or not. */
  enabled: boolean;
}

export interface TrustData {
  v: 1;
  /** The kill switch: nothing loads while true. Kept across restarts until the person turns it off. */
  killed: boolean;
  mods: Record<string, TrustRecord>;
}

export const TRUST_KEY = "kops.local-mods.trust.v1";

export const emptyTrust = (): TrustData => ({ v: 1, killed: false, mods: {} });

/** The device's key-value storage (nsh `Storage` in the app). */
export interface KeyValue {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

/** Reads stored trust defensively: anything that is not the exact shape is dropped, never trusted. */
export function readTrust(text: string | null): TrustData {
  const out = emptyTrust();
  if (text === null) return out;
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch (_) {
    return out;
  }
  if (typeof raw !== "object" || raw === null || (raw as { v?: unknown }).v !== 1) return out;
  const r = raw as { killed?: unknown; mods?: unknown };
  out.killed = r.killed === true;
  if (typeof r.mods === "object" && r.mods !== null && !Array.isArray(r.mods)) {
    for (const [name, rec] of Object.entries(r.mods as Record<string, unknown>)) {
      if (typeof rec !== "object" || rec === null) continue;
      const x = rec as { approved?: unknown; version?: unknown; enabled?: unknown };
      if (!Array.isArray(x.approved) || !x.approved.every((a) => typeof a === "string") || typeof x.version !== "string") continue;
      out.mods[name] = { approved: x.approved as string[], version: x.version, enabled: x.enabled === true };
    }
  }
  return out;
}

export type Approval = { kind: "first" } | { kind: "grown"; added: string[] } | null;

/** What the person must be asked before this manifest loads, or null when the approval covers it. */
export function needsApproval(m: Pick<Manifest, "name" | "capabilities">, data: TrustData): Approval {
  const rec = data.mods[m.name];
  if (rec === undefined) return { kind: "first" };
  const added = m.capabilities.map(capKey).filter((k) => !rec.approved.includes(k));
  return added.length > 0 ? { kind: "grown", added } : null;
}

/** The trust store: in-memory copy, written through to the device's storage. */
export class TrustStore {
  data: TrustData = emptyTrust();
  private kv: KeyValue;
  constructor(kv: KeyValue) {
    this.kv = kv;
  }
  async load(): Promise<void> {
    try {
      this.data = readTrust(await this.kv.getItem(TRUST_KEY));
    } catch (_) {
      this.data = emptyTrust();
    }
  }
  /** A write that fails leaves the in-memory value (this run) and says so by returning false. */
  async save(): Promise<boolean> {
    try {
      await this.kv.setItem(TRUST_KEY, JSON.stringify(this.data));
      return true;
    } catch (_) {
      return false;
    }
  }
  approve(m: Manifest): void {
    const prev = this.data.mods[m.name];
    this.data.mods[m.name] = { approved: m.capabilities.map(capKey), version: m.version, enabled: prev?.enabled ?? true };
  }
  /** Narrows the approval to what the mod declares now (a list that shrank). */
  narrow(m: Manifest): void {
    const rec = this.data.mods[m.name];
    if (rec === undefined) return;
    const declared = m.capabilities.map(capKey);
    rec.approved = rec.approved.filter((a) => declared.includes(a));
  }
  setEnabled(name: string, on: boolean): void {
    const rec = this.data.mods[name];
    if (rec !== undefined) rec.enabled = on;
  }
  forget(name: string): void {
    delete this.data.mods[name];
  }
  setKilled(on: boolean): void {
    this.data.killed = on;
  }
}

export interface Warning {
  title: string;
  /** Who and what, one line. */
  subject: string;
  paragraphs: string[];
  /** What the mod declared, in the words of `describeCapability`, as the limit. */
  limit: string[];
  /** Only the part that is new, when the list grew. */
  added: string[];
  actions: { cancel: string; load: string };
}

/**
 * The text before a mod loads. Reworded from spike 0102 section 9, which assumed a broad relay ("this
 * code can do anything you can do in this app"): ADR 0015 decision 3 replaced that with the declared list.
 */
export function warningFor(m: Manifest, approval: Exclude<Approval, null>): Warning {
  const added = approval.kind === "grown" ? approval.added : [];
  const caps = m.capabilities;
  return {
    title: approval.kind === "grown" ? "This mod now asks for more" : "Load this mod?",
    subject: `${m.title} (${m.name} ${m.version}) by ${m.author}`,
    paragraphs: [
      caps.length === 0
        ? "This mod declares no capabilities. It can draw what it likes inside its own panel, but it cannot read your knowledge, files or notes, ask questions, save anything or contact any address."
        : "This mod can use only what it declares below, and only through this app. Each item is a limit: a call to anything else is refused and recorded, and you can see the refusals under Local mods.",
      "What it declares, it can do as you. Anything it reads is read with your access, and what it sends to a named address leaves your organisation. The mod's code is not reviewed by us or by your organisation.",
      "Only load code you wrote, code you have read, or code from someone you trust. If an assistant wrote it for you, read what it changed first. You will be asked again if the list grows.",
    ],
    limit: caps.map(describeCapability),
    added: caps.filter((c) => added.includes(capKey(c))).map(describeCapability),
    actions: { cancel: "Cancel", load: "Load on this device" },
  };
}
