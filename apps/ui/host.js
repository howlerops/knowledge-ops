// The page host (nsh.json `web.host`): runs once on the web page, before the app starts, with the DOM.
// nsh 0.8.0 writes the page's own colours as fixed white and black (`html, body` background, the
// `theme-color` metas, the manifest) and sizes the app's box as a fixed element with `inset: 0`. This file
// fixes, on the page and not in the app, what that gets wrong on a phone (spec 0197):
//
//  1. The app's box is `100dvh` tall, so it follows Safari's toolbar as it shows and hides, and takes the
//     full-height box (`bottom: auto`), not one measured once.
//  2. Whatever the app's box does not cover (the strip under Safari's floating toolbar, which Safari draws
//     the page's own background in) is the colour of the wash at the app's edge, not white or black: the
//     `html` background is the wash's colours along its bottom edge (and along its top edge, for the stretch under the status bar).
//  3. `theme-color` (the status bar area in Safari before iOS 26 and in Chrome) is the wash's top-edge colour.
//
// The edge colours are read from the app's own drawing (the root's background and the wash's three pools,
// which are plain elements), so a person's own colours and the look (Classic has no wash) are followed
// without a second copy of the numbers. The app asks for no capability, so no channel from it is needed.

const TOP = 0;
const BOTTOM = 1;
const SAMPLES = 9;

/** "rgb(1, 2, 3)" or "rgba(1, 2, 3, .4)" as [r, g, b, a]. */
function parse(color) {
  const m = /rgba?\(([^)]+)\)/.exec(color || "");
  if (!m) return null;
  const p = m[1].split(/[ ,/]+/).filter(Boolean).map(Number);
  return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1];
}

/** `top` over `under`, both [r, g, b, a] (alpha of `top` scaled by `k`). */
function over(under, top, k) {
  const a = top[3] * k;
  return [0, 1, 2].map((i) => under[i] * (1 - a) + top[i] * a).concat([1]);
}

const css = (c) => `rgb(${c.slice(0, 3).map((v) => Math.round(v)).join(",")})`;

/** The app's root box, its background colour and the wash's pools (elements with a radial mask). */
function find() {
  const root = document.querySelector("#app .nsh-root");
  if (!root) return null;
  const canvas = [...root.children].find((c) => c.classList.contains("nsh-v"));
  const base = canvas && parse(getComputedStyle(canvas).backgroundColor);
  if (!canvas || !base || base[3] === 0) return null;
  const wash = canvas.querySelector(":scope > .nsh-inert");
  const pools = wash ? [...wash.children] : [];
  return { canvas, base, wash, pools };
}

/** The colours of the app along its top or bottom edge: `SAMPLES` of them, left to right. */
function edge(found, which) {
  const box = found.canvas.getBoundingClientRect();
  const y = which === TOP ? 0 : box.height;
  const out = [];
  for (let s = 0; s < SAMPLES; s++) {
    const x = (box.width * s) / (SAMPLES - 1);
    let c = found.base.slice();
    for (const pool of found.pools) {
      const color = parse(getComputedStyle(pool).backgroundColor);
      if (!color || color[3] === 0) continue;
      const r = pool.getBoundingClientRect();
      const radius = Math.min(r.width, r.height) / 2;
      const d = Math.hypot(box.left + x - (r.left + r.width / 2), box.top + y - (r.top + r.height / 2));
      const k = Math.max(0, 1 - d / radius);
      if (k > 0) c = over(c, color, k);
    }
    out.push(c);
  }
  return out;
}

/** The average of a row of colours. */
const mean = (row) => [0, 1, 2].map((i) => row.reduce((a, c) => a + c[i], 0) / row.length);
/** A row of colours as a left-to-right gradient. */
const across = (row) => `linear-gradient(to right, ${row.map(css).join(", ")})`;

export async function createHost() {
  const html = document.documentElement;
  const app = document.getElementById("app");
  const theme = document.createElement("meta");
  theme.name = "theme-color";
  let applied = "";

  // 1. The app's box fills the dynamic viewport. `100vh` first for a browser without `dvh`.
  if (app) {
    app.style.bottom = "auto";
    app.style.height = "100vh";
    app.style.height = "100dvh";
  }

  function paint() {
    const found = find();
    if (!found) return false;
    const top = edge(found, TOP);
    const bottom = edge(found, BOTTOM);
    const key = top.map(css).join() + bottom.map(css).join();
    if (key === applied) return true;
    applied = key;
    // 2. The page's own background, beyond the app's box (Safari draws it beside its toolbar, and under the status bar):
    // the wash's colours along the bottom edge, and along the top edge for the first stretch down from it.
    html.style.background = `${across(top)} top / 100% 160px no-repeat, ${across(bottom)}, ${css(mean(bottom))}`;
    document.body.style.background = "transparent";
    // 3. The browser's colour for its own bars.
    for (const m of document.querySelectorAll('meta[name="theme-color"]')) m.remove();
    theme.content = css(mean(top));
    document.head.append(theme);
    return true;
  }

  let queued = false;
  const soon = () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      paint();
    });
  };

  // The wash is drawn once the app has started (and again for a new look or size): look until it is there,
  // then follow its pools and the page's colour scheme and size.
  let watching = null;
  const look = () => {
    const found = find();
    if (found && found.wash && watching !== found.wash) {
      watching = found.wash;
      new MutationObserver(soon).observe(found.wash, { attributes: true, subtree: true, attributeFilter: ["style", "class"] });
    }
    paint();
  };
  const timer = setInterval(look, 250);
  setTimeout(() => clearInterval(timer), 120000);
  setInterval(look, 4000); // a change of the person's own colours, or a look, that no event announces
  addEventListener("resize", soon);
  visualViewport?.addEventListener("resize", soon);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
    applied = "";
    setTimeout(look, 150);
    setTimeout(look, 700);
  });

  return {
    call() {
      throw new Error("this page host has no functions");
    },
    post() {},
  };
}
