// Who is signed in. The token lives in memory (see api/client.ts).

import { signal } from "nsh";
import { api, describeError, setToken } from "../api";
import type { Me } from "../api";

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
}
