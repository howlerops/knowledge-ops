// Text boxes must not submit while an IME composition is open: the Enter key that
// confirms a composed character is not a submit.

import { signal } from "nsh";
import type { Signal } from "nsh";

/** Safari sends the confirming Enter just after the composition ends. */
const AFTER_COMPOSITION_MS = 50;

export interface Composition {
  composing: Signal<boolean>;
  onCompositionChange: (e: { composing: boolean; text: string }) => void;
  /** Wraps a submit handler so it does nothing during or right after a composition. */
  guard: (submit: () => void) => () => void;
}

export function composition(): Composition {
  const composing = signal(false);
  let endedAt = 0;
  return {
    composing,
    onCompositionChange: (e) => {
      if (composing() && !e.composing) endedAt = Date.now();
      composing.set(e.composing);
    },
    guard: (submit) => () => {
      if (composing()) return;
      if (Date.now() - endedAt < AFTER_COMPOSITION_MS) return;
      submit();
    },
  };
}
