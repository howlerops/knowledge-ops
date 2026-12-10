// Shell state: the sidebar, the screens a person cannot use, and the open conflicts that
// the sidebar badge and the Ask callouts share.

import { signal } from "nsh";
import { api, describeError } from "../api";
import type { Conflict } from "../api";
import type { Screen } from "./router";

/** The sidebar is a 56px icon rail instead of 264 wide. */
export const collapsed = signal(false);
/** In overlay mode (a narrow window) the sidebar is open over the content. */
export const drawerOpen = signal(false);

/** Bumped to ask the visible composer to take the keyboard focus (the "/" shortcut, a clarifying question). */
export const focusRequest = signal(0);

/** Screens that answered 403 for this person. They stay in the sidebar, with a lock. */
export const restricted = signal<Partial<Record<Screen, boolean>>>({});
export function markRestricted(screen: Screen): void {
  if (!restricted()[screen]) restricted.update((r) => ({ ...r, [screen]: true }));
}

/** Open conflicts (summary and statements), refreshed after sign-in and after resolving. */
export const openConflicts = signal<Conflict[]>([]);
/** Conflicts that are no longer open (resolved, or closed because a side was withdrawn). */
export const closedConflicts = signal<Conflict[]>([]);
export const conflictsStatus = signal<"idle" | "loading" | "ready" | "error">("idle");
export const conflictsError = signal<string | null>(null);
export async function refreshConflicts(): Promise<void> {
  conflictsStatus.set("loading");
  try {
    openConflicts.set(await api.conflicts());
    // The closed list is a courtesy: if it fails the open list still shows.
    closedConflicts.set(await api.closedConflicts().catch(() => []));
    conflictsError.set(null);
    conflictsStatus.set("ready");
  } catch (e) {
    // The sidebar badge stays as it was; the Conflicts screen shows the error.
    conflictsError.set(describeError(e));
    conflictsStatus.set("error");
  }
}

export function resetShell(): void {
  collapsed.set(false);
  drawerOpen.set(false);
  restricted.set({});
  openConflicts.set([]);
  closedConflicts.set([]);
  conflictsStatus.set("idle");
  conflictsError.set(null);
}
