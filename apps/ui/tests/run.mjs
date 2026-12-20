// One command for all UI checks: `node apps/ui/tests/run.mjs` (the app must be built first; `contrast.test.mjs`,
// the contrast of the Iron Rain tokens, needs neither the build nor a browser and runs first).
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const r = spawnSync(process.execPath, ["--test", "--test-concurrency=1", "--test-reporter=spec", path.join(here, "contrast.test.mjs"), path.join(here, "ui.test.mjs"), path.join(here, "docs.test.mjs"), path.join(here, "members.test.mjs"), path.join(here, "dev.test.mjs"), path.join(here, "signin.test.mjs"), path.join(here, "vault-sheet.test.mjs"), path.join(here, "voice.test.mjs"), path.join(here, "video.test.mjs"), path.join(here, "network.test.mjs"), path.join(here, "forks.test.mjs"), path.join(here, "runs.test.mjs"), path.join(here, "sides.test.mjs"), path.join(here, "connect-agent.test.mjs")], {
  stdio: "inherit",
});
process.exit(r.status ?? 1);
