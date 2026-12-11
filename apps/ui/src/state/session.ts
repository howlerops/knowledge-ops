// Who is signed in (spec 0040).
//
// Two ways in, both offered by the server's `/auth/config`:
//  - OpenID Connect: the server sets an HttpOnly session cookie that this code never sees.
//    Signing in opens the server's `/auth/login` in a new tab (nsh's web target has no
//    same-tab navigation), and this tab, which waits, notices the session when it exists.
//    A reload, or a second tab, restores the session from the cookie.
//  - The dev token (only where the server enables it): a bearer token held in memory.

import { UrlScheme, openUrl, signal } from "nsh";
import { api, ApiError, describeError, setPersonErasedHandler, setSessionEndedHandler, setToken } from "../api";
import type { AuthConfig, Me } from "../api";
import { resetAdminState } from "./admin";
import { resetErase } from "./erase";
import { resetErasures } from "./erasures";
import { loadEffective, resetCustom } from "./custom";
import { resetCustomise } from "./customise";
import { resetDev } from "./dev";
import { startMods, stopMods } from "../mods/state";
import { resetInterviewList } from "./interviews";
import { resetVault } from "./vault";
import { resetDocs } from "./docs";
import { refreshMemory, resetMemory } from "./memory";
import { resetModelsState } from "./models";
import { resetRecheck } from "./recheck";
import { refreshOpenCount, resetShell } from "./shell";
import { refreshThreads, resetThreads } from "./thread";

export const me = signal<Me | null>(null);
export const signInBusy = signal(false);
export const signInError = signal<string | null>(null);
/** What the sign-in card offers; null until the server has answered. */
export const authConfig = signal<AuthConfig | null>(null);
/** True while the first look at the server (config, and a session cookie from an earlier visit) runs. */
export const sessionChecking = signal(true);
/** True while the sign-in tab is open and this one waits for it. */
export const waitingForProvider = signal(false);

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
  me.set(await api.me());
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
  resetShell();
  resetRecheck();
  resetThreads();
  resetMemory();
  resetModelsState();
  resetAdminState();
  resetInterviewList();
  resetErase();
  resetErasures();
  resetVault();
  resetDocs();
  resetCustom();
  resetCustomise();
  resetDev();
  void stopMods();
}

/** Ends the session on the server and forgets everything here. */
export function signOut(): void {
  stopWaiting();
  clear();
  signInError.set(null);
  // The server clears the cookie. Failing to reach it changes nothing here: the screen is
  // signed out, and the session ends by itself when idle.
  void api.logout().catch(() => undefined);
}

/** The first look: what the server offers, then whether a cookie from an earlier visit still works. */
async function start(): Promise<void> {
  const refusal = refusalOf(UrlScheme.url());
  if (refusal !== null) {
    signInError.set(refusalMessage(refusal));
    // The reason is shown once; a reload starts clean.
    UrlScheme.setUrl("/", { history: "replace" });
  }
  try {
    authConfig.set(await api.authConfig());
  } catch (_) {
    // An older server without /auth/config: the dev token is all there is.
    authConfig.set({ oidc: false, provider_name: null, dev_tokens: true });
  }
  if (refusal === null && authConfig()?.oidc) {
    try {
      await enter();
    } catch (_) {
      // no session: the sign-in card shows
    }
  }
  sessionChecking.set(false);
}

setSessionEndedHandler(() => {
  if (me() === null) return;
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
  if (full === "" || full === m.person || /[@\d_]/.test(full) || /-token$/i.test(full)) return "";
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
