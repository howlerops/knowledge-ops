// Who is signed in (spec 0040).
//
// Two ways in, both offered by the server's `/auth/config`:
//  - OpenID Connect: the server sets an HttpOnly session cookie that this code never sees.
//    Signing in opens the server's `/auth/login` in a new tab (nsh's web target has no
//    same-tab navigation), and this tab, which waits, notices the session when it exists.
//    A reload, or a second tab, restores the session from the cookie.
//  - The dev token (only where the server enables it): a bearer token held in memory.

import { Storage, UrlScheme, batch, openUrl, signal } from "nsh";
import { api, ApiError, describeError, setPersonErasedHandler, setSessionEndedHandler, setToken } from "../api";
import { isNetworkError } from "../api/client";
import type { AuthConfig, Me } from "../api";
import { resetAdminState } from "./admin";
import { resetErase } from "./erase";
import { resetErasures } from "./erasures";
import { loadEffective, resetCustom } from "./custom";
import { resetCustomise } from "./customise";
import { resetDev } from "./dev";
import { startMods, stopMods } from "../mods/state";
import { resetInterviewList } from "./interviews";
import { resetMembers } from "./members";
import { resetVault } from "./vault";
import { forgetAllDrafts, resetDocs, setDraftOwner } from "./docs";
import { onOnline, onResume } from "./net";
import { location } from "./router";
import { items as vaultItems, loadList as loadVaultList } from "./vault";
import { refreshMemory, resetMemory } from "./memory";
import { resetModelsState } from "./models";
import { resetRecheck } from "./recheck";
import { refreshOpenCount, resetShell } from "./shell";
import { dropHeld, holdForSignIn, recoverBroken, refreshOpenThread, refreshThreads, resetThreads, restoreHeld } from "./thread";

export const me = signal<Me | null>(null);
export const signInBusy = signal(false);
export const signInError = signal<string | null>(null);
/** What the sign-in card offers; null until the server has answered. */
export const authConfig = signal<AuthConfig | null>(null);
/** True while the first look at the server (config, and a session cookie from an earlier visit) runs. */
export const sessionChecking = signal(true);
/**
 * True when the first look could not reach the server (no answer, a time-out or a 5xx): the screen says so and tries
 * again, instead of showing the sign-in card to someone who is signed in (spec 0219).
 */
export const serverUnreachable = signal(false);
/** True while a look at the server for the unreachable card is running. */
export const reachBusy = signal(false);
/** True while the sign-in tab is open and this one waits for it. */
export const waitingForProvider = signal(false);

// --- Sign-in by emailed link (spec 0208) ---------------------------------------------------------

/** What is typed in the email box of the sign-in card. */
export const emailText = signal("");
/** "form": the box; "sent": the "Check your email" state, the same for any address. */
export const emailPhase = signal<"form" | "sent">("form");
export const emailBusy = signal(false);
export const emailError = signal<string | null>(null);
/** The clock the "Send again" countdown reads (milliseconds), moved once a second while it matters. */
export const emailClock = signal(Date.now());
let sentAt = 0;
let clockTimer: ReturnType<typeof setInterval> | undefined;
/** How long after a link was asked for the next one may be asked for. */
export const RESEND_AFTER_MS = 30_000;
/** Whether the dev-token box under "Sign in with a token" is open (only matters when links are on). */
export const tokenOpen = signal(false);

/** Seconds until "Send again" is allowed; 0 when it is. */
export const resendIn = (): number => Math.max(0, Math.ceil((sentAt + RESEND_AFTER_MS - emailClock()) / 1000));

function stopClock(): void {
  if (clockTimer !== undefined) clearInterval(clockTimer);
  clockTimer = undefined;
}

function startClock(): void {
  stopClock();
  emailClock.set(Date.now());
  clockTimer = setInterval(() => {
    emailClock.set(Date.now());
    if (resendIn() === 0) stopClock();
  }, 1000);
}

/** When to try again, in words, from the server's `retry_after_seconds`. */
export function waitWords(seconds: number | null): string {
  if (seconds === null || !Number.isFinite(seconds) || seconds <= 0) return "in a moment";
  if (seconds < 90) return `in ${Math.ceil(seconds)} seconds`;
  return `in ${Math.ceil(seconds / 60)} minutes`;
}

