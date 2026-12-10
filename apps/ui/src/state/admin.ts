// Settings for admins beyond Models (spec 0048): what each role may read (clearances), the audit
// export, and the search index rebuild. Every call goes to the server, which checks that the
// caller is an admin; nothing here decides who may.

import { batch, Clipboard, openUrl, signal, UrlScheme } from "nsh";
import { api, describeError, hasToken } from "../api";
import type { RoleClearances } from "../api";
import { me } from "./session";

// --- Workspace name (spec 0186) ---------------------------------------------------------------

/** What is typed in the Workspace name field; null: unchanged from the name the header shows. */
export const nameDraft = signal<string | null>(null);
export const savingName = signal(false);
export const nameNotice = signal<string | null>(null);
export const nameError = signal<string | null>(null);

export const currentName = () => me()?.tenant.name ?? "";
export const nameText = () => nameDraft() ?? currentName();
export const nameChanged = () => nameDraft() !== null && nameDraft()!.trim() !== currentName();

export function setNameDraft(v: string): void {
  batch(() => {
    nameDraft.set(v);
    nameNotice.set(null);
    nameError.set(null);
  });
}

/** Saves the draft; on success the header changes at once, on failure the server's text is shown and the draft stays. */
export async function saveName(): Promise<void> {
  if (savingName() || !nameChanged()) return;
  const name = nameDraft()!.trim();
  savingName.set(true);
  batch(() => {
    nameNotice.set(null);
    nameError.set(null);
  });
  try {
    const saved = await api.renameTenant(name);
    batch(() => {
      me.update((m) => (m === null ? m : { ...m, tenant: { slug: saved.slug, name: saved.name } }));
      nameDraft.set(null);
      nameNotice.set(`The workspace is now called ${saved.name}.`);
    });
  } catch (e) {
    nameError.set(describeError(e));
  } finally {
    savingName.set(false);
  }
}

// --- Clearances ------------------------------------------------------------------------------

export const roles = signal<RoleClearances[] | null>(null);
export const rolesError = signal<string | null>(null);
/** What is typed for each role (comma separated), by role name. Absent: unchanged from the server. */
export const clearanceDrafts = signal<Record<string, string>>({});
export const savingRole = signal<string | null>(null);
export const roleNotice = signal<{ role: string; text: string } | null>(null);
export const roleError = signal<{ role: string; text: string } | null>(null);

export const joinLabels = (labels: string[]) => labels.join(", ");

/** "confidential, hr" as ["confidential", "hr"]: split on commas and spaces, no empties, no repeats. */
export function parseLabels(text: string): string[] {
  const out: string[] = [];
  for (const part of text.split(/[\s,]+/)) {
    const label = part.trim();
    if (label !== "" && !out.includes(label)) out.push(label);
  }
  return out;
}

export function draftFor(role: RoleClearances): string {
  return clearanceDrafts()[role.name] ?? joinLabels(role.clearances);
}

export function setDraft(role: string, text: string): void {
  clearanceDrafts.update((d) => ({ ...d, [role]: text }));
  if (roleNotice()?.role === role) roleNotice.set(null);
  if (roleError()?.role === role) roleError.set(null);
}

export async function loadRoles(): Promise<void> {
  try {
    const list = await api.roles();
    batch(() => {
      roles.set(list);
      rolesError.set(null);
    });
  } catch (e) {
    rolesError.set(describeError(e));
  }
}

export async function saveClearances(role: RoleClearances): Promise<void> {
  if (savingRole() !== null) return;
  const labels = parseLabels(draftFor(role));
  savingRole.set(role.name);
  roleNotice.set(null);
  roleError.set(null);
  try {
    const saved = await api.setClearances(role.name, labels);
    batch(() => {
      roles.update((l) => (l ?? []).map((r) => (r.name === role.name ? { name: r.name, clearances: saved.clearances } : r)));
      clearanceDrafts.update((d) => {
        const rest = { ...d };
        delete rest[role.name];
        return rest;
      });
      roleNotice.set({
        role: role.name,
        text:
          saved.clearances.length === 0
            ? `${role.name} is now cleared for no sensitive labels.`
            : `${role.name} is now cleared for ${joinLabels(saved.clearances)}. It applies from the next request.`,
      });
    });
  } catch (e) {
    roleError.set({ role: role.name, text: describeError(e) });
  } finally {
    savingRole.set(null);
  }
}

// --- Audit export ----------------------------------------------------------------------------

/** Most pages one export reads (1000 entries each), so a huge ledger cannot fill the browser. */
const MAX_PAGES = 50;

