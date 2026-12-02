// Who is signed in. The token lives in memory (see api/client.ts).

import { signal } from "nsh";
import { api, describeError, setToken } from "../api";
import type { Me } from "../api";
import { refreshMemory, resetMemory } from "./memory";
import { resetModelsState } from "./models";
import { refreshConflicts, resetShell } from "./shell";
import { refreshThreads, resetThreads } from "./thread";

export const me = signal<Me | null>(null);
export const signInBusy = signal(false);
export const signInError = signal<string | null>(null);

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
    me.set(await api.me());
    void refreshConflicts();
    void refreshThreads();
    void refreshMemory();
  } catch (e) {
    setToken(null);
    signInError.set(describeError(e));
  } finally {
    signInBusy.set(false);
  }
}

export function signOut(): void {
  setToken(null);
  me.set(null);
  resetShell();
  resetThreads();
  resetMemory();
  resetModelsState();
}

/** The first word of the display name, for the greeting. */
export function firstName(m: Me): string {
  const full = (m.display_name ?? m.person).trim();
  return full.split(/\s+/)[0] || full;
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
