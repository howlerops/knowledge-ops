// One command for the browser suite against the real server:
// `node apps/ui/tests/run-real.mjs` (the app must be built first; cargo builds the
// `ko-server-scripted` example, which serves it).
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const r = spawnSync(process.execPath, ["--test", "--test-concurrency=1", "--test-reporter=spec", path.join(here, "real.test.mjs")], {
  stdio: "inherit",
});
process.exit(r.status ?? 1);
