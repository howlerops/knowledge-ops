// Shell state: the sidebar, the screens a person cannot use, and the open conflicts that
// the sidebar badge and the Ask callouts share.

import { computed, safeArea, signal, windowSize } from "nsh";
import { LAYOUT } from "../ui/tokens";
import { api, describeError } from "../api";
import type { Conflict } from "../api";
import type { Screen } from "./router";

/** The sidebar is a 56px icon rail instead of 264 wide. */
export const collapsed = signal(false);
/** On a phone the "More" sheet of the tab bar (it holds what the old drawer held). */
export const drawerOpen = signal(false);

/** A narrow window: the phone layout (tab bar, navigation bar with a large title). */
export const narrow = () => windowSize().width < LAYOUT.overlayBelow;

/** A coarse pointer (a finger): read once, a device does not change it while the page is open. */
const coarsePointer: boolean = (() => {
  try {
    const g = globalThis as unknown as { matchMedia?: (q: string) => { matches: boolean } };
    return typeof g.matchMedia === "function" && g.matchMedia("(pointer: coarse)").matches;
  } catch (_) {
    return false;
  }
})();
/** A phone or tablet in the hand: targets are 44 points, and there is no hardware keyboard to describe. */
export const touchUi = () => coarsePointer || narrow();
/** Keyboard hints ("Enter to send"): only where there is a keyboard to press (not on a touch device, nor a narrow window). */
export const keyboardHints = () => !coarsePointer && windowSize().width >= 600;
/** A control's minimum height: its own size on a desktop, 44 under a finger. */
export const touchMin = (own = 0): number | undefined => (touchUi() ? Math.max(own, 44) : own || undefined);

/** Whether the glass chrome floats over the content (the default shell) or sits in the flow (a custom layout). */
export const chromeOverlay = signal(true);

/** How far the content is pushed down and up by the floating chrome: the header or navigation bar, and the tab bar. */
export const chromeTop = computed(() => (!chromeOverlay() ? 0 : narrow() ? Math.round(safeArea().top) + LAYOUT.navBar : LAYOUT.header + 8));
/** The tab bar's gap to the bottom of the page: the same as at its sides, or the safe-area inset (home indicator) if that is more. */
export const tabBarBottom = () => Math.max(LAYOUT.tabBarGap, Math.round(safeArea().bottom));
/** What a scrolling page keeps clear at its foot: the bar, its gap to the edge and the same gap above it. */
export const chromeBottom = computed(() => (narrow() ? tabBarBottom() + LAYOUT.tabBar + LAYOUT.tabBarGap : 0));

/** How far the open screen's large title has scrolled (phone): the navigation bar shows its own title once it has gone. */
export const titleScroll = signal(0);
/** How many mounted pages draw a large title of their own (a screen without one shows the bar's title at once). */
export const largeTitles = signal(0);
export const largeTitle = () => largeTitles() > 0;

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
