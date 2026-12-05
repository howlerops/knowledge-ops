// Spec 0083: the results of an oidc.sh run, one JSON line per observation in $OIDC_RESULTS.
//   node oidc-report.mjs record <item 1-4> <passed|failed|note> <text>
//   node oidc-report.mjs summary      prints one line per item; exit 1 if any item failed
//                                     or none was run
import fs from "node:fs";

const file = process.env.OIDC_RESULTS;
if (!file) { console.error("OIDC_RESULTS is not set"); process.exit(2); }
const [cmd, ...rest] = process.argv.slice(2);

const TITLES = {
  1: "sign-in over https (private CA, server and browser trust it)",
  2: "first sign-in creates a person; a deactivated person is refused",
  3: "a signing key the server has not seen (Dex restarted)",
  4: "session across a server restart (with and without KO_DATABASE_URL)",
};

if (cmd === "record") {
  const [item, status, ...text] = rest;
  fs.appendFileSync(file, JSON.stringify({ item: Number(item), status, text: text.join(" ") }) + "\n");
} else if (cmd === "summary") {
  const rows = fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
  let bad = false;
  for (const item of [1, 2, 3, 4]) {
    const mine = rows.filter((r) => r.item === item);
    const failed = mine.filter((r) => r.status === "failed");
    const passed = mine.filter((r) => r.status === "passed");
    const verdict = failed.length ? "FAILED" : passed.length ? "passed" : "NOT RUN";
    if (verdict !== "passed") bad = true;
    console.log(`item ${item}: ${verdict}: ${TITLES[item]}`);
    for (const r of mine) console.log(`    [${r.status}] ${r.text}`);
    if (!mine.length) console.log("    [not run] no result was recorded (an earlier step stopped the run)");
  }
  process.exit(bad ? 1 : 0);
}
