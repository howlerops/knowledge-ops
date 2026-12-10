// The capability gate (spec 0120).
//
// `createHost` builds the one object a mod receives (`kops`). It is the ONLY way a mod reaches anything:
//
//  - Every function is built from `HOST_FUNCTIONS`; each one needs a capability.
//  - A call is checked in this order, and the first failure rejects with a `KopsError` and is recorded:
//      unloaded -> undeclared -> unapproved -> bad arguments -> (network) host not declared / not approved.
//  - Only after every check does the gate call the `ModApiPort`, the app's relay to its own API client.
//    The port is a closure variable here: it is not a property of `kops`, so the mod cannot name it.
//  - The mod receives plain JSON copies of results, never the response object, headers or the session.
//    There is no session token anywhere in this module: the relay behind the port holds the session.
//
// Pure TypeScript with no `nsh` import.

import { MAX_RESULT_BYTES, HOST_FUNCTIONS, capKey } from "./capabilities";
import type { Capability, HostFunction, ModApiPort } from "./capabilities";

export type KopsErrorCode = "undeclared" | "unapproved" | "host_not_declared" | "bad_arguments" | "too_large" | "relay_failed" | "unloaded";

/** What a refused or failed host call rejects with (`kops.d.ts` has the same shape for the mod author). */
export class KopsError extends Error {
  code: KopsErrorCode;
  fn: string;
  constructor(code: KopsErrorCode, fn: string, message: string) {
    super(message);
    this.name = "KopsError";
    this.code = code;
    this.fn = fn;
  }
}

export interface AuditEntry {
  /** A counter per gate, not a clock: the log is deterministic. */
  seq: number;
  mod: string;
  fn: string;
  capability: string;
  outcome: "ok" | "refused" | "failed";
  code: KopsErrorCode | null;
  /** Never the mod's arguments (a question or a note is the person's text): only the host of a network call. */
  detail: string;
}

export type Kops = Readonly<Record<string, (...args: unknown[]) => Promise<unknown>>>;

export interface GateOptions {
  mod: string;
  /** What mod.json declared. */
  declared: readonly Capability[];
  /** What the person approved (canonical strings, `capKey`). Counts only where also declared. */
  approved: readonly string[];
  /** The app's relay. Never reachable from `kops`. */
  port: ModApiPort;
  record: (e: AuditEntry) => void;
  /** False once the mod is unloaded (kill switch, switch off, organisation off): every call is refused. */
  live: () => boolean;
}

const HTTPS_URL = /^https:\/\/([^/?#:@\\\s]+)(?::443)?(?:[/?#]|$)/;

/** The lower-case host of an https address, or null. Userinfo, other ports, other schemes and odd characters give null. */
export function httpsHost(url: string): string | null {
  if (/[\s\u0000-\u001f\u007f]/.test(url)) return null;
  const m = HTTPS_URL.exec(url);
  return m === null ? null : m[1].toLowerCase();
}

export function createHost(opts: GateOptions): Kops {
  let seq = 0;
  const approved = new Set(opts.approved);

  const entry = (def: HostFunction, outcome: AuditEntry["outcome"], code: KopsErrorCode | null, detail: string): void => {
    opts.record({ seq: ++seq, mod: opts.mod, fn: def.name, capability: def.capability, outcome, code, detail });
  };

  const call = async (def: HostFunction, args: unknown[]): Promise<unknown> => {
    let detail = "";
    const refuse = (code: KopsErrorCode, message: string): never => {
      entry(def, "refused", code, detail);
      throw new KopsError(code, def.name, message);
    };
    const capName = def.capability === "network" ? "network:<host>" : def.capability;
    if (!opts.live()) refuse("unloaded", "this mod is not loaded");
    const mine = opts.declared.filter((c) => c.id === def.capability);
    if (mine.length === 0) refuse("undeclared", `${def.name} needs the "${capName}" capability, which this mod did not declare in mod.json`);
    if (!mine.some((c) => approved.has(capKey(c)))) refuse("unapproved", `${def.name} needs the "${capName}" capability, which has not been approved on this device`);
    const bad = def.check(args);
    if (bad !== null) refuse("bad_arguments", bad);

    let host = "";
    if (def.capability === "network") {
      const h = httpsHost(String(args[0]));
      if (h === null) return refuse("bad_arguments", "url must be an https address with a host name (no user name, no port other than 443)");
      host = h;
      detail = h;
      const entryFor = mine.find((c) => c.host === h);
      if (entryFor === undefined) refuse("host_not_declared", `${h} is not one of the hosts this mod declared (${mine.map((c) => c.host).join(", ")})`);
      else if (!approved.has(capKey(entryFor))) refuse("unapproved", `network:${h} has not been approved on this device`);
    }

    // Every check passed: the first and only place the relay is called.
    let result: unknown;
    try {
      result = await dispatch(opts.port, def.name, args, host);
    } catch (e) {
      entry(def, "failed", "relay_failed", detail);
      const why = e instanceof Error ? e.message : String(e);
      throw new KopsError("relay_failed", def.name, `the request failed: ${why.slice(0, 200)}`);
    }
    let copy: string;
    try {
      copy = JSON.stringify(result === undefined ? null : result);
    } catch (_) {
      entry(def, "failed", "relay_failed", detail);
      throw new KopsError("relay_failed", def.name, "the answer could not be read");
    }
    if (copy.length > MAX_RESULT_BYTES) {
      entry(def, "failed", "too_large", detail);
      throw new KopsError("too_large", def.name, `the answer is larger than ${MAX_RESULT_BYTES} bytes`);
    }
    entry(def, "ok", null, detail);
    return JSON.parse(copy) as unknown;
  };

  const host: Record<string, (...args: unknown[]) => Promise<unknown>> = {};
  for (const def of HOST_FUNCTIONS) host[def.name] = (...args: unknown[]) => call(def, args);
  return Object.freeze(host);
}

/** Maps a checked call to the port. Arguments were validated by `HostFunction.check`. */
function dispatch(port: ModApiPort, fn: string, args: unknown[], host: string): Promise<unknown> {
  switch (fn) {
    case "search": {
      const o = args[1] as { limit?: number } | undefined;
      return port.search(args[0] as string, o?.limit ?? 10);
    }
    case "readRecord":
      return port.readRecord(args[0] as string);
    case "listFiles":
      return port.listFiles((args[0] as string | undefined) ?? "");
    case "readFile":
      return port.readFile(args[0] as string);
    case "ask":
      return port.ask(args[0] as string);
    case "saveNote":
      return port.saveNote(args[0] as string);
    case "fetch":
      return port.fetch(args[0] as string, host);
    default:
      return Promise.reject(new Error(`no such host function: ${fn}`));
  }
}
