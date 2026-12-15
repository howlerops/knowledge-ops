// The condition under which spec 0203's text bug shows, forced in Chromium (spec 0203, item 1).
//
// nsh measures text on canvas at the font size times the pixel ratio and divides by the ratio; the DOM draws it at the
// plain size. A font whose widths depend on its size (SF on an iPhone) is therefore measured narrower than drawn.
// Chromium has no such font here, so `tightenLargeCanvasText` makes canvas text of 20 px and more 4.5% narrower than
// the same text at its own size, which is the measured effect of an optical-size axis (tests/fonts, see the test
// "ui_text_is_measured_as_the_dom_draws_it", which uses a real variable font for the same fact). It is installed
// before the page's own scripts, so `apps/ui/host.js` wraps it like it wraps the browser's.
export const FORCED_NARROW_MEASURE = `(() => {
  const proto = CanvasRenderingContext2D.prototype;
  const measure = proto.measureText;
  proto.measureText = function (text) {
    const m = measure.call(this, text);
    const px = parseFloat((/([0-9.]+)px/.exec(this.font) || [])[1]);
    if (px >= 20 && this.canvas && !this.canvas.isConnected) {
      Object.defineProperty(m, "width", { value: m.width * 0.955, configurable: true });
    }
    return m;
  };
})();`;

/** A context whose pages measure text narrower than the DOM draws it at a large pixel ratio. */
export async function forceNarrowMeasure(context) {
  await context.addInitScript(FORCED_NARROW_MEASURE);
}
