// Members (spec 0208, ADR 0022): who is in the workspace, who administers it, and how a person is let in.
// Every call goes to the server, which checks that the caller is an admin; the buttons here only keep an admin
// from pressing what the server would refuse (the last admin) and say the refusals in words.

import { batch, Clipboard, signal, UrlScheme } from "nsh";
import { api, ApiError, describeError } from "../api";
import type { Member, MemberList, SigninLink } from "../api";
import { toast } from "../ui/Toast";
import { me } from "./session";

export const memberList = signal<MemberList | null>(null);
export const membersLoading = signal(false);
export const membersError = signal<string | null>(null);
/** The search box. */
export const memberQuery = signal("");

/** A refusal or failure of one row's action, shown under that row. */
export const rowError = signal<{ id: string; text: string } | null>(null);
/** The row an action is running for. */
export const rowBusy = signal<string | null>(null);
/** The row being renamed, and what is typed. */
export const renaming = signal<{ id: string; text: string } | null>(null);
/** The change to one's own row that waits for a yes. */
export const confirming = signal<{ id: string; change: "admin" | "active"; value: boolean } | null>(null);
/** The sign-in link just made, shown once. */
export const issued = signal<{ id: string; name: string; url: string; expires_at: string; seconds: number } | null>(null);

export const SCIM_REASON = "Your identity provider manages this. Change it there.";
export const LAST_ADMIN_REASON = "There must be at least one admin.";

const WORDS: Record<string, string> = {
  already_member: "This person is already a member.",
  email_in_use: "That address belongs to another workspace.",
  last_admin: LAST_ADMIN_REASON,
  scim_managed: SCIM_REASON,
  break_glass_identity: "This person signs in with the operator's token and cannot be changed here.",
  member_inactive: "This person is deactivated. Reactivate them first.",
  too_many_links: "This person already has five unused sign-in links. Wait until one is used or expires.",
};

/** A failure of a members call, in words a person can act on. */
export function memberFailure(e: unknown): string {
  if (e instanceof ApiError) {
    const known = WORDS[e.code];
    if (known !== undefined) return known;
    if (e.status === 403) return "Only admins can see or change members.";
    if (e.status === 404 && e.code === "not_found") return "That person was not found. The list has been refreshed.";
  }
  return describeError(e);
}

export function resetMembers(): void {
  batch(() => {
    memberList.set(null);
    membersLoading.set(false);
    membersError.set(null);
    memberQuery.set("");
    rowError.set(null);
    rowBusy.set(null);
    renaming.set(null);
    confirming.set(null);
    issued.set(null);
    adding.set(false);
    addEmail.set("");
    addName.set("");
    addAdmin.set(false);
    addSend.set(false);
    addBusy.set(false);
    addError.set(null);
  });
}

export async function loadMembers(): Promise<void> {
  if (membersLoading()) return;
  membersLoading.set(true);
  try {
    const list = await api.members();
    batch(() => {
      memberList.set(list);
      membersError.set(null);
    });
  } catch (e) {
    membersError.set(memberFailure(e));
  } finally {
    membersLoading.set(false);
  }
}

// --- The list ---------------------------------------------------------------------------------

/** The members that match the search box (name or email), active first and by name. */
export function shown(): Member[] {
  const q = memberQuery().trim().toLowerCase();
  const all = memberList()?.members ?? [];
  const hit = q === "" ? all : all.filter((m) => m.name.toLowerCase().includes(q) || (m.email ?? "").toLowerCase().includes(q));
  return [...hit].sort((a, b) => Number(b.active) - Number(a.active) || a.name.localeCompare(b.name));
}

export const isMe = (m: Member): boolean => me()?.person === m.id;

/** Whether `m` is the only active admin: taking their admin role or access away is refused. */
export function isLastAdmin(m: Member): boolean {
  const admins = (memberList()?.members ?? []).filter((x) => x.admin && x.active);
  return m.admin && m.active && admins.length === 1 && admins[0].id === m.id;
}

