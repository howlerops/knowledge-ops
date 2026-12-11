import { signal, Text, token, View, windowSize } from "nsh";
import type { JSX } from "nsh";
import { Area, Bar, Grid, Line, Pie, Plot, PlotAxis } from "nsh/base/plot";
import { seriesValue, short } from "../blocks/model";
import type { ChartBlock } from "../blocks/model";

// A chart drawn by the app with nsh's own `Plot` (spec 0207): bars, lines, areas and a pie. Nothing is fetched and no chart
// library is bundled; every mark, axis label and legend line is an nsh view, so text is measured and drawn by nsh and the
// spec 0203 fix applies to it.
//
// Series are told apart without colour: each has its own marker shape (circle, square, diamond, triangle ...) in the
// legend, bars have their own fill pattern (solid, stripes, dots, cross-hatch), lines their own dash, and the value of a
// point is read out (on touch or hover) with the series' name. The colours are the tokens `chart-1` to `chart-6` of the
// theme, each checked against the surface in both modes.

/** Marker, pattern and dash of the n-th series. */
export const MARKS = ["●", "■", "◆", "▲", "○", "□"] as const;
const DASH = ["", "7 4", "2 4", "9 3 2 3", "1 3", "12 4"];
const FILL = ["fill-chart-1", "fill-chart-2", "fill-chart-3", "fill-chart-4", "fill-chart-5", "fill-chart-6"];
const STROKE = ["stroke-chart-1", "stroke-chart-2", "stroke-chart-3", "stroke-chart-4", "stroke-chart-5", "stroke-chart-6"];
const TEXT = ["text-chart-1", "text-chart-2", "text-chart-3", "text-chart-4", "text-chart-5", "text-chart-6"];
const BG = ["bg-chart-1", "bg-chart-2", "bg-chart-3", "bg-chart-4", "bg-chart-5", "bg-chart-6"];
const SHAPE = ["rounded-full", "rounded-none", "rotate-45 rounded-none", "rounded-none", "rounded-full", "rounded-none"];

const colorOf = (i: number): string => {
  switch (i % 6) {
    case 0:
      return token("chart-1");
    case 1:
      return token("chart-2");
    case 2:
      return token("chart-3");
    case 3:
      return token("chart-4");
    case 4:
      return token("chart-5");
    default:
      return token("chart-6");
  }
};

/** A stripe, dot or hatch over the series' colour, so a bar is not told apart by colour alone. */
function pattern(i: number): string | undefined {
  const c = colorOf(i);
  switch (i % 6) {
    case 1:
      return `repeating-linear-gradient(45deg, ${c} 0 3px, transparent 3px 7px)`;
    case 2:
      return `radial-gradient(circle at 3px 3px, ${c} 1.6px, transparent 2px)`;
    case 3:
      return `repeating-linear-gradient(0deg, ${c} 0 2px, transparent 2px 6px), repeating-linear-gradient(90deg, ${c} 0 2px, transparent 2px 6px)`;
    case 4:
      return `repeating-linear-gradient(-45deg, ${c} 0 3px, transparent 3px 7px)`;
    case 5:
      return `repeating-linear-gradient(90deg, ${c} 0 3px, transparent 3px 8px)`;
    default:
      return undefined;
  }
}

/** The legend swatch of a series: its marker in its colour. */
export function Swatch(props: { index: number }) {
  return (
    <Text class={`w-4 text-center text-(length:--fs-meta) leading-(--lh-meta) ${TEXT[props.index % 6]}`} accessibilityElementsHidden>
      {MARKS[props.index % 6]}
    </Text>
  );
}

/** About `want` round tick values between `lo` and `hi`. */
export function niceTicks(lo: number, hi: number, want = 4): number[] {
  if (!(hi > lo)) return [lo];
  const raw = (hi - lo) / want;
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = ([1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => s >= raw) ?? raw) as number;
  const out: number[] = [];
  for (let v = Math.ceil(lo / step) * step; v <= hi + step * 1e-9; v += step) out.push(Math.round(v / step) * step);
  return out;
}