/** The server's refusal of a request for a link, in words. Never says whether the address is known. */
function startFailure(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 400) return "That does not look like an email address.";
    if (e.status === 429) {
      const d = e.details as { retry_after_seconds?: unknown } | undefined;
      const s = typeof d?.retry_after_seconds === "number" ? d.retry_after_seconds : null;
      return `Too many tries. Try again ${waitWords(s)}.`;
    }
  }
  return describeError(e);
}

/** Asks for a sign-in link. The answer is the same for any well-formed address, so is what the screen says. */
export async function sendLink(): Promise<void> {
  if (emailBusy()) return;
  const email = emailText().trim();
  if (email === "") {
    emailError.set("That does not look like an email address.");
    return;
  }
  batch(() => {
    emailBusy.set(true);
    emailError.set(null);
  });
  try {
    await api.magicStart(email);
    batch(() => {
      emailPhase.set("sent");
      sentAt = Date.now();
    });
    startClock();
  } catch (e) {
    emailError.set(startFailure(e));
  } finally {
    emailBusy.set(false);
  }
}

/** Back to the box, keeping what was typed. */
export function useDifferentAddress(): void {
  stopClock();
  batch(() => {
    emailPhase.set("form");
    emailError.set(null);
  });
}

// The link landing. The token lives in this variable and nowhere else: never in web storage, never logged, and
// the address bar is cleaned the moment the link is used or refused.

/** True while the page was opened by a sign-in link that has not been used: the "Sign in" card shows. */
export const linkLanding = signal(false);
/** The link was used, expired or malformed: the card says so and offers a new one. */
export const linkExpired = signal(false);
export const finishBusy = signal(false);
export const finishError = signal<string | null>(null);
let magicToken: string | null = null;

