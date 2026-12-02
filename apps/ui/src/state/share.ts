// Sharing a thread: who is in it, and finding people to add. Only the owner may change it;
// the server enforces that, the UI just does not offer it to anyone else.

import { batch, signal } from "nsh";
import { api, describeError } from "../api";
import type { PersonRef } from "../api";
import { current, reloadPeople } from "./thread";

export const sharing = signal(false);
export const query = signal("");
export const results = signal<PersonRef[]>([]);
export const searching = signal(false);
export const shareError = signal<string | null>(null);
/** The person being added or removed right now. */
export const busyPerson = signal<string | null>(null);

let seq = 0;
let timer: ReturnType<typeof setTimeout> | undefined;

/** Search as the person types (200 ms after the last key); an empty box lists the first few people. */
export function search(q: string): void {
  query.set(q);
  if (timer) clearTimeout(timer);
  timer = setTimeout(() => void runSearch(), 200);
}

export async function runSearch(): Promise<void> {
  const mine = ++seq;
  searching.set(true);
  try {
    const found = await api.people(query().trim());
    if (mine !== seq) return;
    batch(() => {
      results.set(found);
      shareError.set(null);
    });
  } catch (e) {
    if (mine === seq) shareError.set(describeError(e));
  } finally {
    if (mine === seq) searching.set(false);
  }
}

export async function add(person: string, role: "viewer" | "participant"): Promise<void> {
  const id = current()?.id;
  if (!id || busyPerson() !== null) return;
  batch(() => {
    busyPerson.set(person);
    shareError.set(null);
  });
  try {
    await api.shareThread(id, person, role);
    await reloadPeople();
  } catch (e) {
    shareError.set(describeError(e));
  } finally {
    busyPerson.set(null);
  }
}

export async function remove(person: string): Promise<void> {
  const id = current()?.id;
  if (!id || busyPerson() !== null) return;
  batch(() => {
    busyPerson.set(person);
    shareError.set(null);
  });
  try {
    await api.unshareThread(id, person);
    await reloadPeople();
  } catch (e) {
    shareError.set(describeError(e));
  } finally {
    busyPerson.set(null);
  }
}

export function openShare(): void {
  batch(() => {
    query.set("");
    results.set([]);
    shareError.set(null);
    sharing.set(true);
  });
  void runSearch();
}

export function closeShare(): void {
  sharing.set(false);
}