export const scimManaged = (): boolean => memberList()?.scim_managed === true;

/** One thing a row may be asked to do, whether it may now, and if not, why. */
export interface RowAction {
  id: "admin" | "active" | "rename" | "link";
  label: string;
  disabled: boolean;
  reason: string | null;
}

export function actionsOf(m: Member): RowAction[] {
  const last = isLastAdmin(m);
  const scim = scimManaged();
  return [
    {
      id: "admin",
      label: m.admin ? "Remove admin" : "Make admin",
      disabled: m.admin && last,
      reason: m.admin && last ? LAST_ADMIN_REASON : null,
    },
    {
      id: "active",
      label: m.active ? "Deactivate" : "Reactivate",
      disabled: (m.active && last) || scim,
      reason: m.active && last ? LAST_ADMIN_REASON : scim ? SCIM_REASON : null,
    },
    { id: "rename", label: "Rename", disabled: scim, reason: scim ? SCIM_REASON : null },
    {
      id: "link",
      label: "Copy a sign-in link",
      disabled: !m.active,
      reason: m.active ? null : "This person is deactivated. Reactivate them first.",
    },
  ];
}

function replaceRow(row: Member): void {
  memberList.update((l) => (l === null ? l : { ...l, members: l.members.map((m) => (m.id === row.id ? row : m)) }));
}

async function patch(m: Member, change: { admin?: boolean; active?: boolean; name?: string }, done: string): Promise<boolean> {
  if (rowBusy() !== null) return false;
  batch(() => {
    rowBusy.set(m.id);
    rowError.set(null);
  });
  try {
    const row = await api.changeMember(m.id, change);
    replaceRow(row);
    toast({ title: done, kind: "success" });
    return true;
  } catch (e) {
    batch(() => {
      rowError.set({ id: m.id, text: memberFailure(e) });
      confirming.set(null);
    });
    // The list may have changed under us (another admin, or the last-admin rule): look again.
    if (e instanceof ApiError && (e.status === 404 || e.code === "last_admin")) void loadMembers();
    return false;
  } finally {
    rowBusy.set(null);
  }
}

/** Starts an action. Changing one's own row waits for a yes first. */
export function act(m: Member, id: RowAction["id"]): void {
  rowError.set(null);
  issued.set(null);
  if (id === "rename") {
    renaming.set({ id: m.id, text: m.name });
    return;
  }
  if (id === "link") {
    void makeLink(m);
    return;
  }
  const change = id === "admin" ? { change: "admin" as const, value: !m.admin } : { change: "active" as const, value: !m.active };
  // Giving oneself access or admin needs no second look; taking it away does.
  if (isMe(m) && !change.value) {
    confirming.set({ id: m.id, ...change });
    return;
  }
  void applyChange(m, change);
}

export async function applyChange(m: Member, change: { change: "admin" | "active"; value: boolean }): Promise<void> {
  confirming.set(null);
  if (change.change === "admin") {
    await patch(m, { admin: change.value }, change.value ? `${m.name} is now an admin.` : `${m.name} is no longer an admin.`);
  } else {
    await patch(m, { active: change.value }, change.value ? `${m.name} can sign in again.` : `${m.name} was deactivated.`);
  }
}

export function confirmPending(m: Member): void {
  const c = confirming();
  if (c !== null && c.id === m.id) void applyChange(m, c);
}

export function setRenameText(text: string): void {
  renaming.update((r) => (r === null ? r : { ...r, text }));
}

export async function saveRename(m: Member): Promise<void> {
  const r = renaming();
  if (r === null || r.id !== m.id) return;
  const name = r.text.trim();
  if (name === "") {
    rowError.set({ id: m.id, text: "Enter a name." });
    return;
  }
  if (name === m.name) {
    renaming.set(null);
    return;
  }
  if (await patch(m, { name }, `Renamed to ${name}.`)) renaming.set(null);
}

// --- Sign-in links ----------------------------------------------------------------------------

