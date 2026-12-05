// Dev access (specs 0097 and 0100, ADR 0015 layer 3): the person asks for a change to the app, a
// coding agent works it in CI, and the person can try the result as a canary build on their own
// session before anyone merges it.
//
// Everything here is behind `me.dev_access`. Without it nothing in this file calls the server (the
// routes are 404 for such a person on purpose).

import { batch, signal } from "nsh";
import { api, ApiError, describeError } from "../api";
import type { DevRequest } from "../api";
import { location, pathFor } from "./router";
import { me } from "./session";

export const devOpen = signal(false);
export const requests = signal<DevRequest[]>([]);
export const requestsStatus = signal<"idle" | "loading" | "ready" | "error">("idle");
export const requestsError = signal<string | null>(null);

export const title = signal("");
export const description = signal("");
export const filing = signal(false);
export const fileError = signal<string | null>(null);
export const filed = signal<string | null>(null);

export const canaryBusy = signal<string | null>(null);
export const canaryError = signal<string | null>(null);
/** The switch was made but this window could not reload itself: say so. */
export const reloadNeeded = signal(false);

/** The page's route as the server should see it: the address the person is looking at. */
export const currentRoute = (): string => pathFor(location());

export const hasDevAccess = (): boolean => me()?.dev_access === true;
/** The canary build this session runs, or null. */
export const activeCanary = (): string | null => me()?.canary ?? null;

/**
 * What a request carries, said before it is sent. The app cannot take a screenshot of itself (nsh
 * has no capture call; a browser's own tab capture is outside what this app may call), so none is
 * ever offered or sent, and the panel says so.
 */
export const CARRIES = "Your title, your description and the address of the page you are on.";
export const NO_SCREENSHOT =
  "No screenshot is attached. This app cannot capture its own window, so nothing from the screen is sent: only the text you write and the page address.";

export async function loadRequests(): Promise<void> {
  if (!hasDevAccess()) return;
  requestsStatus.set("loading");
  try {
    const list = await api.devRequests();
    batch(() => {
      requests.set(list);
      requestsError.set(null);
      requestsStatus.set("ready");
    });
  } catch (e) {
    batch(() => {
      requestsError.set(describeError(e));
      requestsStatus.set("error");
    });
  }
}

export function openPanel(): void {
  if (!hasDevAccess()) return;
  devOpen.set(true);
  void loadRequests();
}

export function closePanel(): void {
  devOpen.set(false);
}

function filedWords(status: string, dispatch: string, reason?: string): string {
  if (dispatch === "not_configured") return "Your request is saved and waiting. This server has no CI to hand it to yet, so nobody is working on it.";
  if (dispatch === "failed") return `Your request is saved, but handing it to CI failed${reason ? `: ${reason}` : ""}.`;
  return status === "dispatched" ? "Your request was sent to CI. A coding agent works on it in a branch and a person reviews the pull request." : "Your request was filed.";
}

/** Files the request with exactly the declared fields: title, description and route. */
export async function fileRequest(): Promise<void> {
  const t = title().trim();
  const d = description().trim();
  if (t === "" || d === "") {
    fileError.set("Give the change a title and say what you want.");
    return;
  }
  filing.set(true);
  batch(() => {
    fileError.set(null);
    filed.set(null);
  });
  try {
    const route = currentRoute();
    const r = await api.fileDevRequest(route === "" ? { title: t, description: d } : { title: t, description: d, route });
    batch(() => {
      title.set("");
      description.set("");
      filed.set(filedWords(r.status, r.dispatch, r.reason));
    });
    await loadRequests();
  } catch (e) {
    if (e instanceof ApiError && e.code === "rate_limited") {
      const secs = (e.details as { retry_after_seconds?: unknown } | undefined)?.retry_after_seconds;
      const mins = typeof secs === "number" ? Math.max(1, Math.ceil(secs / 60)) : null;
      fileError.set(`You have filed too many requests this hour.${mins ? ` Try again in about ${mins} minute${mins === 1 ? "" : "s"}.` : ""}`);
    } else if (e instanceof ApiError && e.status === 404) {
      fileError.set("Dev access is not available for you any more.");
    } else if (e instanceof ApiError && e.status === 413) {
      fileError.set("The request is too large. Shorten the description.");
    } else {
      fileError.set(describeError(e));
    }
  } finally {
    filing.set(false);
  }
}

export async function cancelRequest(id: string): Promise<void> {
  try {
    await api.cancelDevRequest(id);
    await loadRequests();
  } catch (e) {
    requestsError.set(describeError(e));
  }
}

/** Reloads the page so the other build loads. nsh has no call for it; the window that holds the app does. */
function reload(): boolean {
  try {
    const g = globalThis as unknown as { parent?: { location?: { reload?: () => void } }; location?: { reload?: () => void } };
    const target = g.parent?.location?.reload ? g.parent.location : g.location;
    if (target?.reload) {
      target.reload();
      return true;
    }
  } catch (_) {
    // fall through
  }
  return false;
}

/** Switches this session to a request's canary build, then reloads. */
export async function tryBuild(canaryId: string): Promise<void> {
  canaryBusy.set(canaryId);
  canaryError.set(null);
  try {
    await api.setCanary(canaryId);
    if (!reload()) reloadNeeded.set(true);
  } catch (e) {
    canaryError.set(e instanceof ApiError && e.status === 404 ? "That build is not available (it may have been removed, or it is not yours)." : describeError(e));
  } finally {
    canaryBusy.set(null);
  }
}

/** Back to the normal build, then reload. */
export async function backToNormal(): Promise<void> {
  canaryBusy.set("normal");
  canaryError.set(null);
  try {
    await api.clearCanary();
    if (!reload()) reloadNeeded.set(true);
  } catch (e) {
    canaryError.set(describeError(e));
  } finally {
    canaryBusy.set(null);
  }
}

export function reloadNow(): void {
  if (!reload()) reloadNeeded.set(true);
}

export function resetDev(): void {
  batch(() => {
    devOpen.set(false);
    requests.set([]);
    requestsStatus.set("idle");
    requestsError.set(null);
    title.set("");
    description.set("");
    filing.set(false);
    fileError.set(null);
    filed.set(null);
    canaryBusy.set(null);
    canaryError.set(null);
    reloadNeeded.set(false);
  });
}
