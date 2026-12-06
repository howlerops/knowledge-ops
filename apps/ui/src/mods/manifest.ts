// `mod.json`: the validator (spec 0120). Exact messages, collected (not first-error), and closed:
// an unknown field or capability is an error, never ignored.

import { CAPABILITY_IDS, CAPABILITIES, capKey, parseCapability } from "./capabilities";
import type { Capability } from "./capabilities";

export const PLACES = ["panel", "command"] as const;
export type Place = (typeof PLACES)[number];

export const FIELDS = ["name", "version", "author", "entry", "place", "title", "capabilities"] as const;
export const MAX_NETWORK_HOSTS = 8;

export interface Manifest {
  name: string;
  version: string;
  author: string;
  entry: string;
  place: Place;
  /** What the person sees in lists and what a command is called. Defaults to `name`. */
  title: string;
  /** Parsed, in the order written. */
  capabilities: Capability[];
}

export type ManifestResult = { ok: true; manifest: Manifest } | { ok: false; errors: string[] };

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const q = (v: string) => JSON.stringify(v);

/** The capability strings of a manifest, in canonical spelling. */
export function declaredKeys(m: Pick<Manifest, "capabilities">): string[] {
  return m.capabilities.map(capKey);
}

/** Parses the text of a mod.json and validates it. */
export function parseManifest(text: string): ManifestResult {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch (_) {
    return { ok: false, errors: ["mod.json is not valid JSON"] };
  }
  return validateManifest(raw);
}

export function validateManifest(raw: unknown): ManifestResult {
  if (!isObject(raw)) return { ok: false, errors: ["mod.json must be a JSON object"] };
  const errors: string[] = [];
  for (const k of Object.keys(raw)) {
    if (!(FIELDS as readonly string[]).includes(k)) errors.push(`mod.json: unknown field ${q(k)} (known: ${FIELDS.join(", ")})`);
  }
  const need = (k: string): unknown => {
    if (raw[k] === undefined) {
      errors.push(`mod.json: ${q(k)} is required`);
      return undefined;
    }
    return raw[k];
  };
  const str = (k: string, v: unknown, re: RegExp, rule: string, max: number): string | null => {
    if (v === undefined) return null;
    if (typeof v !== "string") {
      errors.push(`mod.json: ${q(k)} must be a string`);
      return null;
    }
    if (v.length > max || !re.test(v)) {
      errors.push(`mod.json: ${q(k)} ${rule}`);
      return null;
    }
    return v;
  };

  const name = str("name", need("name"), /^[a-z][a-z0-9-]{1,39}$/, "must be 2 to 40 characters: lower-case letters, digits and \"-\", starting with a letter", 40);
  const version = str("version", need("version"), /^(0|[1-9]\d{0,5})\.(0|[1-9]\d{0,5})\.(0|[1-9]\d{0,5})$/, "must look like 1.2.3", 20);
  const author = str("author", need("author"), /^[^\u0000-\u001f<>]{1,80}$/, "must be 1 to 80 characters without control characters, < or >", 80);
  const entryRaw = need("entry");
  let entry: string | null = null;
  if (typeof entryRaw === "string" && (entryRaw.split("/").some((p) => p === ".." || p === "." ) || entryRaw.includes("//"))) {
    errors.push(`mod.json: "entry" must not contain "..", "." or empty path parts`);
  } else {
    entry = str("entry", entryRaw, /^[A-Za-z0-9_][A-Za-z0-9_./-]*\.js$/, "must be a relative path to a .js file inside the mod folder", 120);
  }
  let place: Place | null = null;
  const placeRaw = need("place");
  if (placeRaw !== undefined) {
    if (typeof placeRaw === "string" && (PLACES as readonly string[]).includes(placeRaw)) place = placeRaw as Place;
    else errors.push(`mod.json: "place" must be one of ${PLACES.map(q).join(", ")}`);
  }
  const title = raw.title === undefined ? null : str("title", raw.title, /^[^\u0000-\u001f<>]{1,60}$/, "must be 1 to 60 characters without control characters, < or >", 60);

  const caps: Capability[] = [];
  const capsRaw = need("capabilities");
  if (capsRaw !== undefined) {
    if (!Array.isArray(capsRaw)) {
      errors.push('mod.json: "capabilities" must be a list (it may be empty)');
    } else {
      const seen = new Set<string>();
      capsRaw.forEach((c, i) => {
        const at = `"capabilities[${i}]"`;
        if (typeof c !== "string") {
          errors.push(`mod.json: ${at} must be a string`);
          return;
        }
        const p = parseCapability(c);
        if (!p.ok) {
          errors.push(`mod.json: ${at}: ${p.reason}`);
          return;
        }
        const key = capKey(p.cap);
        if (seen.has(key)) {
          errors.push(`mod.json: ${at}: ${q(key)} is listed twice`);
          return;
        }
        seen.add(key);
        caps.push(p.cap);
      });
      if (caps.filter((c) => c.id === "network").length > MAX_NETWORK_HOSTS) errors.push(`mod.json: "capabilities" names more than ${MAX_NETWORK_HOSTS} network hosts`);
    }
  }

  if (errors.length > 0 || name === null || version === null || author === null || entry === null || place === null) {
    return { ok: false, errors: errors.length > 0 ? errors : ["mod.json is incomplete"] };
  }
  return { ok: true, manifest: { name, version, author, entry, place, title: title ?? name, capabilities: caps } };
}

/** For documentation and error messages: the closed list as `mod.json` spells it. */
export const KNOWN_CAPABILITIES: string[] = CAPABILITY_IDS.map((c) => CAPABILITIES[c].spelling);
