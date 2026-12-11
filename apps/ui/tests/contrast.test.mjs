// Contrast of the Iron Rain look (spec 0210), computed from the tokens the app uses: `src/ui/ironRain.ts`
// layered over the Glass tokens of `theme.json`, as `looks.ts` does. Needs no browser and no build:
//
//     node --test apps/ui/tests/contrast.test.mjs
//
// (`tests/run.mjs` runs it first.) Node 22 reads the TypeScript module directly (type stripping); the module
// has no imports for that reason.
//
// What is checked, in light and dark:
//   - text and muted text at least 4.5:1 (WCAG AA) on the background, the card, the hover colour, the glass
//     material, the accent tint and a selected row's fill, each over the plain background and over the faint gold
//     glow of the wash at its centre;
//   - gold text (`accent`) at least 4.5:1 on the same, so it may be used at any size and weight; text on the
//     filled gold (`on-accent` on `accent-fill`) at least 4.5:1; the gold of rings and bars at least 3:1;
//   - warning, error and success text at least 4.5:1 on the background, the card and their own tint, and the
//     warning and error hues well apart from the gold and from each other (hue and colour difference). How far
//     apart they stay with colour-vision deficiency is reported, not required: a warning always carries its icon
//     and its words (WCAG 1.4.1), and with protanopia an orange-red and a gold of the same lightness converge;
//   - the chart series: gold first, each mark at least 3:1 on the background and the card, and every pair told
//     apart under normal vision and under protanopia, deuteranopia and tritanopia.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const shipped = JSON.parse(fs.readFileSync(path.join(here, "..", "theme.json"), "utf8")).cssVars;
const { IRON_RAIN } = await import(path.join(here, "..", "src", "ui", "ironRain.ts"));

/** The look's tokens of one mode, over the shipped ones (as `buildTheme` layers them). */
const tokens = (mode) => ({ ...shipped[mode], ...IRON_RAIN[mode] });

// --- Colour arithmetic -----------------------------------------------------------------------------------------

