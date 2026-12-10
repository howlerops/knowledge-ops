import { Text, View } from "nsh";
import { Bar, Grid, Plot, PlotAxis } from "nsh/base/plot";

export interface Day {
  /** "12-08": month and day, for the axis. */
  label: string;
  count: number;
}

/**
 * Counts timestamps per day over the last `days` days up to the newest one, oldest first. It reads only what a
 * list already returned (here the ledger's commits): the server has no usage series to ask for.
 */
export function perDay(times: string[], days: number): Day[] {
  const stamps = times.map((t) => Date.parse(t)).filter((t) => !Number.isNaN(t));
  if (stamps.length === 0) return [];
  const DAY = 86_400_000;
  const last = Math.floor(Math.max(...stamps) / DAY);
  const out: Day[] = [];
  for (let d = last - days + 1; d <= last; d++) {
    const iso = new Date(d * DAY).toISOString();
    out.push({ label: iso.slice(5, 10), count: 0 });
  }
  for (const t of stamps) {
    const i = Math.floor(t / DAY) - (last - days + 1);
    if (i >= 0 && i < days) out[i].count += 1;
  }
  return out;
}

/** A small column chart (nsh `Plot`): one bar per day, the busiest day marked in the label for screen readers. */
export function ActivityChart(props: { days: Day[]; title: string; noun: string }) {
  const total = () => props.days.reduce((n, d) => n + d.count, 0);
  const busiest = () => props.days.reduce((a, d) => (d.count > a.count ? d : a), props.days[0] ?? { label: "", count: 0 });
  const top = () => Math.max(1, Math.ceil(Math.max(0, ...props.days.map((d) => d.count)) / 4)) * 4;
  return (
    <View class="gap-3 rounded-(--radius-card) border border-glass-border bg-surface p-4" role="group" accessibilityLabel={props.title}>
      <View class="flex-row items-baseline justify-between gap-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{props.title}</Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ fontVariant: ["tabular-nums"] }}>
          {`${total()} ${props.noun}`}
        </Text>
      </View>
      <Plot
        data={props.days}
        xScale={{ type: "band", paddingInner: 0.3, paddingOuter: 0.1 }}
        yScale={{ type: "linear", domain: [0, top()] }}
        accessibilityLabel={`${props.title}: ${total()} ${props.noun}; the busiest day was ${busiest().label} with ${busiest().count}`}
        class="mb-6 ml-8 h-32"
      >
        <Grid y={[0, top() / 2, top()]} class="stroke-border" />
        <Bar value="count" class="fill-accent" cornerRadii={{ topLeft: 4, topRight: 4 }} />
        <PlotAxis placement="left" ticks={2} labelClass="pr-2 text-xs tabular-nums text-text-2" />
        <PlotAxis
          format={(i) => (i % 3 === 0 ? (props.days[i]?.label ?? "") : "")}
          labelClass="pt-2 text-xs text-text-2"
          lineClass="h-px bg-border"
        />
      </Plot>
    </View>
  );
}
