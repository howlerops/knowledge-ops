// Local mods in the app (spec 0120): the one manager, mirrored into signals for the screens.
//
// With `LOCAL_MODS_AVAILABLE` false nothing here starts: no storage read, no request for the
// organisation's switch, an empty snapshot.

import { Storage, signal } from "nsh";
import { api } from "../api";
import { LOCAL_MODS_AVAILABLE, STUB_EXAMPLE_MODS } from "./build";
import { exampleEngine } from "./examples";
import { ModManager } from "./manager";
import type { Snapshot } from "./manager";
import { readPolicy } from "./policy";
import { relay } from "./relay";
import { StubEngine } from "./stub";
import { TrustStore } from "./trust";
import type { Approval, Warning } from "./trust";

const manager = new ModManager({
  available: LOCAL_MODS_AVAILABLE,
  engine: STUB_EXAMPLE_MODS ? exampleEngine() : new StubEngine(),
  port: relay,
  store: new TrustStore(Storage),
});

export const modsSnapshot = signal<Snapshot>(manager.snapshot());
manager.subscribe((s) => modsSnapshot.set(s));

/** The warning open on screen, for the mod with this key, or null. */
export const reviewing = signal<{ key: string; approval: Exclude<Approval, null>; warning: Warning } | null>(null);

/** After sign-in: read the device's approvals and the organisation's switch, then load what is approved. */
export async function startMods(): Promise<void> {
  if (!LOCAL_MODS_AVAILABLE) return;
  await manager.init();
  const p = await readPolicy(LOCAL_MODS_AVAILABLE, { fetchSetting: () => api.localMods() });
  await manager.setPolicy(p ?? "pending");
}

/** On sign-out: unload everything and hide it until the next sign-in. */
export async function stopMods(): Promise<void> {
  reviewing.set(null);
  await manager.setPolicy("pending");
}

/** The switch of one mod. Turning one on that needs approval opens the warning instead of loading it. */
export async function toggleMod(key: string, on: boolean): Promise<void> {
  const r = await manager.setEnabled(key, on);
  if (on && r.needs !== null) reviewMod(key);
}

export function reviewMod(key: string): void {
  const a = manager.approvalFor(key);
  reviewing.set(a === null ? null : { key, ...a });
}

export function cancelReview(): void {
  reviewing.set(null);
}

export async function confirmReview(): Promise<void> {
  const r = reviewing();
  reviewing.set(null);
  if (r !== null) await manager.approve(r.key);
}

export const killMods = () => manager.killAll();
export const resumeMods = () => manager.resume();
export const runMod = (key: string) => manager.run(key);
export const pressInMod = (key: string, id: string, value?: string) => manager.dispatch(key, id, value === undefined ? {} : { value });
