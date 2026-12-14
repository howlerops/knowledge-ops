import { Clipboard, computed, signal, Text, View, windowSize, Scroll } from "nsh";
import type { JSX } from "nsh";
import { Button as BaseButton, Menu, MenuItem } from "nsh/base";
import { blockTitle, cellText, chartToRows, citesOf, headerText, isNumeric, renderFallback } from "../blocks/model";
import type { Block, ChartBlock, FiguresBlock, StepsBlock, TableBlock, TableColumn, TableRow } from "../blocks/model";
import { FOCUS } from "./Button";
import { touchMin } from "../state/shell";
import { ChartDrawing } from "./Charts";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import { Segmented } from "./Tabs";
import { TC, PULSE } from "./motion";

// The blocks of an answer (spec 0207), drawn by the app in the glass look: a table, a chart, up to four figures, a list of
// steps. Each is a card with its title, its note, the citation chips of what it rests on (the same chips as in the text,
// which open the same evidence) and a menu: Copy (the Markdown fallback) and Save to the Vault. Nothing here reads HTML,
// follows a link or fetches anything: a block is data.

/** What a screen supplies: a citation chip for number `n`, and what the menu's second action does. */
export interface BlockHost {
  cite: (n: number) => JSX.Element;
  onSave?: (block: Block) => void;
  /** A document already made from this block, shown as a chip. */
  saved?: (block: Block) => JSX.Element | null;
}

const ICON: Record<Block["type"], IconName> = { table: "table", chart: "chart", figures: "spark", steps: "list" };

function Chips(props: { cite: number[]; host: BlockHost }) {
  return (
    <If when={props.cite.length > 0}>
      <View class="flex-row flex-wrap items-center" role="group" accessibilityLabel="Sources">
        <Each of={props.cite}>{(n) => props.host.cite(n())}</Each>
      </View>
    </If>
  );
}

/** The "⋯" menu of a block (and of an answer): Copy, Save to the Vault. */
export function BlockMenu(props: { label: string; onCopy: () => void; onSave?: () => void; copyLabel?: string }) {
  const trigger = (
    <View
      role="button"
      focusable
      accessibilityLabel={props.label}
      style={{ minWidth: touchMin(32), minHeight: touchMin(32) }}
      class={`h-8 w-8 items-center justify-center rounded-(--radius-control) ${TC()} hover:bg-surface-2 ${FOCUS}`}
    >
      <Icon name="dots" tone="text-2" />
    </View>
  );
  return (
    <Menu
      align="end"
      offset={8}
      trigger={trigger}
      popupClass="w-56 rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
    >
      <MenuItem
        onSelect={props.onCopy}
        class="h-11 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
      >
        <Icon name="copy" tone="text-2" />
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{props.copyLabel ?? "Copy"}</Text>
      </MenuItem>
      <If when={props.onSave}>
        {(save) => (
          <MenuItem
            onSelect={save()}
            class="h-11 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
          >
            <Icon name="folder" tone="text-2" />
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Save to the Vault</Text>
          </MenuItem>
        )}
      </If>
    </Menu>
  );
}

/** The frame every block shares: title and menu, the body, the note, the chips and the saved-as chip. */
function Frame(props: { block: Block; host: BlockHost; children: JSX.Element; chips?: boolean }) {
  const b = () => props.block;
  return (
    <View
      class="min-w-0 gap-3 rounded-(--radius-card) border border-border bg-surface p-4"
      role="group"
      accessibilityLabel={`${b().type}: ${blockTitle(b())}`}
    >
      <View class="flex-row items-center gap-2">
        <Icon name={ICON[b().type]} tone="text-2" />
        <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          {blockTitle(b())}
        </Text>
        <BlockMenu
          label={`${blockTitle(b())}: menu`}
          onCopy={() => void Clipboard.writeText(renderFallback(b()))}
          onSave={props.host.onSave ? () => props.host.onSave?.(b()) : undefined}
        />
      </View>
      {props.children}
      <If when={b().note}>{(n) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{n()}</Text>}</If>
      <If when={props.chips !== false && citesOf(b()).length > 0}>
        <Chips cite={citesOf(b())} host={props.host} />
      </If>
      {props.host.saved?.(b()) ?? null}
    </View>
  );
}