/** The `magic` token of a URL, if it carries one of a plausible shape (never anything else). */
export function magicOf(url: string | null): string | null {
  const m = /[?&]magic=([A-Za-z0-9_~.-]{8,512})(?:&|#|$)/.exec(url ?? "");
  return m ? m[1] : null;
}

/** True when the URL has a `magic` parameter at all (a malformed one is an expired link). */
function hasMagicParam(url: string | null): boolean {
  return /[?&]magic=/.test(url ?? "");
}

function cleanAddress(): void {
  UrlScheme.setUrl("/", { history: "replace" });
}

/** Leaves the landing card without signing in: the usual sign-in options show. */
export function leaveLanding(): void {
  magicToken = null;
  batch(() => {
    linkLanding.set(false);
    finishError.set(null);
  });
  cleanAddress();
}

/** The "Sign in" button of the landing card: spends the link. */
export async function finishLink(): Promise<void> {
  const token = magicToken;
  if (token === null || finishBusy()) return;
  batch(() => {
    finishBusy.set(true);
    finishError.set(null);
  });
  try {
    await api.magicFinish(token);
  } catch (e) {
    if (e instanceof ApiError && e.status === 429) {
      // Nothing was spent: the same card stays, with when to try again.
      const d = e.details as { retry_after_seconds?: unknown } | undefined;
      const s = typeof d?.retry_after_seconds === "number" ? d.retry_after_seconds : null;
      batch(() => {
        finishError.set(`Too many tries. Try again ${waitWords(s)}.`);
        finishBusy.set(false);
      });
      return;
    }
    if (e instanceof ApiError && e.status === 0) {
      // Not reached the server: the link may still be good.
      batch(() => {
        finishError.set(describeError(e));
        finishBusy.set(false);
      });
      return;
    }
    magicToken = null;
    cleanAddress();
    batch(() => {
      linkLanding.set(false);
      finishBusy.set(false);
      if (e instanceof ApiError && e.status === 410) linkExpired.set(true);
      else if (e instanceof ApiError && (e.code === "deactivated" || e.code === "person_erased")) signInError.set(refusalMessage(e.code));
      else signInError.set(describeError(e));
    });
    return;
  }
  magicToken = null;
  cleanAddress();
  try {
    await enter();
    batch(() => {
      linkLanding.set(false);
      finishBusy.set(false);
    });
  } catch (e) {
    batch(() => {
      linkLanding.set(false);
      finishBusy.set(false);
      signInError.set(e instanceof ApiError && e.code === "person_erased" ? refusalMessage("person_erased") : describeError(e));
    });
  }
}

/** The words for each reason the server gives when a sign-in is refused (`/?signin_error=<code>`). */
const REFUSALS: Record<string, string> = {
  no_workspace: "No workspace uses this email domain. Ask your administrator to set one up.",
  not_provisioned: "Your administrator has not added you to this workspace yet. Ask them to add you.",
  person_erased: "This account was erased. Ask an administrator.",
  deactivated: "Your account in this workspace has been deactivated.",
  email_unverified: "Your identity provider has not verified your email address, so we cannot sign you in.",
  domain_not_allowed: "Your email domain is not allowed to sign in with this provider.",
  state_mismatch: "That sign-in attempt was started in another window or has been used already. Try again.",
  login_expired: "That sign-in took too long or was started in another browser. Try again.",
  provider_denied: "Your identity provider cancelled or refused the sign-in.",
  token_invalid: "Your identity provider's answer could not be verified. Try again, or ask your administrator.",
  provider_error: "Your identity provider did not answer correctly. Try again, or ask your administrator.",
  server_error: "Something went wrong on our side. Try again in a moment.",
};

/** A refusal code as a sentence a person can act on. Unknown codes are named, not hidden. */
export function refusalMessage(code: string): string {
  return REFUSALS[code] ?? `Sign-in was refused (${code}).`;
}

/** The `signin_error` of a URL, if it carries one of the codes above (never anything else). */
export function refusalOf(url: string | null): string | null {
  const m = /[?&]signin_error=([a-z_]{1,40})(?:&|#|$)/.exec(url ?? "");
  return m ? m[1] : null;
}

async function enter(): Promise<void> {
  const m = await api.me();
  me.set(m);
  setDraftOwner(m.person);
  // A question kept when the session ended comes back for the same person, and only for them.
  restoreHeld(m.person);
  void loadNameAsked();
  void refreshOpenCount();
  void refreshThreads();
  void refreshMemory();
  // What the person customised (theme, settings, keys, layout). A failure keeps the shipped values.
  void loadEffective();
  // Local mods (spec 0120): the device's approvals and the organisation's switch. Nothing happens when the build leaves the feature out.
  void startMods();
}

/** Signs in with the dev token (offered only when the server enables dev tokens). */
export async function signIn(token: string): Promise<void> {
  const trimmed = token.trim();
  if (trimmed === "") {
    signInError.set("Enter a token.");
    return;
  }
  signInBusy.set(true);
  signInError.set(null);
  setToken(trimmed);
  try {
    await enter();
  } catch (e) {
    setToken(null);
    signInError.set(e instanceof ApiError && e.code === "person_erased" ? refusalMessage("person_erased") : describeError(e));
  } finally {
    signInBusy.set(false);
  }
}

let waitTimer: ReturnType<typeof setTimeout> | undefined;
const POLL_MS = 1200;
const GIVE_UP_MS = 5 * 60 * 1000;

function stopWaiting(): void {
  waitingForProvider.set(false);
  if (waitTimer !== undefined) clearTimeout(waitTimer);
  waitTimer = undefined;
}

/** Leaves the wait without a session (the person pressed Cancel). */
export function cancelWaiting(): void {
  stopWaiting();
}

/** Opens the identity provider's sign-in in a new tab and waits here for the session. */
export async function signInWithProvider(): Promise<void> {
  signInError.set(null);
  const origin = /^[a-z][a-z0-9+.-]*:\/\/[^/]+/i.exec(UrlScheme.url() ?? "")?.[0];
  if (!origin) {
    signInError.set("Cannot work out this site's address.");
    return;
  }
  let opened = false;
  try {
    opened = (await openUrl(`${origin}/auth/login?return_to=/`)).opened;
  } catch (_) {
    opened = false;
  }
  if (!opened) {
    signInError.set("Your browser blocked the sign-in window. Allow pop-ups for this site and try again.");
    return;
  }
  waitingForProvider.set(true);
  const until = Date.now() + GIVE_UP_MS;
  const poll = async () => {
    if (!waitingForProvider()) return;
    try {
      await enter();
      stopWaiting();
      return;
    } catch (_) {
      // not signed in yet
    }
    if (Date.now() > until) {
      stopWaiting();
      signInError.set("The sign-in did not finish. Try again.");
      return;
    }
    waitTimer = setTimeout(() => void poll(), POLL_MS);
  };
  waitTimer = setTimeout(() => void poll(), POLL_MS);
}

function clear(): void {
  setToken(null);
  me.set(null);
  nameAsked.set(true);
  stopClock();
  batch(() => {
    emailPhase.set("form");
    emailError.set(null);
    linkExpired.set(false);
    tokenOpen.set(false);
  });
  resetShell();
  resetRecheck();
  resetThreads();
  resetMemory();
  resetModelsState();
  resetAdminState();
  resetMembers();
  resetInterviewList();
  resetErase();
  resetErasures();
  resetVault();
  resetDocs();
  setDraftOwner(null);
  resetCustom();
  resetCustomise();
  resetDev();
  void stopMods();
}

/** Ends the session on the server and forgets everything here, the kept question and document drafts too. */
export function signOut(): void {
  stopWaiting();
  dropHeld();
  void forgetAllDrafts();
  clear();
  signInError.set(null);
  // The server clears the cookie. Failing to reach it changes nothing here: the screen is
  // signed out, and the session ends by itself when idle.
  void api.logout().catch(() => undefined);
}

/** The first look: what the server offers, then whether a cookie from an earlier visit still works. */
async function start(): Promise<void> {
  const url = UrlScheme.url();
  const refusal = refusalOf(url);
  const landed = hasMagicParam(url);
  lookSkipsSession = refusal !== null || landed;
  if (refusal === "link_invalid") {
    linkExpired.set(true);
    UrlScheme.setUrl("/", { history: "replace" });
  } else if (refusal !== null) {
    signInError.set(refusalMessage(refusal));
    // The reason is shown once; a reload starts clean.
    UrlScheme.setUrl("/", { history: "replace" });
  } else if (landed) {
    // Opened by a sign-in link: ask first, never sign in by itself.
    magicToken = magicOf(url);
    if (magicToken === null) {
      linkExpired.set(true);
      cleanAddress();
    } else {
      linkLanding.set(true);
    }
  }
  await firstLook();
}

/** What a server that has no `/auth/config` (an older one, 404) offers: the dev token only. */
const OLDER_SERVER: AuthConfig = { oidc: false, provider_name: null, dev_tokens: true };

/** True for a failure that says nothing about the session: no answer, a time-out, or a server that broke. */
function notReached(e: unknown): boolean {
  return isNetworkError(e) || (e instanceof ApiError && e.status >= 500);
}

/**
 * The look at the server, tried again while it cannot be reached: the sign-in options, then whether a cookie from an
 * earlier visit still works. Only a 404 on `/auth/config` is an older server, and only a refusal of `/v1/me` (a 401)
 * means signed out; anything that did not reach the server shows "Can't reach the server" and is tried again.
 */
async function firstLook(): Promise<void> {
  reachBusy.set(true);
  let config: AuthConfig;
  try {
    config = await api.authConfig();
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) {
      config = OLDER_SERVER;
    } else {
      unreachableNow();
      return;
    }
  }
  authConfig.set(config);
  if (!lookSkipsSession && (config.oidc || config.magic_link === true)) {
    try {
      await enter();
    } catch (e) {
      if (notReached(e)) {
        unreachableNow();
        return;
      }
      // refused (401): no session, the sign-in card shows
    }
  }
  stopRetrying();
  batch(() => {
    serverUnreachable.set(false);
    reachBusy.set(false);
    sessionChecking.set(false);
  });
}

/** A sign-in link or a refusal in the address: the first look does not try the cookie. */
let lookSkipsSession = false;
/** How long to wait before each further try: 1, 2, 4, 8, 16 seconds, then every 30. */
const BACKOFF_MS = [1000, 2000, 4000, 8000, 16000, 30000];
let attempt = 0;
let retryTimer: ReturnType<typeof setTimeout> | undefined;

function stopRetrying(): void {
  if (retryTimer !== undefined) clearTimeout(retryTimer);
  retryTimer = undefined;
  attempt = 0;
}

function unreachableNow(): void {
  batch(() => {
    serverUnreachable.set(true);
    reachBusy.set(false);
  });
  if (retryTimer !== undefined) clearTimeout(retryTimer);
  const wait = BACKOFF_MS[Math.min(attempt, BACKOFF_MS.length - 1)];
  attempt += 1;
  retryTimer = setTimeout(() => {
    retryTimer = undefined;
    void firstLook();
  }, wait);
}

/** "Try again" on the unreachable card, and the device coming back online: look now. */
export function retryStart(): void {
  if (!serverUnreachable() || reachBusy()) return;
  if (retryTimer !== undefined) clearTimeout(retryTimer);
  retryTimer = undefined;
  void firstLook();
}

// Back online: the unreachable card looks again at once, and an answer whose stream broke is read back.
onOnline(() => {
  if (me() === null) retryStart();
  else recoverBroken();
});

/** How long the page must have been hidden before coming back refreshes what is on screen. */
export const RESUME_AFTER_MS = 30_000;

// Back to the tab (a phone unlocked, an app switched back): an answer whose stream broke meanwhile is read from the
// server at once, and after a while away the badge, the Recent list, the open thread and the Vault list are read again.
onResume((away) => {
  if (me() === null) {
    if (serverUnreachable()) retryStart();
    return;
  }
  recoverBroken();
  if (away < RESUME_AFTER_MS) return;
  void refreshOpenCount();
  void refreshThreads();
  void refreshOpenThread();
  if (location().screen === "vault" && vaultItems() !== null) void loadVaultList();
});

setSessionEndedHandler(() => {
  const m = me();
  if (m === null) return;
  // What the person was asking stays, for them, until they sign in again (spec 0219).
  holdForSignIn(m.person);
  clear();
  signInError.set("Your session ended. Sign in again.");
});

// 403 `person_erased` on any request (spec 0195): the account was erased. One clear message, then signed out.
setPersonErasedHandler(() => {
  stopWaiting();
  if (me() !== null) clear();
  signInError.set(refusalMessage("person_erased"));
});

void start();

/** The first word of the display name, for the greeting. */
export function firstName(m: Me): string {
  const full = (m.display_name ?? m.person).trim();
  return full.split(/\s+/)[0] || full;
}

/** Names that say a role or an account, not a person. */
const NOT_A_NAME = new Set(["admin", "administrator", "root", "owner", "user", "member", "lead", "guest", "test", "demo", "dev", "operator", "system", "superuser", "unknown", "anonymous"]);

/**
 * What to call the person in the greeting: the first word of a real name, or "" when the display name is
 * missing, is the account id, an email or token, or names a role ("Admin"): then the greeting has no name.
 */
export function greetingName(m: Me): string {
  const full = (m.display_name ?? "").trim();
  if (full === "" || full === m.person || m.name_from_email || /[@\d_]/.test(full) || /-token$/i.test(full)) return "";
  // One word with a dot in it is the start of an address ("jacobbeck.dev"), not a name.
  if (!/\s/.test(full) && full.includes(".")) return "";
  const first = full.split(/\s+/)[0] ?? "";
  if (first.length < 2 || NOT_A_NAME.has(first.toLowerCase()) || m.roles.some((r) => r.toLowerCase() === first.toLowerCase())) return "";
  return first;
}

/** True once signed in and this action is not among what `/v1/me` says the person can do. */
export function forbids(action: string): boolean {
  const m = me();
  return m !== null && !m.can.includes(action);
}

/** Whether the person holds an action ("merge", "resolve_conflict", "manage_skill", "admin"). */
export function can(action: string): boolean {
  return me()?.can.includes(action) === true;
}

// ------------------------------------------------------------ what to call the person

/** Whether this person already answered (or set aside) "What should we call you?" on this device. */
export const nameAsked = signal(true);
const NAME_ASKED = (person: string) => `ko.name-asked.${person}`;

async function loadNameAsked(): Promise<void> {
  const m = me();
  if (!m) return;
  if (!m.name_from_email) {
    nameAsked.set(true);
    return;
  }
  const seen = await Storage.getItem(NAME_ASKED(m.person)).catch(() => null);
  if (me()?.person === m.person) nameAsked.set(seen === "1");
}

/** Asked once, on the first visit after signing in, while the name is still the start of the address. */
export const askForName = (): boolean => me()?.name_from_email === true && !nameAsked();

/** "Not now": not asked again on this device (the name can still be changed by an admin in Members). */
export function setNameAside(): void {
  const m = me();
  nameAsked.set(true);
  if (m) void Storage.setItem(NAME_ASKED(m.person), "1").catch(() => undefined);
}

/** Saves the name the person typed. Throws the server's refusal for the form to show. */
export async function saveOwnName(name: string): Promise<void> {
  const r = await api.renameSelf(name.trim());
  const m = me();
  if (m) me.set({ ...m, display_name: r.display_name, name_from_email: false });
  setNameAside();
}
