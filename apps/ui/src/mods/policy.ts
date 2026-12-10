// The organisation switch (spec 0119 serves it, spec 0120 obeys it). Pure.

import type { Policy } from "./manager";

export interface PolicyPorts {
  /** `GET /v1/admin/local-mods`. */
  fetchSetting: () => Promise<{ local_mods?: unknown }>;
}

/**
 * Reads the switch. With the feature not built in nothing is requested. Fail closed: a server that
 * does not answer, or answers anything other than "allowed" or "off", leaves mods off.
 */
export async function readPolicy(available: boolean, ports: PolicyPorts): Promise<Policy | null> {
  if (!available) return null;
  try {
    const r = await ports.fetchSetting();
    if (r.local_mods === "allowed") return "allowed";
    if (r.local_mods === "off") return "off";
    return "unreachable";
  } catch (_) {
    return "unreachable";
  }
}

/** The sentence Settings shows when mods are not available, or null when they are. */
export function blockedMessage(b: "unavailable" | "pending" | "org_off" | "org_unreachable" | "killed" | null): string | null {
  switch (b) {
    case "org_off":
      return "Your organisation has turned local mods off. Nothing is loaded and no mod can be added. This is a policy this app follows; a modified app could ignore it, so it is not a technical guarantee.";
    case "org_unreachable":
      return "Local mods stay off because your organisation's setting could not be read. Try again later.";
    case "pending":
      return "Checking whether your organisation allows local mods.";
    case "killed":
      return "Local mods are switched off on this device. Nothing is loaded until you turn them back on.";
    default:
      return null;
  }
}