/** The site's address, from the page's own URL, or "" when unknown. */
function origin(): string {
  const m = /^([a-z][a-z0-9+.-]*:\/\/[^/?#]+)/i.exec(UrlScheme.url() ?? "");
  return m ? m[1] : "";
}

/** The server's link is a path when it has no public address; the person needs the whole address. */
export function absolute(url: string): string {
  return url.startsWith("/") ? `${origin()}${url}` : url;
}

export function minutesWords(seconds: number): string {
  const m = Math.round(seconds / 60);
  return m <= 1 ? "in 1 minute" : `in ${m} minutes`;
}

/** "14:30 UTC" from an RFC 3339 time. */
export function clockUtc(at: string): string {
  const m = /T(\d{2}:\d{2})/.exec(at);
  return m ? `${m[1]} UTC` : at;
}

async function makeLink(m: Member): Promise<void> {
  if (rowBusy() !== null) return;
  batch(() => {
    rowBusy.set(m.id);
    rowError.set(null);
  });
  try {
    const link: SigninLink = await api.memberSigninLink(m.id);
    issued.set({ id: m.id, name: m.name, url: absolute(link.url), expires_at: link.expires_at, seconds: link.expires_in_seconds });
  } catch (e) {
    rowError.set({ id: m.id, text: memberFailure(e) });
    if (e instanceof ApiError && (e.status === 404 || e.code === "member_inactive")) void loadMembers();
  } finally {
    rowBusy.set(null);
  }
}

export async function copyIssued(): Promise<void> {
  const l = issued();
  if (l === null) return;
  const written = await Clipboard.writeText(l.url);
  toast(written === "failed" ? { title: "The browser would not copy it. Select the link and copy it.", kind: "error" } : { title: "Link copied.", kind: "success" });
}

export function closeIssued(): void {
  issued.set(null);
}

// --- Adding a member --------------------------------------------------------------------------

export const adding = signal(false);
export const addEmail = signal("");
export const addName = signal("");
export const addAdmin = signal(false);
export const addSend = signal(false);
export const addBusy = signal(false);
export const addError = signal<string | null>(null);

export function openAdd(): void {
  batch(() => {
    adding.set(true);
    addError.set(null);
    // Sending the link is the usual wish when it is possible.
    addSend.set(memberList()?.magic_link === true);
  });
}

export function closeAdd(): void {
  batch(() => {
    adding.set(false);
    addEmail.set("");
    addName.set("");
    addAdmin.set(false);
    addSend.set(false);
    addError.set(null);
  });
}

/** An address with one `@`, something each side, a dot in the domain, no spaces (the server's own rule). */
export function plausibleEmail(email: string): boolean {
  const e = email.trim();
  const at = e.indexOf("@");
  if (at < 1 || e.length > 254 || /\s/.test(e)) return false;
  const domain = e.slice(at + 1);
  return domain.includes(".") && !domain.includes("@");
}

export async function submitAdd(): Promise<void> {
  if (addBusy()) return;
  const email = addEmail().trim();
  const name = addName().trim();
  if (!plausibleEmail(email)) {
    addError.set("That does not look like an email address.");
    return;
  }
  if (scimManaged()) {
    addError.set(SCIM_REASON);
    return;
  }
  batch(() => {
    addBusy.set(true);
    addError.set(null);
  });
  try {
    const sent = memberList()?.magic_link === true && addSend();
    const res = await api.addMember({
      email,
      ...(name === "" ? {} : { name }),
      admin: addAdmin(),
      send_link: sent,
    });
    memberList.update((l) => (l === null ? l : { ...l, members: [...l.members.filter((m) => m.id !== res.member.id), res.member] }));
    toast({
      title: `${res.member.name} was added.`,
      description: res.link_sent ? "A sign-in link is on its way to them." : "Use Copy a sign-in link to let them in.",
      kind: "success",
    });
    closeAdd();
  } catch (e) {
    addError.set(memberFailure(e));
  } finally {
    addBusy.set(false);
  }
}