/** The value domain of a chart: from zero for bars and areas, and a little over the data. */
export function domainOf(block: ChartBlock): [number, number] {
  const all = block.series.flatMap((s) => s.values).filter((v): v is number => v !== null);
  if (all.length === 0) return [0, 1];
  let lo = Math.min(...all);
  let hi = Math.max(...all);
  if (block.kind === "bar" || block.kind === "area") {
    lo = Math.min(0, lo);
    hi = Math.max(0, hi);
    // Room past the longest bar for its value label, so the label stays inside the card.
    if (block.kind === "bar") {
      if (hi > 0) hi += (hi - lo) * 0.16;
      if (lo < 0) lo -= (hi - lo) * 0.05;
    }
  } else {
    const pad = (hi - lo) * 0.1 || Math.abs(hi) * 0.1 || 1;
    lo -= pad;
    hi += pad;
  }
  if (hi === lo) hi = lo + 1;
  const ticks = niceTicks(lo, hi, 4);
  const step = ticks.length > 1 ? ticks[1] - ticks[0] : hi - lo;
  const niceLo = Math.floor(lo / step) * step;
  const niceHi = Math.ceil(hi / step) * step;
  return [niceLo, niceHi];
}

const AXIS_W = 52;
const PLOT_H = 200;

const axisText = {
  fontSize: 11,
  lineHeight: 15,
  fontVariant: ["tabular-nums"] as ["tabular-nums"],
};

/** The readout line over the plot: the point under the finger or the pointer, with every series' value. */
function Readout(props: { block: ChartBlock; at: number | null }) {
  const b = () => props.block;
  const text = () => {
    const i = props.at;
    if (i === null || i < 0 || i >= b().x.values.length) return b().kind === "pie" ? "Touch a slice to read its value." : "Touch or hover a point to read its value.";
    if (b().kind === "pie") {
      const s = b().series[0];
      const total = s.values.reduce<number>((a, v) => a + (v ?? 0), 0);
      const v = s.values[i];
      return `${b().x.values[i]}: ${seriesValue(v, s.unit)}${v !== null && total > 0 ? ` (${Math.round((v / total) * 100)}%)` : ""}`;
    }
    return `${b().x.values[i]}: ${b().series.map((s) => `${s.name} ${seriesValue(s.values[i] ?? null, s.unit)}`).join(" · ")}`;
  };
  return (
    <Text
      class="min-h-[18px] text-(length:--fs-meta) leading-(--lh-meta) text-text-2"
      accessibilityLabel="Value under the pointer"
      style={{ fontVariant: ["tabular-nums"] }}
    >
      {text()}
    </Text>
  );
}

/** One row of the plot's data: the index, the x label and one field per series. */
type Row = Record<string, number | string | null>;

function rowsOf(b: ChartBlock): Row[] {
  return b.x.values.map((x, i) => {
    const r: Row = { x, i };
    b.series.forEach((s, k) => {
      r[`s${k}`] = s.values[i] ?? null;
    });
    return r;
  });
}

/** How many x labels fit under the plot: a label needs about 52 points. */
function labelStep(n: number, width: number): number {
  const fit = Math.max(2, Math.floor(width / 58));
  return Math.max(1, Math.ceil(n / fit));
}

/** The width the plot has, as near as the window says: a phone is the window less the page, the card and the axis. */
const roomWidth = (): number => Math.max(180, Math.min(windowSize().width - 96, 640) - AXIS_W);

