// A check that no visible text leaves its box (spec 0203, item 7).
//
// nsh draws each run of text as an absolutely placed `.nsh-run` element at the width the engine measured, so a run
// whose DOM width is larger than the measured one (the bug of item 1) shows as a run that passes the right edge of the
// box the engine laid the text out in. nsh gives every element an absolute frame (`left`, `top`, `width`, `height`), so
// padding is not in the computed style; the text's own box is its run's parent. `overflowing(page)` returns every visible
// text run whose box passes the right edge of
//   - the viewport, or
//   - the text's own box (what the engine measured it to fit), or
//   - the nearest ancestor that is a card (a box with a border or a background of its own: a card, a pill, a chip, a
//     callout, a bubble, an input), whose border box is the edge a person sees.
// Runs inside something that scrolls sideways on purpose, or that is clipped or hidden, are left out. It reads boxes
// only; it changes nothing on the page.
const TOLERANCE = 0.75; // px: sub-pixel rounding of a box is not overflow

export async function overflowing(page) {
  return page.evaluate((tolerance) => {
    const visible = (el) => {
      for (let n = el; n && n !== document.documentElement; n = n.parentElement) {
        const s = getComputedStyle(n);
        if (s.display === "none" || s.visibility === "hidden" || Number(s.opacity) === 0) return false;
      }
      return true;
    };
    const hasOwnBox = (s) => {
      const bg = s.backgroundColor;
      const filled = bg !== "rgba(0, 0, 0, 0)" && bg !== "transparent";
      const border = ["Top", "Right", "Bottom", "Left"].some((e) => parseFloat(s[`border${e}Width`]) > 0 && s[`border${e}Style`] !== "none");
      return filled || border;
    };
    const clipsX = (s) => /(hidden|clip|auto|scroll)/.test(s.overflowX);
    const viewport = document.documentElement.clientWidth;
    const out = [];
    for (const run of document.querySelectorAll(".nsh-run")) {
      const text = run.textContent;
      if (!text || !text.trim() || !visible(run)) continue;
      const r = run.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) continue;
      // The nearest box with its own edge, and whether something between clips or scrolls sideways.
      let card = null, clipped = false;
      // A row that scrolls sideways on purpose (a row of filter pills) is its own edge, wherever its pills sit.
      for (let n = run.parentElement; n && n !== document.body; n = n.parentElement) {
        if (clipsX(getComputedStyle(n)) && n.scrollWidth > n.clientWidth + 1) { clipped = true; break; }
      }
      if (clipped) continue;
      for (let n = run.parentElement; n && n !== document.body; n = n.parentElement) {
        const s = getComputedStyle(n);
        if (n.classList.contains("nsh-root") || n.id === "app") break;
        if (clipsX(s)) {
          // A box that clips its own text (a one-line label with an ellipsis), or a row that scrolls sideways on purpose
          // (a row of filter pills), is its own edge.
          const b = n.getBoundingClientRect();
          if ((b.width > 0 && b.width < viewport) || n.scrollWidth > n.clientWidth + 1) { clipped = true; break; }
        }
        if (hasOwnBox(s)) {
          const b = n.getBoundingClientRect();
          // The page's own full-width fills are not cards.
          if (b.width < viewport - 0.5) { card = { el: n, s, b }; break; }
        }
      }
      if (clipped) continue;
      const names = [];
      if (r.right > viewport + tolerance) names.push(`the viewport (${(r.right - viewport).toFixed(1)}px)`);
      const own = run.parentElement.getBoundingClientRect();
      if (own.width > 0 && r.right > own.right + tolerance) names.push(`the box it was laid out in (${(r.right - own.right).toFixed(1)}px)`);
      if (card && r.right > card.b.right + tolerance) {
        names.push(`its card (${(r.right - card.b.right).toFixed(1)}px past ${card.el.getAttribute("aria-label") || card.el.className.toString().slice(0, 40)})`);
      }
      if (names.length) out.push({ text: text.length > 50 ? text.slice(0, 50) + "…" : text, passes: names.join(" and "), right: Math.round(r.right * 10) / 10 });
    }
    return out;
  }, TOLERANCE);
}

/** Fails, naming each run, when any visible text passes the right edge of its card or of the viewport. */
export async function assertNoOverflow(page, where) {
  const found = await overflowing(page);
  if (found.length > 0) {
    const lines = found.slice(0, 12).map((f) => `  "${f.text}" passes ${f.passes}`);
    const err = new Error(`${where}: ${found.length} text run(s) leave their box\n${lines.join("\n")}`);
    err.overflow = found;
    throw err;
  }
}
