// Motion that the person can turn off (the "reduce motion" setting, spec 0101). Classes that
// animate are written as `${TC()}` and `${PULSE()}`, so they are empty when it is off; the
// durations handed to `createMotion` are 0.

import { prefs } from "../state/custom";
import { motionReduced } from "./looks";
import { MOTION as SHIPPED } from "./tokens";

/** The person's setting, or the system's reduce-motion (`prefers-reduced-motion` on the web). */
export const reduced = (): boolean => prefs().reduce_motion || motionReduced();

/** Colour transitions on hover and press. */
export const TC = (): string => (reduced() ? "" : "transition-colors duration-120");
/** The thumb of a switch sliding. */
export const TT = (): string => (reduced() ? "" : "transition-transform duration-120");
/** The soft pulse on a working step or a loading row. */
export const PULSE = (): string => (reduced() ? "" : "animate-pulse");

/** Durations in milliseconds, 0 with reduced motion. */
export const MOTION = {
  get row() {
    return reduced() ? 0 : SHIPPED.row;
  },
  get panel() {
    return reduced() ? 0 : SHIPPED.panel;
  },
  get pulse() {
    return reduced() ? 0 : SHIPPED.pulse;
  },
};