function Cartesian(props: { block: ChartBlock; hover: (i: number | null) => void }) {
  const b = () => props.block;
  const rows = () => rowsOf(b());
  const domain = () => domainOf(b());
  const ticks = () => niceTicks(domain()[0], domain()[1], 4);
  const step = () => labelStep(b().x.values.length, roomWidth());
  const marks = (): number[] => b().x.values.map((_, i) => i).filter((i) => i % step() === 0);
  // Long category names and many categories read better as bars across, with the names at the left.
  const across = () => b().kind === "bar" && (b().x.values.length > 7 || b().x.values.some((x) => x.length > 9));
  const unit = () => b().series[0]?.unit;
  const label = (v: number) => (unit() === "%" ? `${short(v)}%` : seriesValue(v, unit()));
  const single = () => b().series.length === 1;
  return (
    <If
      when={!across()}
      else={
        <Plot
          data={rows()}
          xScale={{ type: "linear", domain: domain() }}
          yScale={{ type: "band", paddingInner: 0.28, paddingOuter: 0.1 }}
          accessibilityLabel={`${b().title ?? "Chart"}, bars`}
          onHoverChange={({ index }) => props.hover(index ?? null)}
          style={{ height: Math.max(120, b().x.values.length * (single() ? 30 : 22 * b().series.length + 8)), marginLeft: 96, marginBottom: 18 }}
        >
          <Grid x={ticks()} class="stroke-border" />
          <Each of={b().series}>
            {(s, k) => (
              <Bar
                value={`s${k()}`}
                cornerRadii={3}
                label={single() ? (d: Row) => (d[`s${k()}`] === null ? "" : label(d[`s${k()}`] as number)) : null}
                labelStyle={{ fontSize: 11, color: token("text-2"), fontVariant: ["tabular-nums"] }}
                class={FILL[k() % 6]}
                backgroundStyle={pattern(k()) ? { backgroundImage: pattern(k()) } : undefined}
              />
            )}
          </Each>
          <PlotAxis placement="left" format={(v) => b().x.values[v] ?? ""} labelStyle={{ ...axisText, width: 88, paddingRight: 8, textAlign: "right", color: token("text") }} />
          <PlotAxis tickValues={ticks()} format={(v) => short(v)} labelStyle={{ ...axisText, paddingTop: 4, color: token("text-2") }} />
        </Plot>
      }
    >
      <Plot
        data={rows()}
        xScale={b().kind === "bar" ? { type: "band", paddingInner: 0.3, paddingOuter: 0.15, maxBandWidth: 64, groupPadding: 0.1 } : { type: "point" }}
        yScale={{ type: "linear", domain: domain() }}
        accessibilityLabel={`${b().title ?? "Chart"}, ${b().kind}`}
        onHoverChange={({ index }) => props.hover(index ?? null)}
        crossLineClass="w-px h-full"
        crossLineStyle={{ backgroundColor: token("border") }}
        dotClass="size-2.5 rounded-full border-2 border-surface bg-text"
        style={{ height: PLOT_H, marginLeft: AXIS_W, marginRight: 8, marginBottom: 22 }}
      >
        <Grid y={ticks()} class="stroke-border" />
        <Each of={b().series}>
          {(s, k) =>
            b().kind === "bar" ? (
              <Bar
                value={`s${k()}`}
                cornerRadii={{ topLeft: 3, topRight: 3 }}
                class={FILL[k() % 6]}
                backgroundStyle={pattern(k()) ? { backgroundImage: pattern(k()) } : undefined}
                inactiveOpacity={0.55}
              />
            ) : b().kind === "area" ? (
              <>
                <Area
                  y1={`s${k()}`}
                  curve="linear"
                  class={`${FILL[k() % 6]} opacity-25`}
                  hoverDotClass="hidden"
                />
                <Line y={`s${k()}`} curve="linear" dot class={STROKE[k() % 6]} dotClass={`size-2 border-0 ${BG[k() % 6]} ${SHAPE[k() % 6]}`} style={{ strokeWidth: 2, strokeDasharray: DASH[k() % 6] || undefined }} />
              </>
            ) : (
              <Line y={`s${k()}`} curve="linear" dot class={STROKE[k() % 6]} dotClass={`size-2.5 border-0 ${BG[k() % 6]} ${SHAPE[k() % 6]}`} style={{ strokeWidth: 2, strokeDasharray: DASH[k() % 6] || undefined }} />
            )
          }
        </Each>
        <PlotAxis placement="left" tickValues={ticks()} format={(v) => short(v)} labelStyle={{ ...axisText, width: AXIS_W - 6, paddingRight: 6, textAlign: "right", color: token("text-2") }} />
        <PlotAxis tickValues={marks()} format={(v) => b().x.values[v] ?? ""} labelStyle={{ ...axisText, paddingTop: 6, color: token("text-2") }} />
      </Plot>
    </If>
  );
}

const SLICE = [
  "fill-chart-1 stroke-surface stroke-2",
  "fill-chart-2 stroke-surface stroke-2",
  "fill-chart-3 stroke-surface stroke-2",
  "fill-chart-4 stroke-surface stroke-2",
  "fill-chart-5 stroke-surface stroke-2",
  "fill-chart-6 stroke-surface stroke-2",
];

