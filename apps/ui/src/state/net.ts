// The page's connection and visibility (spec 0219): whether the device says it is online, when the person comes back to
// the tab, and how much of the page the on-screen keyboard covers. The app runs in a frame of the page, so the page's
// own window is read where it can be (the same origin): its visibility and its visual viewport are the ones that move.
// Every read is guarded; where a browser lacks one of these, the signal keeps its resting value.

import { signal } from "nsh";

type Listener = (e?: unknown) => void;
interface EventHost {
  addEventListener?: (type: string, fn: Listener) => void;
  removeEventListener?: (type: string, fn: Listener) => void;
}
interface Win extends EventHost {
  navigator?: { onLine?: boolean };
  document?: EventHost & { visibilityState?: string };
  visualViewport?: EventHost & { height: number; offsetTop: number };
  innerHeight?: number;
  parent?: Win;
  top?: Win;
}

/** This frame's window. */
function own(): Win {
  return globalThis as unknown as Win;
}

/** The page's own window when it can be read (same origin), else this frame's. */
function page(): Win {
  const g = own();
  try {
    const t = g.top;
    if (t && t !== g && t.document) return t;
  } catch (_) {
    // another origin: this frame's window is all there is
  }
  return g;
}

/** Whether the device says it has a network. True where it cannot tell. */
export const online = signal(own().navigator?.onLine !== false);

/** How many points of the page the on-screen keyboard covers (0 when it is down, or where it cannot be told). */
export const keyboardInset = signal(0);

/** Whether the page is shown (false while the phone is locked or another app or tab is in front). */
export const pageVisible = signal(page().document?.visibilityState !== "hidden");

const resumers = new Set<(awayMs: number) => void>();
const onlineAgain = new Set<() => void>();

/** Calls `fn` each time the page is shown again, with how long it was hidden. Returns a function that stops it. */
export function onResume(fn: (awayMs: number) => void): () => void {
  resumers.add(fn);
  return () => resumers.delete(fn);
}

/** Calls `fn` each time the device comes back online. Returns a function that stops it. */
export function onOnline(fn: () => void): () => void {
  onlineAgain.add(fn);
  return () => onlineAgain.delete(fn);
}

/** Below this the visual viewport's shortfall is the browser's own toolbar, not a keyboard. */
const KEYBOARD_MIN = 120;

function install(): void {
  const g = own();
  const p = page();
  const nav = () => g.navigator?.onLine !== false;
  const sync = () => {
    const now = nav();
    if (now === online()) return;
    online.set(now);
    if (now) for (const fn of [...onlineAgain]) fn();
  };
  // Both windows hear online and offline; a frame's own is enough, the page's is read too where a browser differs.
  for (const w of new Set([g, p])) {
    try {
      w.addEventListener?.("online", sync);
      w.addEventListener?.("offline", sync);
    } catch (_) {
      // not allowed: the next sync reads it
    }
  }

  let hiddenAt: number | null = pageVisible() ? null : Date.now();
  const visibility = () => {
    const shown = p.document?.visibilityState !== "hidden";
    pageVisible.set(shown);
    if (!shown) {
      if (hiddenAt === null) hiddenAt = Date.now();
      return;
    }
    const away = hiddenAt === null ? 0 : Date.now() - hiddenAt;
    hiddenAt = null;
    sync();
    for (const fn of [...resumers]) {
      try {
        fn(away);
      } catch (_) {
        // one listener's failure does not stop the others
      }
    }
  };
  try {
    p.document?.addEventListener?.("visibilitychange", visibility);
    // iOS Safari restores a page from its cache without a visibility change: `pageshow` says so.
    p.addEventListener?.("pageshow", visibility);
  } catch (_) {
    // no visibility events: nothing refreshes by itself
  }

  const vv = p.visualViewport;
  if (vv) {
    const measure = () => {
      const full = p.innerHeight ?? 0;
      const shortfall = Math.max(0, Math.round(full - (vv.height + vv.offsetTop)));
      keyboardInset.set(shortfall >= KEYBOARD_MIN ? shortfall : 0);
    };
    try {
      vv.addEventListener?.("resize", measure);
      vv.addEventListener?.("scroll", measure);
    } catch (_) {
      // no events: the keyboard is not followed
    }
    measure();
  }
}

install();
