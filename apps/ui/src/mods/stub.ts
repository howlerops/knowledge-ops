// The stub engine (spec 0120): a mod is a plain function registered under its name. It stands in for the
// QuickJS VM of a later item. Nothing here loads code at run time: nsh refuses that (spike 0102) and this
// item does not work around it, so there is no eval, no dynamic import and no `new Function`.

import type { Kops } from "./gate";
import type { Manifest } from "./manifest";
import type { ModEngine, ModInstance } from "./manager";

export type ModFactory = (kops: Kops) => ModInstance;

export class StubEngine implements ModEngine {
  private manifests: unknown[] = [];
  private factories = new Map<string, ModFactory>();

  /** Lists a mod. `raw` is what its mod.json says (validated later, like any other). */
  register(raw: unknown, factory: ModFactory): this {
    this.manifests.push(raw);
    const name = (raw as { name?: unknown } | null)?.name;
    // The first registration of a name is the one that runs (a second one is listed as a duplicate and refused).
    if (typeof name === "string" && !this.factories.has(name)) this.factories.set(name, factory);
    return this;
  }

  discover(): unknown[] {
    return this.manifests.slice();
  }

  instantiate(manifest: Manifest, kops: Kops): ModInstance {
    const f = this.factories.get(manifest.name);
    if (f === undefined) throw new Error(`no code registered for ${manifest.name}`);
    return f(kops);
  }
}