function PieChart(props: { block: ChartBlock; hover: (i: number | null) => void }) {
  const b = () => props.block;
  const s = () => b().series[0];
  const total = () => s().values.reduce<number>((a, v) => a + (v ?? 0), 0);
  const rows = () => b().x.values.map((x, i) => ({ x, i, value: Math.max(0, s().values[i] ?? 0) }));
  const RING = 176;
  const RIM = RING / 2 - 14;
  return (
    <View class="items-center">
      <Plot
        data={rows()}
        accessibilityLabel={`${b().title ?? "Chart"}, pie`}
        onHoverChange={({ index }) => props.hover(index ?? null)}
        style={{ width: RING, height: RING }}
        colorScale={{ type: "ordinal", range: [0, 1, 2, 3, 4, 5].map(colorOf) }}
      >
        <Pie
          value="value"
          innerRadius={RIM * 0.5}
          outerRadius={RIM}
          padAngle={2 / RIM}
          hoverLift={5}
          hoverDim={0.5}
          sliceClass={(_: unknown, i: number) => SLICE[i % 6]}
          label={(d: { i: number; value: number }) => (total() > 0 && d.value / total() >= 0.04 ? `${d.i + 1}` : "")}
          labelGap={8}
          labelStyle={{ fontSize: 11, fontWeight: "600", color: token("text") }}
        />
      </Plot>
    </View>
  );
}

/** The legend of a chart: one line per series (or per slice) with its marker, its name and, for a pie, its value and share. */
export function Legend(props: { block: ChartBlock }): JSX.Element {
  const b = () => props.block;
  const pie = () => b().kind === "pie";
  const total = () => b().series[0].values.reduce<number>((a, v) => a + (v ?? 0), 0);
  return (
    <View class="gap-1" role="list" accessibilityLabel="Legend">
      <If
        when={!pie()}
        else={
          <Each of={b().x.values}>
            {(x, i) => {
              const v = () => b().series[0].values[i()] ?? null;
              return (
                <View class="flex-row items-center gap-2" role="row">
                  <Text class={`w-10 flex-none text-(length:--fs-meta) leading-(--lh-meta) font-semibold ${TEXT[i() % 6]}`}>{`${i() + 1} ${MARKS[i() % 6]}`}</Text>
                  <Text class="min-w-0 flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text">{x()}</Text>
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ fontVariant: ["tabular-nums"] }}>
                    {`${seriesValue(v(), b().series[0].unit)}${v() !== null && total() > 0 && b().series[0].unit !== "%" ? ` · ${Math.round(((v() as number) / total()) * 100)}%` : ""}`}
                  </Text>
                </View>
              );
            }}
          </Each>
        }
      >
        <View class="flex-row flex-wrap items-center gap-x-4 gap-y-1">
          <Each of={b().series}>
            {(s, i) => (
              <View class="min-w-0 flex-row items-center gap-1" role="row">
                <Swatch index={i()} />
                <Text class="min-w-0 text-(length:--fs-meta) leading-(--lh-meta) text-text">{`${s().name}${s().unit ? ` (${s().unit})` : ""}`}</Text>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

/** The drawn chart of a block: the plot, its readout, and its legend. The axis labels carry the x label and the unit. */
export function ChartDrawing(props: { block: ChartBlock }) {
  const hover = signal<number | null>(null);
  const b = () => props.block;
  const yLabel = () => {
    const units = [...new Set(b().series.map((s) => s.unit).filter((u): u is string => !!u))];
    return units.length > 0 ? `Values in ${units.join(", ")}` : "";
  };
  return (
    <View class="gap-2" role="group" accessibilityLabel={`Chart: ${b().title ?? b().kind}`}>
      <Readout block={b()} at={hover()} />
      <If when={b().kind !== "pie" && yLabel() !== ""}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{yLabel()}</Text>
      </If>
      <If when={b().kind === "pie"} else={<Cartesian block={b()} hover={(i) => hover.set(i)} />}>
        <PieChart block={b()} hover={(i) => hover.set(i)} />
      </If>
      <If when={b().kind !== "pie" && !!b().x.label}>
        <Text class="text-center text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{b().x.label ?? ""}</Text>
      </If>
      <Legend block={b()} />
    </View>
  );
}