export const auditFrom = signal("");
export const auditUntil = signal("");
export const exporting = signal(false);
export const auditError = signal<string | null>(null);
/** The export just made: its lines (JSON, one per entry) and whether the ledger had more. */
export const auditResult = signal<{ lines: string[]; truncated: boolean } | null>(null);
export const copyNotice = signal<string | null>(null);

/** A `YYYY-MM-DD` day as an RFC 3339 instant at its UTC midnight, or null when not a date. */
export function dayStart(day: string): string | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day.trim());
  if (!m) return null;
  const month = Number(m[2]);
  const date = Number(m[3]);
  if (month < 1 || month > 12 || date < 1 || date > 31) return null;
  return `${m[1]}-${m[2]}-${m[3]}T00:00:00Z`;
}

function range(): { since: string | null; until: string | null } | string {
  const f = auditFrom().trim();
  const u = auditUntil().trim();
  const since = f === "" ? null : dayStart(f);
  const until = u === "" ? null : dayStart(u);
  if (f !== "" && since === null) return "From must be a date like 2026-12-01.";
  if (u !== "" && until === null) return "Until must be a date like 2026-12-31.";
  return { since, until };
}

export async function exportAudit(): Promise<void> {
  if (exporting()) return;
  const r = range();
  if (typeof r === "string") {
    auditError.set(r);
    return;
  }
  exporting.set(true);
  batch(() => {
    auditError.set(null);
    auditResult.set(null);
    copyNotice.set(null);
  });
  try {
    const lines: string[] = [];
    let cursor: string | null = null;
    let truncated = false;
    for (let page = 0; ; page++) {
      if (page === MAX_PAGES) {
        truncated = true;
        break;
      }
      const got = await api.auditPage(r.since, r.until, cursor);
      lines.push(...got.lines);
      if (got.next === null) break;
      cursor = got.next;
    }
    auditResult.set({ lines, truncated });
  } catch (e) {
    auditError.set(describeError(e));
  } finally {
    exporting.set(false);
  }
}

export async function copyAudit(): Promise<void> {
  const res = auditResult();
  if (res === null) return;
  const written = await Clipboard.writeText(res.lines.join("\n") + "\n");
  copyNotice.set(
    written === "failed" ? "The browser would not copy it. Try again." : `Copied ${res.lines.length} entries.`,
  );
}

/** The site's address, from the page's own URL ("https://ko.example"), or null when unknown. */
function origin(): string | null {
  const m = /^([a-z][a-z0-9+.-]*:\/\/[^/?#]+)/i.exec(UrlScheme.url() ?? "");
  return m ? m[1] : null;
}

/**
 * A signed-in browser (cookie session) can have the server send the export as a file: the browser
 * opens the address and saves what comes back. A dev-token session cannot (the token is not a
 * cookie), so nothing is offered there.
 */
export function canDownload(): boolean {
  return !hasToken() && origin() !== null;
}

export async function downloadAudit(): Promise<void> {
  const r = range();
  const base = origin();
  if (typeof r === "string") {
    auditError.set(r);
    return;
  }
  if (base === null) return;
  const q = new URLSearchParams();
  if (r.since) q.set("since", r.since);
  if (r.until) q.set("until", r.until);
  q.set("limit", "1000");
  try {
    await openUrl(`${base}/v1/audit?${q.toString()}`);
  } catch (e) {
    auditError.set(describeError(e));
  }
}

// --- Search index ----------------------------------------------------------------------------

export const rebuilding = signal(false);
export const rebuildNotice = signal<string | null>(null);
export const rebuildError = signal<string | null>(null);

export async function rebuildIndex(): Promise<void> {
  if (rebuilding()) return;
  rebuilding.set(true);
  batch(() => {
    rebuildNotice.set(null);
    rebuildError.set(null);
  });
  try {
    const r = await api.reindex();
    rebuildNotice.set(
      r.index
        ? `Rebuild queued (job ${r.job}). Search is filled in again as it runs.`
        : `Rebuild queued (job ${r.job}), but this server has no search index set up, so there is nothing to fill.`,
    );
  } catch (e) {
    rebuildError.set(describeError(e));
  } finally {
    rebuilding.set(false);
  }
}

export function resetAdminState(): void {
  batch(() => {
    nameDraft.set(null);
    savingName.set(false);
    nameNotice.set(null);
    nameError.set(null);
    roles.set(null);
    rolesError.set(null);
    clearanceDrafts.set({});
    savingRole.set(null);
    roleNotice.set(null);
    roleError.set(null);
    auditFrom.set("");
    auditUntil.set("");
    exporting.set(false);
    auditError.set(null);
    auditResult.set(null);
    copyNotice.set(null);
    rebuilding.set(false);
    rebuildNotice.set(null);
    rebuildError.set(null);
  });
}
