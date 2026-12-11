// Looking again at the saved statements for contradictions (spec 0202, server side 0199): admins start a pass, the
// page shows where it stands and says how it ended. The server owns the pass; this module only asks and words it.

import { signal } from "nsh";
import { api, ApiError, describeError } from "../api";
import type { Recheck } from "../api";
import { location } from "./router";
import { refreshConflicts } from "./shell";

/** How often a running pass is looked at again, while the Conflicts screen is open. */
export const RECHECK_POLL_MS = 3000;

/** The latest pass (null: not asked yet). */
export const recheck = signal<Recheck | null>(null);
export const recheckError = signal<string | null>(null);
/** The start request is in flight. */
export const recheckStarting = signal(false);
/** "Check everything again" was chosen and its warning is showing. */
export const recheckAskFull = signal(false);

let timer: ReturnType<typeof setTimeout> | null = null;

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** Where the pass stands, in words: one line, then (when there is one) a second line of detail. */
export function recheckWords(r: Recheck): { title: string; detail: string } {
  const found = plural(r.conflicts_found, "new conflict", "new conflicts");
  const of = `${r.statements_checked} of ${plural(r.statements_total, "statement", "statements")}`;
  const unchecked =
    r.statements_unchecked > 0
      ? ` ${plural(r.statements_unchecked, "statement", "statements")} got no usable answer from the model; the next check looks at ${r.statements_unchecked === 1 ? "it" : "them"} again.`
      : "";
  switch (r.status) {
    case "idle":
      return { title: "Not checked yet", detail: "No check of the saved statements has been started." };
    case "running":
      return { title: "Checking saved statements", detail: `${of} checked so far. ${found} found.` };
    case "done":
      return { title: "Check finished", detail: `Checked ${plural(r.statements_checked, "statement", "statements")}. ${found} found.${unchecked}` };
    case "stopped_at_cap": {
      const left = Math.max(0, r.statements_total - r.statements_checked);
      const limit = r.max_model_calls === null ? "the limit on model calls" : `the limit of ${plural(r.max_model_calls, "model call", "model calls")}`;
      return {
        title: "Stopped at the limit",
        detail: `Stopped at ${limit}. ${plural(left, "statement was", "statements were")} not reached; the next check carries on from there. ${found} found.${unchecked}`,
      };
    }
    case "failed":
      return { title: "The check failed", detail: `It stopped after ${of}. ${found} found before it stopped. Start it again to carry on.` };
  }
}

export const recheckRunning = () => recheck()?.status === "running";

function stopWatching(): void {
  if (timer !== null) clearTimeout(timer);
  timer = null;
}

/** Looks again in three seconds, only while a pass runs and the Conflicts screen is the one open. */
function watch(): void {
  if (timer !== null) return;
  if (!recheckRunning() || location().screen !== "conflicts") return;
  timer = setTimeout(() => {
    timer = null;
    if (location().screen !== "conflicts") return;
    void loadRecheck();
  }, RECHECK_POLL_MS);
}

/** Reads the latest pass, and goes on looking while it runs. A pass that has just ended brings its conflicts into the list. */
export async function loadRecheck(): Promise<void> {
  const was = recheck()?.status;
  try {
    const now = await api.recheckStatus();
    recheck.set(now);
    recheckError.set(null);
    if (was === "running" && now.status !== "running" && now.conflicts_found > 0) void refreshConflicts();
  } catch (e) {
    recheckError.set(describeError(e));
    return;
  }
  watch();
}

/** Called when the screen closes: nothing is polled in the background. */
export function leaveRecheck(): void {
  stopWatching();
}

/** Starts a pass. A pass already running (409 `recheck_running`) is shown as it is, not as an error. */
export async function startRecheck(full: boolean): Promise<void> {
  if (recheckStarting()) return;
  recheckStarting.set(true);
  recheckAskFull.set(false);
  recheckError.set(null);
  try {
    await api.startRecheck(full);
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 409 && e.code === "recheck_running")) {
      recheckError.set(
        e instanceof ApiError && e.status === 429
          ? "The model quota for today is spent, so the check cannot start. Try again tomorrow."
          : describeError(e),
      );
      recheckStarting.set(false);
      return;
    }
  }
  recheckStarting.set(false);
  stopWatching();
  await loadRecheck();
}

export function resetRecheck(): void {
  stopWatching();
  recheck.set(null);
  recheckError.set(null);
  recheckStarting.set(false);
  recheckAskFull.set(false);
}
