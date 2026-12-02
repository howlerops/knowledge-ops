// Who is signed in. The token lives in memory (see api/client.ts).

import { signal } from "nsh";
import { api, describeError, setToken } from "../api";
import type { Me } from "../api";
import { refreshConflicts, resetShell } from "./shell";
import { resetThreads } from "./thread";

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
}

/** The first word of the display name, for the greeting. */
export function firstName(m: Me): string {
  const full = (m.display_name ?? m.person).trim();
  return full.split(/\s+/)[0] || full;
}
