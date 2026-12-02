// Shell state: the sidebar, the screens a person cannot use, and the open conflicts that
// the sidebar badge and the Ask callouts share.

import { signal } from "nsh";
import { api } from "../api";
import type { Conflict } from "../api";
import type { Screen } from "./router";

/** The sidebar is a 56px icon rail instead of 264 wide. */
export const collapsed = signal(false);
/** In overlay mode (a narrow window) the sidebar is open over the content. */
export const drawerOpen = signal(false);

/** Screens that answered 403 for this person. They stay in the sidebar, with a lock. */
export const restricted = signal<Partial<Record<Screen, boolean>>>({});
export function markRestricted(screen: Screen): void {
  if (!restricted()[screen]) restricted.update((r) => ({ ...r, [screen]: true }));
}

/** Open conflicts (summary and statements), refreshed after sign-in and after resolving. */
export const openConflicts = signal<Conflict[]>([]);
export async function refreshConflicts(): Promise<void> {
  try {
    openConflicts.set(await api.conflicts());
  } catch (_) {
    // the Conflicts screen reports its own errors; the badge simply stays as it was
  }
}

export function resetShell(): void {
  collapsed.set(false);
  drawerOpen.set(false);
  restricted.set({});
  openConflicts.set([]);
}