// --- Table -------------------------------------------------------------------------------------------

const ROW_H = 52;
const HEAD_H = 44;

/** Sort order of the rows: numbers by value, dates and text by text; empty cells last. */
export function sortRows(rows: TableRow[], col: TableColumn | null, dir: 1 | -1): TableRow[] {
  if (col === null) return rows;
  const val = (r: TableRow) => r.cells[col.key];
  const out = rows.map((r, i) => ({ r, i }));
  out.sort((a, b) => {
    const x = val(a.r);
    const y = val(b.r);
    const ex = x === null || x === undefined || x === "";
    const ey = y === null || y === undefined || y === "";
    if (ex || ey) return ex === ey ? a.i - b.i : ex ? 1 : -1;
    const c = typeof x === "number" && typeof y === "number" ? x - y : String(x).localeCompare(String(y), "en", { numeric: true });
    return c === 0 ? a.i - b.i : c * dir;
  });
  return out.map((o) => o.r);
}

function SortHead(props: { col: TableColumn; state: "none" | "asc" | "desc"; width: number; onPress: () => void; first?: boolean }) {
  const right = () => isNumeric(props.col);
  return (
    <BaseButton
      onPress={props.onPress}
      accessibilityLabel={`Sort by ${props.col.label}${props.state === "none" ? "" : props.state === "asc" ? ", ascending" : ", descending"}`}
      class={`flex-row items-center gap-1 px-3 ${right() ? "justify-end" : ""} ${TC()} hover:bg-surface-2 ${FOCUS}`}
      style={{ width: props.width, height: HEAD_H }}
    >
      <Text class="min-w-0 shrink text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-text-2" style={{ numberOfLines: 2 }}>
        {headerText(props.col)}
      </Text>
      <If when={props.state !== "none"}>
        <Icon name={props.state === "asc" ? "chevron-up" : "chevron-down"} tone="accent" />
      </If>
    </BaseButton>
  );
}

function Cell(props: { col: TableColumn; row: TableRow; width: number }) {
  const right = () => isNumeric(props.col);
  return (
    <View class={`justify-center px-3 ${right() ? "items-end" : ""}`} style={{ width: props.width, height: ROW_H }}>
      <Text
        class="text-(length:--fs-ui) leading-(--lh-ui) text-text"
        style={{ numberOfLines: 2, fontVariant: right() ? ["tabular-nums"] : undefined, textAlign: right() ? "right" : "left" }}
      >
        {cellText(props.col, props.row.cells[props.col.key])}
      </Text>
    </View>
  );
}

