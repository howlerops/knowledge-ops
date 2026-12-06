// Regenerates src/mods/kops.d.ts from src/mods/capabilities.ts:
//   node --import ./apps/ui/tests/mods/register.mjs apps/ui/tests/mods/gen-dts.mjs
import { writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { generateDts } from "../../src/mods/capabilities.ts";

const out = fileURLToPath(new URL("../../src/mods/kops.d.ts", import.meta.url));
writeFileSync(out, generateDts());
console.log(`wrote ${out}`);