const hex = (h) => {
  const s = h.replace("#", "");
  const full = s.length <= 4 ? [...s].map((c) => c + c).join("") : s;
  const n = (i) => parseInt(full.slice(i, i + 2), 16);
  return { r: n(0), g: n(2), b: n(4), a: full.length >= 8 ? n(6) / 255 : 1 };
};
/** `f` over `b` (`b` opaque), the alpha of `f` scaled by `k`. */
const over = (f, b, k = 1) => {
  const a = f.a * k;
  return { r: f.r * a + b.r * (1 - a), g: f.g * a + b.g * (1 - a), b: f.b * a + b.b * (1 - a), a: 1 };
};
const lin = (v) => {
  const x = v / 255;
  return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4;
};
const lum = (c) => 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
const ratio = (a, b) => {
  const x = lum(a), y = lum(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
};
const hue = (c) => {
  const [r, g, b] = [c.r / 255, c.g / 255, c.b / 255];
  const max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
  if (d === 0) return NaN;
  const h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return (h * 60 + 360) % 360;
};
const hueGap = (a, b) => {
  const d = Math.abs(hue(a) - hue(b)) % 360;
  return Math.min(d, 360 - d);
};
/** CIELAB (D65) of an sRGB colour. */
const lab = (c) => {
  const [r, g, b] = [lin(c.r), lin(c.g), lin(c.b)];
  const x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
  const y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  const z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
  const f = (t) => (t > 216 / 24389 ? Math.cbrt(t) : (24389 / 27 * t + 16) / 116);
  return [116 * f(y) - 16, 500 * (f(x) - f(y)), 200 * (f(y) - f(z))];
};
/** CIE76 colour difference. */
const deltaE = (a, b) => {
  const [p, q] = [lab(a), lab(b)];
  return Math.hypot(p[0] - q[0], p[1] - q[1], p[2] - q[2]);
};
// Colour-vision deficiency, full severity (Machado, Oliveira and Fernandes 2009), applied in linear RGB.
const CVD = {
  protanopia: [[0.152286, 1.052583, -0.204868], [0.114503, 0.786281, 0.099216], [-0.003882, -0.048116, 1.051998]],
  deuteranopia: [[0.367322, 0.860646, -0.227968], [0.280085, 0.672501, 0.047413], [-0.01182, 0.04294, 0.968881]],
  tritanopia: [[1.255528, -0.076749, -0.178779], [-0.078411, 0.930809, 0.147602], [0.004733, 0.691367, 0.3039]],
};
const unlin = (x) => {
  const v = Math.min(1, Math.max(0, x));
  return 255 * (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055);
};
const seenWith = (kind, c) => {
  if (kind === "normal") return c;
  const m = CVD[kind];
  const v = [lin(c.r), lin(c.g), lin(c.b)];
  const [r, g, b] = m.map((row) => unlin(row[0] * v[0] + row[1] * v[1] + row[2] * v[2]));
  return { r, g, b, a: 1 };
};

// --- The places text sits on -------------------------------------------------------------------------------------

/** The backdrops: the base alone, each glow pool at its centre, and both glows stacked. */
function backdrops(t) {
  const c = (k) => hex(t[k]);
  const bg = c("bg");
  return { plain: bg, glow: over(c("wash-1"), bg), foot: over(c("wash-3"), bg), both: over(c("wash-3"), over(c("wash-2"), over(c("wash-1"), bg))) };
}
/** Every fill text is drawn on, over one backdrop. */
function fills(t, back) {
  const c = (k) => hex(t[k]);
  const card = over(c("surface"), back);
  const glass = over(c("glass"), back);
  return {
    background: back,
    card,
    "hover (surface-2)": over(c("surface-2"), back),
    glass,
    "glass-strong": over(c("glass-strong"), back),
    "glass-solid": over(c("glass-solid"), back),
    "accent tint on a card": over(c("accent-soft"), card),
    "selected row on glass (accent at 15%)": over(c("accent"), glass, 0.15),
    "selected row on a card (accent at 15%)": over(c("accent"), card, 0.15),
  };
}

const MODES = ["light", "dark"];
const report = [];

test("iron_rain_sets_every_colour_token_so_nothing_of_the_glass_blue_shows", () => {
  for (const mode of MODES) {
    const missing = Object.keys(shipped[mode]).filter((k) => !(k in IRON_RAIN[mode]));
    assert.deepEqual(missing, [], `${mode}: tokens left to Glass: ${missing.join(", ")}`);
    // No token is blue: the accent family, links and charts are gold and its companions.
    for (const [k, v] of Object.entries(IRON_RAIN[mode])) {
      const c = hex(v);
      if (c.a === 0 || k.startsWith("chart-")) continue;
      const h = hue(c);
      const chroma = Math.max(c.r, c.g, c.b) - Math.min(c.r, c.g, c.b);
      assert.ok(!(h > 190 && h < 260 && chroma > 40), `${mode} ${k} ${v} is blue`);
    }
  }
});

test("iron_rain_text_and_muted_text_are_at_least_4_5_to_1_on_every_fill_in_both_modes", () => {
  const bad = [];
  for (const mode of MODES) {
    const t = tokens(mode);
    for (const [where, back] of Object.entries(backdrops(t))) {
      for (const [what, on] of Object.entries(fills(t, back))) {
        for (const fg of ["text", "text-2"]) {
          const r = ratio(hex(t[fg]), on);
          // On a selected row (the sidebar's open screen, the tab bar's open tab, the palette's focused row) muted
          // colour is only ever an icon, which needs 3:1 (WCAG 1.4.11); its words are `text` or gold.
          const need = fg === "text-2" && what.startsWith("selected") ? 3 : 4.5;
          if (where === "plain") report.push(`${mode} ${fg} on ${what}: ${r.toFixed(2)}${need < 4.5 ? " (icons only: 3:1)" : ""}`);
          if (r < need) bad.push(`${mode} ${where} ${fg} on ${what}: ${r.toFixed(2)}`);
        }
      }
    }
  }
  assert.deepEqual(bad, [], `below 4.5:1: ${bad.join("; ")}`);
});

test("iron_rain_gold_text_passes_at_any_size_and_text_on_the_gold_fill_passes", () => {
  const bad = [];
  for (const mode of MODES) {
    const t = tokens(mode);
    for (const [where, back] of Object.entries(backdrops(t))) {
      for (const [what, on] of Object.entries(fills(t, back))) {
        const r = ratio(hex(t.accent), on);
        if (where === "plain") report.push(`${mode} gold text (accent ${t.accent}) on ${what}: ${r.toFixed(2)}`);
        if (r < 4.5) bad.push(`${mode} ${where} gold text on ${what}: ${r.toFixed(2)}`);
      }
      // Rings, bars and the dots of progress: non-text, 3:1 (WCAG 1.4.11).
      for (const [what, on] of [["background", back], ["card", over(hex(t.surface), back)]]) {
        const r = ratio(hex(t.accent), on);
        if (r < 3) bad.push(`${mode} ${where} gold ring on ${what}: ${r.toFixed(2)}`);
      }
    }
    const r = ratio(hex(t["on-accent"]), hex(t["accent-fill"]));
    report.push(`${mode} on-accent ${t["on-accent"]} on the gold fill ${t["accent-fill"]}: ${r.toFixed(2)}`);
    if (r < 4.5) bad.push(`${mode} on-accent on accent-fill: ${r.toFixed(2)}`);
    // The light mode's gold text is the dark gold of the page or darker.
    if (mode === "light") assert.ok(lum(hex(t.accent)) <= lum(hex("#9A7A18")), `light gold text ${t.accent} is lighter than #9A7A18`);
  }
  // The filled gold is the page's gold in dark and a deeper gold in light (its edge shows on the paper, below).
  assert.equal(tokens("light")["accent-fill"].toUpperCase(), "#9C7A14");
  assert.equal(tokens("dark")["accent-fill"].toUpperCase(), "#C49B21");
  assert.equal(tokens("dark").accent.toUpperCase(), "#C49B21");
  assert.deepEqual(bad, [], `too low: ${bad.join("; ")}`);
});

test("control_edges_and_the_primary_fill_are_3_to_1_on_every_fill_they_sit_on", () => {
  // WCAG 1.4.11: what shows that something can be pressed or typed in (the edge of a secondary button, a field,
  // the Share button, a filter, a row to pick) is at least 3:1 against what is next to it. Iron Rain is checked on
  // every fill and backdrop above; the shipped Glass tokens on their background, card and hover colour.
  const bad = [];
  for (const mode of MODES) {
    const t = tokens(mode);
    for (const [where, back] of Object.entries(backdrops(t))) {
      for (const [what, on] of Object.entries(fills(t, back))) {
        const r = ratio(hex(t.control), on);
        if (where === "plain") report.push(`${mode} control edge ${t.control} on ${what}: ${r.toFixed(2)}`);
        if (r < 3) bad.push(`${mode} ${where} control edge on ${what}: ${r.toFixed(2)}`);
      }
      for (const [what, on] of [["background", back], ["card", over(hex(t.surface), back)]]) {
        const r = ratio(hex(t["accent-fill"]), on);
        report.push(`${mode} ${where} primary fill ${t["accent-fill"]} on ${what}: ${r.toFixed(2)}`);
        if (r < 3) bad.push(`${mode} ${where} primary fill on ${what}: ${r.toFixed(2)}`);
      }
    }
    const g = shipped[mode];
    for (const what of ["bg", "surface", "surface-2"]) {
      const r = ratio(hex(g.control), hex(g[what]));
      if (r < 3) bad.push(`glass ${mode} control edge on ${what}: ${r.toFixed(2)}`);
    }
  }
  assert.deepEqual(bad, [], bad.join("; "));
});

test("iron_rain_warnings_and_errors_read_and_are_told_apart_from_the_gold", () => {
  const bad = [];
  for (const mode of MODES) {
    const t = tokens(mode);
    const back = hex(t.bg);
    const card = over(hex(t.surface), back);
    for (const [fg, soft] of [["warn", "warn-soft"], ["danger", "danger-soft"], ["ok", null]]) {
      const ons = [["background", back], ["card", card], ...(soft ? [[soft, over(hex(t[soft]), card)]] : [])];
      for (const [what, on] of ons) {
        const r = ratio(hex(t[fg]), on);
        report.push(`${mode} ${fg} on ${what}: ${r.toFixed(2)}`);
        if (r < 4.5) bad.push(`${mode} ${fg} on ${what}: ${r.toFixed(2)}`);
      }
    }
    // Side by side: the "People disagree" callout and the conflict icon (warn) next to gold text, the gold fill
    // and a gold badge; and warn next to danger.
    const pairs = [["warn", "accent"], ["warn", "accent-fill"], ["danger", "accent"], ["danger", "accent-fill"], ["warn", "danger"]];
    for (const [a, b] of pairs) {
      const gap = hueGap(hex(t[a]), hex(t[b]));
      report.push(`${mode} hue gap ${a} ${t[a]} / ${b} ${t[b]}: ${gap.toFixed(0)} degrees`);
      if (gap < 20) bad.push(`${mode} ${a} and ${b} are ${gap.toFixed(0)} degrees apart in hue`);
      const d = deltaE(hex(t[a]), hex(t[b]));
      if (d < 15) bad.push(`${mode}: ${a} and ${b} differ by only ${d.toFixed(1)} (CIE76)`);
      const cvd = ["protanopia", "deuteranopia", "tritanopia"].map((kind) => `${kind} ${deltaE(seenWith(kind, hex(t[a])), seenWith(kind, hex(t[b]))).toFixed(1)}`);
      report.push(`${mode} ${a} / ${b}: CIE76 ${d.toFixed(1)}; ${cvd.join(", ")}`);
    }
    // The warning tint is not the gold tint.
    const dt = deltaE(over(hex(t["warn-soft"]), card), over(hex(t["accent-soft"]), card));
    if (dt < 8) bad.push(`${mode} warn-soft and accent-soft differ by only ${dt.toFixed(1)}`);
  }
  assert.deepEqual(bad, [], bad.join("; "));
});

test("iron_rain_chart_series_start_with_gold_hold_3_to_1_and_are_told_apart_with_colour_vision_deficiency", () => {
  const bad = [];
  const series = (t) => [1, 2, 3, 4, 5, 6].map((i) => hex(t[`chart-${i}`]));
  for (const mode of MODES) {
    const t = tokens(mode);
    const gold = hex(t["chart-1"]);
    assert.ok(hueGap(gold, hex("#C49B21")) < 6, `${mode} chart-1 ${t["chart-1"]} is not the gold`);
    const back = hex(t.bg);
    const card = over(hex(t.surface), back);
    series(t).forEach((c, i) => {
      for (const [what, on] of [["background", back], ["card", card]]) {
        const r = ratio(c, on);
        report.push(`${mode} chart-${i + 1} on ${what}: ${r.toFixed(2)}`);
        if (r < 3) bad.push(`${mode} chart-${i + 1} on ${what}: ${r.toFixed(2)}`);
      }
    });
    for (const kind of ["normal", "protanopia", "deuteranopia", "tritanopia"]) {
      const seen = series(t).map((c) => seenWith(kind, c));
      let worst = Infinity, which = "";
      for (let i = 0; i < seen.length; i++) {
        for (let j = i + 1; j < seen.length; j++) {
          const d = deltaE(seen[i], seen[j]);
          if (d < worst) [worst, which] = [d, `chart-${i + 1}/chart-${j + 1}`];
        }
      }
      report.push(`${mode} ${kind}: closest chart pair ${which} differs by ${worst.toFixed(1)} (CIE76)`);
      // The legend's markers, the bars' patterns and the lines' dashes tell series apart as well (spec 0207); the
      // colours alone must still not collapse into one another.
      if (worst < 12) bad.push(`${mode} ${kind}: ${which} differ by only ${worst.toFixed(1)}`);
    }
  }
  assert.deepEqual(bad, [], bad.join("; "));
});

test("iron_rain_contrast_report", (t) => {
  // The ratios, for the record (shown as diagnostics by the test reporter).
  for (const line of report) t.diagnostic(line);
  if (process.env.KO_CONTRAST_REPORT) console.log(report.join("\n"));
  assert.ok(report.length > 0);
});