/** A table: tap a header to sort; on a narrow screen the first column stays and the rest scrolls sideways, inside its card. */
export function TableView(props: { block: TableBlock; host: BlockHost }) {
  const b = () => props.block;
  const sort = signal<{ key: string; dir: 1 | -1 } | null>(null);
  const first = () => b().columns[0];
  const rest = () => b().columns.slice(1);
  const colW = () => (windowSize().width < 700 ? 124 : 150);
  const firstW = () => (windowSize().width < 700 ? 116 : 160);
  const hasCites = () => b().rows.some((r) => r.cite.length > 0);
  const citeW = () => Math.max(72, Math.max(0, ...b().rows.map((r) => r.cite.length)) * 28 + 16);
  const rows = computed(() => {
    const s = sort();
    const col = s === null ? null : (b().columns.find((c) => c.key === s.key) ?? null);
    return sortRows(b().rows, col, s?.dir ?? 1);
  });
  const state = (c: TableColumn): "none" | "asc" | "desc" => (sort()?.key === c.key ? (sort()!.dir === 1 ? "asc" : "desc") : "none");
  // Ascending, then descending, then the order it came in.
  const press = (c: TableColumn) => {
    const s = sort();
    if (s === null || s.key !== c.key) sort.set({ key: c.key, dir: 1 });
    else if (s.dir === 1) sort.set({ key: c.key, dir: -1 });
    else sort.set(null);
  };
  return (
    <View class="min-w-0 flex-row overflow-hidden rounded-(--radius-control) border border-border" role="table" accessibilityLabel={`Table: ${blockTitle(b())}`}>
      <View class="flex-none border-r border-border bg-surface" style={{ width: firstW() }}>
        <View class="border-b border-border bg-surface-2">
          <SortHead col={first()} state={state(first())} width={firstW()} onPress={() => press(first())} first />
        </View>
        <Each of={rows()}>
          {(r, i) => (
            <View class={i() > 0 ? "border-t border-border" : ""} role="row">
              <Cell col={first()} row={r()} width={firstW()} />
            </View>
          )}
        </Each>
      </View>
      <Scroll horizontal scrollbar={false} class="min-w-0 flex-1" accessibilityLabel="More columns, scrolls sideways">
        <View>
          <View class="flex-row border-b border-border bg-surface-2">
            <Each of={rest()}>{(c) => <SortHead col={c()} state={state(c())} width={colW()} onPress={() => press(c())} />}</Each>
            <If when={hasCites()}>
              <View class="justify-center px-3" style={{ width: citeW(), height: HEAD_H }}>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-text-2">Sources</Text>
              </View>
            </If>
          </View>
          <Each of={rows()}>
            {(r, i) => (
              <View class={`flex-row ${i() > 0 ? "border-t border-border" : ""}`} role="row">
                <Each of={rest()}>{(c) => <Cell col={c()} row={r()} width={colW()} />}</Each>
                <If when={hasCites()}>
                  <View class="flex-row flex-wrap items-center px-2" style={{ width: citeW(), height: ROW_H }}>
                    <Each of={r().cite}>{(n) => props.host.cite(n())}</Each>
                  </View>
                </If>
              </View>
            )}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}

function TableBlockView(props: { block: TableBlock; host: BlockHost }) {
  return (
    <Frame block={props.block} host={props.host} chips={false}>
      <TableView block={props.block} host={props.host} />
    </Frame>
  );
}

// --- Chart -------------------------------------------------------------------------------------------

/** The same data as a table: x down, one column per series. Numbers are right-aligned. */
function chartAsTable(b: ChartBlock): TableBlock {
  const rows = chartToRows(b);
  const unit0 = b.series[0]?.unit;
  const columns: TableColumn[] = [
    { key: "x", label: b.x.label || "Category", kind: "text" },
    ...b.series.map((s, i) => ({ key: `s${i}`, label: s.name, kind: "number" as const, ...(s.unit ? { unit: s.unit } : {}) })),
  ];
  void unit0;
  void rows;
  return {
    v: 1,
    id: b.id,
    type: "table",
    title: b.title,
    columns,
    rows: b.x.values.map((x, i) => ({
      cells: Object.fromEntries([["x", x], ...b.series.map((s, k) => [`s${k}`, s.values[i] ?? null] as [string, number | null])]),
      cite: [],
    })),
  };
}

export function ChartBlockView(props: { block: ChartBlock; host: BlockHost }) {
  const view = signal<"chart" | "table">("chart");
  return (
    <Frame block={props.block} host={props.host}>
      <Segmented
        label="Show the chart or its table"
        items={[
          { id: "chart", label: "Chart" },
          { id: "table", label: "Table" },
        ]}
        value={view()}
        onChange={(v) => view.set(v === "table" ? "table" : "chart")}
      />
      <If when={view() === "chart"} else={<TableView block={chartAsTable(props.block)} host={props.host} />}>
        <ChartDrawing block={props.block} />
      </If>
    </Frame>
  );
}

// --- Figures and steps ---------------------------------------------------------------------------------

/** A change as a direction in words and a mark, so it is not told by colour alone. */
function changeMark(change: string): { mark: string; tone: string } {
  const t = change.trim();
  if (/^[-−–]/.test(t)) return { mark: "▼", tone: "text-danger" };
  if (/^\+/.test(t)) return { mark: "▲", tone: "text-ok" };
  return { mark: "", tone: "text-text-2" };
}

function FiguresView(props: { block: FiguresBlock; host: BlockHost }) {
  const b = () => props.block;
  const cols = () => (windowSize().width < 520 ? 2 : Math.min(4, b().items.length));
  return (
    <Frame block={b()} host={props.host} chips={false}>
      <View style={{ display: "grid", gap: 10, gridTemplateColumns: `repeat(${cols()}, minmax(0, 1fr))` }} role="list">
        <Each of={b().items}>
          {(f) => {
            const c = () => (f().change ? changeMark(f().change as string) : null);
            return (
              <View class="min-w-0 gap-1 rounded-(--radius-control) bg-surface-2 p-3" role="row" accessibilityLabel={`${f().label}: ${f().value}${f().unit ? ` ${f().unit}` : ""}`}>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{f().label}</Text>
                <View class="flex-row flex-wrap items-baseline gap-1">
                  <Text class="text-(length:--fs-title) leading-(--lh-title) font-semibold tracking-heading text-text" style={{ fontVariant: ["tabular-nums"] }}>
                    {f().value}
                  </Text>
                  <If when={f().unit && !f().value.includes(f().unit as string)}>
                    <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{f().unit ?? ""}</Text>
                  </If>
                </View>
                <If when={f().change}>
                  <Text class={`text-(length:--fs-meta) leading-(--lh-meta) font-medium ${c()?.tone ?? ""}`}>{`${c()?.mark ? `${c()?.mark} ` : ""}${f().change}`}</Text>
                </If>
                <Chips cite={f().cite} host={props.host} />
              </View>
            );
          }}
        </Each>
      </View>
    </Frame>
  );
}

function StepsView(props: { block: StepsBlock; host: BlockHost }) {
  return (
    <Frame block={props.block} host={props.host} chips={false}>
      <View class="gap-3" role="list">
        <Each of={props.block.items}>
          {(s, i) => (
            <View class="flex-row items-start gap-3" role="row">
              <View class="h-6 w-6 items-center justify-center rounded-full bg-accent-soft">
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-accent" style={{ fontVariant: ["tabular-nums"] }}>
                  {String(i() + 1)}
                </Text>
              </View>
              <View class="min-w-0 flex-1 gap-0.5">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{s().title}</Text>
                <If when={s().detail}>{(d) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{d()}</Text>}</If>
                <Chips cite={s().cite} host={props.host} />
              </View>
            </View>
          )}
        </Each>
      </View>
    </Frame>
  );
}

/** One block, drawn. */
export function BlockView(props: { block: Block; host: BlockHost }) {
  const b = () => props.block;
  return (
    <>
      <If when={b().type === "table"}>
        <TableBlockView block={b() as TableBlock} host={props.host} />
      </If>
      <If when={b().type === "chart"}>
        <ChartBlockView block={b() as ChartBlock} host={props.host} />
      </If>
      <If when={b().type === "figures"}>
        <FiguresView block={b() as FiguresBlock} host={props.host} />
      </If>
      <If when={b().type === "steps"}>
        <StepsView block={b() as StepsBlock} host={props.host} />
      </If>
    </>
  );
}

const PENDING_WORD: Record<Block["type"], string> = { table: "table", chart: "chart", figures: "figures", steps: "steps" };

/** A block that has not been closed yet: a quiet placeholder of its type, never what is being written. */
export function PendingBlock(props: { type: Block["type"] }) {
  return (
    <View
      class="min-h-24 flex-row items-center gap-3 rounded-(--radius-card) border border-dashed border-border bg-surface px-4 py-6"
      role="group"
      accessibilityLabel={`A ${PENDING_WORD[props.type]} is being written`}
    >
      <View class={`${PULSE()}`}>
        <Icon name={ICON[props.type]} tone="text-2" size={20} />
      </View>
      <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{`Writing a ${PENDING_WORD[props.type]}…`}</Text>
    </View>
  );
}
