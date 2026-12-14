// Shell state: the sidebar, the screens a person cannot use, the open-conflict count the badge reads (spec 0202),
// and the conflicts lists the Conflicts screen pages through.

import { batch, computed, safeArea, signal, windowSize } from "nsh";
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
/**
 * The text size inside a text field: 16 px under a finger, because iOS Safari zooms the page into any field whose text is
 * smaller and leaves it zoomed (spec 0219); the usual 15 elsewhere.
 */
export const fieldText = (): string =>
  touchUi() ? "text-(length:--fs-compose) leading-(--lh-ui)" : "text-(length:--fs-ui) leading-(--lh-ui)";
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

/** How many conflicts are open (spec 0201: `GET /v1/conflicts?count=1`). The tab bar and sidebar badge read this and never the list. */
export const openCount = signal(0);
/** Reads the count again. A failure leaves the badge as it was. */
export async function refreshOpenCount(): Promise<void> {
  try {
    openCount.set(await api.conflictCount());
  } catch (_) {
    // The badge stays as it was; nothing else depends on it.
  }
}

/**
 * The open conflicts the Conflicts screen has loaded so far (summary and statements), one page after another, in the
 * server's order. Empty until the screen (or a feature that needs the sides, `ensureConflicts`) loads them.
 */
export const openConflicts = signal<Conflict[]>([]);
/** Conflicts that are no longer open (resolved, or closed because a side was withdrawn), loaded the same way. */
export const closedConflicts = signal<Conflict[]>([]);
/** The cursor of the next page of each list, or null when it is complete. */
export const openCursor = signal<string | null>(null);
export const closedCursor = signal<string | null>(null);
/** A further page is being asked for. */
export const conflictsMoreBusy = signal(false);
export const conflictsStatus = signal<"idle" | "loading" | "ready" | "error">("idle");
export const conflictsError = signal<string | null>(null);

/** Bumped by every fresh load, so a page that was asked for before it is dropped when it arrives. */
let conflictsRun = 0;

const dedupe = (l: Conflict[]): Conflict[] => {
  const seen = new Set<string>();
  return l.filter((c) => (seen.has(c.id) ? false : (seen.add(c.id), true)));
};

/** Loads a list from its first page on, and on until it is at least `atLeast` long or complete. */
async function loadList(closed: boolean, atLeast: number): Promise<{ items: Conflict[]; cursor: string | null }> {
  let page = await api.conflictsPage({ closed });
  let items = page.conflicts;
  while (page.next_cursor !== null && items.length < atLeast) {
    page = await api.conflictsPage({ closed, cursor: page.next_cursor });
    items = dedupe([...items, ...page.conflicts]);
  }
  return { items, cursor: page.next_cursor };
}

/**
 * Loads the lists again from the first page (as many pages as were showing, so a refresh does not shorten the list)
 * and reads the count. The Conflicts screen calls it when it opens; so does a resolve or an attached file.
 */
export async function refreshConflicts(): Promise<void> {
  const mine = ++conflictsRun;
  const keepOpen = openConflicts().length;
  const keepClosed = closedConflicts().length;
  conflictsStatus.set("loading");
  void refreshOpenCount();
  try {
    const open = await loadList(false, keepOpen);
    // The closed list is a courtesy: if it fails the open list still shows.
    const closed = await loadList(true, keepClosed).catch(() => ({ items: [] as Conflict[], cursor: null }));
    if (mine !== conflictsRun) return;
    batch(() => {
      openConflicts.set(open.items);
      openCursor.set(open.cursor);
      closedConflicts.set(closed.items);
      closedCursor.set(closed.cursor);
      conflictsError.set(null);
      conflictsStatus.set("ready");
    });
  } catch (e) {
    if (mine !== conflictsRun) return;
    // The sidebar badge stays as it was; the Conflicts screen shows the error.
    conflictsError.set(describeError(e));
    conflictsStatus.set("error");
  }
}

/** Loads the next page of the open (or closed) list and puts it after what is there. */
export async function loadMoreConflicts(closed: boolean): Promise<void> {
  const cursor = (closed ? closedCursor : openCursor)();
  if (cursor === null || conflictsMoreBusy()) return;
  const mine = conflictsRun;
  conflictsMoreBusy.set(true);
  try {
    const page = await api.conflictsPage({ closed, cursor });
    if (mine !== conflictsRun) return;
    batch(() => {
      (closed ? closedConflicts : openConflicts).update((l) => dedupe([...l, ...page.conflicts]));
      (closed ? closedCursor : openCursor).set(page.next_cursor);
      conflictsError.set(null);
    });
  } catch (e) {
    if (mine === conflictsRun) conflictsError.set(describeError(e));
  } finally {
    conflictsMoreBusy.set(false);
  }
}

/** The page's end came into view: the next page of the list that ends the page (open first, closed below it). */
export function loadMoreAtEnd(): void {
  if (conflictsStatus() !== "ready") return;
  if (openCursor() !== null) void loadMoreConflicts(false);
  else if (closedCursor() !== null) void loadMoreConflicts(true);
}

/** For a screen that wants the sides of open conflicts (the answer's callout, a citation, a question's chip): loads them once. */
export function ensureConflicts(): void {
  if (conflictsStatus() === "idle") void refreshConflicts();
}

/** Something changed the conflicts (a source was erased): the count again, and the lists if they were ever loaded. */
export function conflictsChanged(): void {
  if (conflictsStatus() === "idle") void refreshOpenCount();
  else void refreshConflicts();
}

export function resetShell(): void {
  collapsed.set(false);
  drawerOpen.set(false);
  restricted.set({});
  conflictsRun += 1;
  openCount.set(0);
  openConflicts.set([]);
  closedConflicts.set([]);
  openCursor.set(null);
  closedCursor.set(null);
  conflictsMoreBusy.set(false);
  conflictsStatus.set("idle");
  conflictsError.set(null);
}
