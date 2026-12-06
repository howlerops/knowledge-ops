// One command for the local-mods checks (spec 0120): `node apps/ui/tests/mods/run.mjs`.
//
//   contract.test.mjs   pure logic under Node (validator, tree check, gate, trust, manager, policy),
//                       against the mock API's request log. Needs no browser and no built app.
//   ui.test.mjs         the same feature in the built app, driven by Playwright. Needs the built app
//                       (`nsh package App.tsx --target web`) as the main suite does: add `--ui`.
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const files = ["contract.test.mjs", ...(process.argv.includes("--ui") ? ["ui.test.mjs"] : [])].map((f) => path.join(here, f));
const r = spawnSync(
  process.execPath,
  ["--import", path.join(here, "register.mjs"), "--test", "--test-concurrency=1", "--test-reporter=spec", ...files],
  { stdio: "inherit" },
);
process.exit(r.status ?? 1);
