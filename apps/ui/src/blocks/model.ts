// Answer blocks (spec 0206 wire format, spec 0207): an answer is Markdown with `ko:<type>` fenced code blocks, each holding one
// JSON object. This module mirrors `crates/answer/src/blocks.rs` for what the app needs: split the text into Markdown and
// blocks (`parseBlocks`, as `parse_blocks`), check a block the way the server does (`validateBlock`: shape, counts, plain
// strings), and write a block as the Markdown the server writes for a surface that cannot draw it (`renderFallback`, as
// `render_fallback`). The server enforces and sanitises; the app only never draws what it cannot trust: a fence that does not
// parse or does not validate shows nothing at all (never as code, never as raw JSON), and a fence still being written
// (no closing line yet) shows a quiet placeholder of its type.

export type ColumnKind = "text" | "number" | "money" | "percent" | "date";
export type CellValue = string | number | null;
export type ChartKind = "bar" | "line" | "area" | "pie";

export interface TableColumn {
  key: string;
  label: string;
  kind: ColumnKind;
  unit?: string;
}
export interface TableRow {
  cells: Record<string, CellValue | undefined>;
  cite: number[];
}
export interface TableBlock {
  v: number;
  id: string;
  type: "table";
  title?: string;
  note?: string;
  columns: TableColumn[];
  rows: TableRow[];
}
export interface ChartSeries {
  name: string;
  unit?: string;
  values: (number | null)[];
  cite: number[];
}
export interface ChartBlock {
  v: number;
  id: string;
  type: "chart";
  title?: string;
  note?: string;
  kind: ChartKind;
  x: { label?: string; values: string[] };
  series: ChartSeries[];
}
export interface Figure {
  label: string;
  value: string;
  unit?: string;
  change?: string;
  cite: number[];
}
export interface FiguresBlock {
  v: number;
  id: string;
  type: "figures";
  title?: string;
  note?: string;
  items: Figure[];
}
export interface BlockStep {
  title: string;
  detail?: string;
  cite: number[];
}
export interface StepsBlock {
  v: number;
  id: string;
  type: "steps";
  title?: string;
  note?: string;
  items: BlockStep[];
}
export type Block = TableBlock | ChartBlock | FiguresBlock | StepsBlock;
export type BlockType = Block["type"];

/** The limits of `blocks.rs`. */
export const LIMITS = {
  bodyBytes: 65_536,
  blocks: 2,
  columns: 8,
  rows: 50,
  series: 6,
  xValues: 60,
  figures: 4,
  minSteps: 2,
  steps: 12,
  cite: 12,
  title: 120,
  note: 240,
  label: 60,
  cell: 120,
  unit: 24,
  detail: 240,
  value: 40,
  key: 32,
} as const;

/** A piece of an answer: Markdown as written, a valid block, or a block still being written (its type is known). */
export type Segment =
  | { kind: "markdown"; text: string }
  | { kind: "block"; block: Block }
  | { kind: "pending"; type: BlockType }
  /** A `ko:` fence that is not a valid block: shown as nothing. */
  | { kind: "hidden" };

// --- Fences ---------------------------------------------------------------------------------------------

function fenceOpen(line: string): { ticks: number; info: string } | null {
  const t = line.replace(/[\r\n]+$/, "");
  const indent = t.length - t.replace(/^ +/, "").length;
  if (indent > 3) return null;
  const rest = t.slice(indent);
  let ticks = 0;
  while (rest[ticks] === "`") ticks += 1;
  if (ticks < 3) return null;
  const info = rest.slice(ticks).trim();
  if (info.includes("`")) return null;
  return { ticks, info };
}

function fenceClose(line: string, ticks: number): boolean {
  const t = line.trim();
  return t.length >= ticks && /^`+$/.test(t);
}

type Raw = { md: string } | { fence: string; body: string; closed: boolean };

function splitLines(text: string): string[] {
  const out: string[] = [];
  let at = 0;
  while (at < text.length) {
    const nl = text.indexOf("\n", at);
    const end = nl < 0 ? text.length : nl + 1;
    out.push(text.slice(at, end));
    at = end;
  }
  return out;
}

function splitFences(text: string): Raw[] {
  const out: Raw[] = [];
  let md = "";
  const lines = splitLines(text);
  let i = 0;
  while (i < lines.length) {
    const open = fenceOpen(lines[i]);
    if (open === null) {
      md += lines[i];
      i += 1;
      continue;
    }
    const start = i;
    i += 1;
    let closed = false;
    while (i < lines.length) {
      const done = fenceClose(lines[i], open.ticks);
      i += 1;
      if (done) {
        closed = true;
        break;
      }
    }
    if (open.info.startsWith("ko:")) {
      if (md !== "") {
        out.push({ md });
        md = "";
      }
      const bodyEnd = closed ? i - 1 : i;
      out.push({ fence: open.info.slice(3).trim(), body: lines.slice(start + 1, bodyEnd).join(""), closed });
    } else {
      md += lines.slice(start, i).join("");
    }
  }
  if (md !== "") out.push({ md });
  return out;
}

const TYPES: BlockType[] = ["table", "chart", "figures", "steps"];
const isType = (s: string): s is BlockType => (TYPES as string[]).includes(s);

/** Splits an answer into Markdown and blocks, as `parse_blocks`: what is not a valid block is `hidden`, or `pending` while it is open. */
export function parseBlocks(text: string): Segment[] {
  if (!text.includes("ko:")) return [{ kind: "markdown", text }];
  const out: Segment[] = [];
  for (const raw of splitFences(text)) {
    if ("md" in raw) {
      out.push({ kind: "markdown", text: raw.md });
      continue;
    }
    if (!raw.closed) {
      // The answer is still arriving, or the fence was never closed: a placeholder of its type, never the JSON.
      out.push(isType(raw.fence) ? { kind: "pending", type: raw.fence } : { kind: "hidden" });
      continue;
    }
    const block = loadBlock(raw.fence, raw.body);
    out.push(block === null ? { kind: "hidden" } : { kind: "block", block });
  }
  return out;
}

/** The blocks of an answer, in order. */
export function blocksOf(text: string): Block[] {
  return parseBlocks(text).flatMap((s) => (s.kind === "block" ? [s.block] : []));
}

/** The Markdown of an answer with each valid block written as its fallback and each invalid or open fence dropped. */
export function answerAsMarkdown(text: string): string {
  const parts: string[] = [];
  for (const s of parseBlocks(text)) {
    if (s.kind === "markdown") parts.push(s.text.trim());
    else if (s.kind === "block") parts.push(renderFallback(s.block));
  }
  return parts.filter((p) => p !== "").join("\n\n") + "\n";
}

// --- Reading and checking a block ---------------------------------------------------------------------------

const strip = (s: string): string => s.replace(/\s*\[A?\d+(?:\s*,\s*A?\d+)*\]/g, "");

/** A string a block may hold: one line, no HTML, no link, no code fence. Mirrors `unsafe_reason` closely enough to never draw what the server refuses. */
function plain(s: unknown, max: number, required: boolean): string | null {
  if (typeof s !== "string") return null;
  if (required && s.trim() === "") return null;
  if ([...s].length > max) return null;
  if (/[\n\r]/.test(s) || /`{3}/.test(s)) return null;
  if (/<[a-zA-Z/!?]/.test(s)) return null;
  if (/(^|[^a-z0-9])(https?:|javascript:|data:|file:|mailto:|www\.)/i.test(s) || /\]\(/.test(s)) return null;
  return s;
}

function optPlain(s: unknown, max: number): string | undefined | null {
  if (s === undefined || s === null) return undefined;
  return plain(s, max, false);
}

function cites(c: unknown): number[] | null {
  if (c === undefined || c === null) return [];
  if (!Array.isArray(c) || c.length > LIMITS.cite) return null;
  if (!c.every((n) => Number.isInteger(n) && n >= 1)) return null;
  return c as number[];
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const validKey = (k: unknown): k is string => typeof k === "string" && k.length > 0 && k.length <= LIMITS.key && /^[A-Za-z0-9_-]+$/.test(k);

/** Reads one fence body into a block, or null when it is not a block the server would keep. */
export function loadBlock(kind: string, body: string): Block | null {
  if (!isType(kind) || body.length > LIMITS.bodyBytes) return null;
  let value: unknown;
  try {
    value = JSON.parse(body);
  } catch (_) {
    return null;
  }
  return checkBlock(kind, value);
}

/** Checks a parsed object as a block of `kind` (or of its own `type` when `kind` is null). Null when anything is wrong. */
export function checkBlock(kind: string | null, value: unknown): Block | null {
  if (!isRecord(value)) return null;
  const type = typeof value.type === "string" ? value.type : kind;
  if (type === null || !isType(type) || (kind !== null && type !== kind)) return null;
  if (value.v !== 1) return null;
  const id = typeof value.id === "string" ? value.id : "";
  if (id.length > LIMITS.key) return null;
  const title = optPlain(value.title, LIMITS.title);
  const note = optPlain(value.note, LIMITS.note);
  if (title === null || note === null) return null;
  const head = { v: 1, id, ...(title !== undefined ? { title } : {}), ...(note !== undefined ? { note } : {}) };
  switch (type) {
    case "table":
      return checkTable(value, head);
    case "chart":
      return checkChart(value, head);
    case "figures":
      return checkFigures(value, head);
    case "steps":
      return checkSteps(value, head);
  }
}

type Head = { v: number; id: string; title?: string; note?: string };

const KINDS: ColumnKind[] = ["text", "number", "money", "percent", "date"];

function checkTable(o: Record<string, unknown>, head: Head): TableBlock | null {
  if (!Array.isArray(o.columns) || !Array.isArray(o.rows)) return null;
  if (o.columns.length < 1 || o.columns.length > LIMITS.columns || o.rows.length < 1 || o.rows.length > LIMITS.rows) return null;
  const columns: TableColumn[] = [];
  const keys = new Set<string>();
  for (const c of o.columns) {
    if (!isRecord(c) || !validKey(c.key) || keys.has(c.key)) return null;
    const label = plain(c.label, LIMITS.label, true);
    const unit = optPlain(c.unit, LIMITS.unit);
    if (label === null || unit === null || !KINDS.includes(c.kind as ColumnKind)) return null;
    keys.add(c.key);
    columns.push({ key: c.key, label, kind: c.kind as ColumnKind, ...(unit !== undefined ? { unit } : {}) });
  }
  const rows: TableRow[] = [];
  for (const r of o.rows) {
    if (!isRecord(r) || !isRecord(r.cells)) return null;
    const cite = cites(r.cite);
    if (cite === null) return null;
    const cells: Record<string, CellValue> = {};
    for (const [k, v] of Object.entries(r.cells)) {
      if (!keys.has(k)) return null;
      if (v === null || v === undefined) cells[k] = null;
      else if (typeof v === "number" && Number.isFinite(v)) cells[k] = v;
      else {
        const s = plain(v, LIMITS.cell, false);
        if (s === null) return null;
        cells[k] = s;
      }
    }
    rows.push({ cells, cite });
  }
  return { ...head, type: "table", columns, rows };
}

function checkChart(o: Record<string, unknown>, head: Head): ChartBlock | null {
  if (!["bar", "line", "area", "pie"].includes(o.kind as string)) return null;
  if (!isRecord(o.x) || !Array.isArray(o.x.values) || !Array.isArray(o.series)) return null;
  const xl = optPlain(o.x.label, LIMITS.label);
  if (xl === null) return null;
  if (o.x.values.length < 1 || o.x.values.length > LIMITS.xValues) return null;
  const xs: string[] = [];
  for (const x of o.x.values) {
    // The server also reads a number as its text.
    const s = plain(typeof x === "number" ? String(x) : x, LIMITS.label, true);
    if (s === null) return null;
    xs.push(s);
  }
  if (o.series.length < 1 || o.series.length > LIMITS.series) return null;
  if (o.kind === "pie" && o.series.length !== 1) return null;
  const series: ChartSeries[] = [];
  for (const s of o.series) {
    if (!isRecord(s) || !Array.isArray(s.values) || s.values.length !== xs.length) return null;
    const name = plain(s.name, LIMITS.label, true);
    const unit = optPlain(s.unit, LIMITS.unit);
    const cite = cites(s.cite);
    if (name === null || unit === null || cite === null) return null;
    const values: (number | null)[] = [];
    for (const v of s.values) {
      if (v === null) values.push(null);
      else if (typeof v === "number" && Number.isFinite(v)) values.push(v);
      else return null;
    }
    series.push({ name, ...(unit !== undefined ? { unit } : {}), values, cite });
  }
  return { ...head, type: "chart", kind: o.kind as ChartKind, x: { ...(xl !== undefined ? { label: xl } : {}), values: xs }, series };
}

function checkFigures(o: Record<string, unknown>, head: Head): FiguresBlock | null {
  if (!Array.isArray(o.items) || o.items.length < 1 || o.items.length > LIMITS.figures) return null;
  const items: Figure[] = [];
  for (const i of o.items) {
    if (!isRecord(i)) return null;
    const label = plain(i.label, LIMITS.label, true);
    const value = plain(typeof i.value === "number" ? String(i.value) : i.value, LIMITS.value, true);
    const unit = optPlain(i.unit, LIMITS.unit);
    const change = optPlain(i.change, LIMITS.value);
    const cite = cites(i.cite);
    if (label === null || value === null || unit === null || change === null || cite === null) return null;
    items.push({ label, value, ...(unit !== undefined ? { unit } : {}), ...(change !== undefined ? { change } : {}), cite });
  }
  return { ...head, type: "figures", items };
}

function checkSteps(o: Record<string, unknown>, head: Head): StepsBlock | null {
  if (!Array.isArray(o.items) || o.items.length < LIMITS.minSteps || o.items.length > LIMITS.steps) return null;
  const items: BlockStep[] = [];
  for (const i of o.items) {
    if (!isRecord(i)) return null;
    const title = plain(i.title, LIMITS.title, true);
    const detail = optPlain(i.detail, LIMITS.detail);
    const cite = cites(i.cite);
    if (title === null || detail === null || cite === null) return null;
    items.push({ title, ...(detail !== undefined ? { detail } : {}), cite });
  }
  return { ...head, type: "steps", items };
}

/** `ko:chart` JSON for a block, as the server writes it into an answer (and as a chart document holds it, without the fence). */
export function blockJson(block: Block): string {
  return JSON.stringify(block);
}

// --- Numbers and cells, as shown --------------------------------------------------------------------------

/** A number as the fallback writes it: whole numbers without a decimal point. */
export function fmtNum(n: number): string {
  return Number.isInteger(n) && Math.abs(n) < 1e15 ? String(n) : String(n);
}

/** A number for a person: thousands separators, at most two decimals. */
export function group(n: number, maxDecimals = 2): string {
  if (!Number.isFinite(n)) return "";
  const fixed = Math.abs(n).toFixed(maxDecimals).replace(/\.?0+$/, "");
  const [whole, frac] = fixed.split(".");
  const spaced = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  return `${n < 0 ? "-" : ""}${spaced}${frac ? `.${frac}` : ""}`;
}

const SYMBOL: Record<string, string> = { USD: "$", $: "$", EUR: "€", "€": "€", GBP: "£", "£": "£" };

/** Money with its unit: `$2,100`, `€1,200`, or `2,100 CAD`. */
export function money(n: number, unit?: string): string {
  const u = (unit ?? "").trim();
  const g = group(n);
  const symbol = SYMBOL[u.split("/")[0].trim()];
  if (symbol) return `${n < 0 ? "-" : ""}${symbol}${g.replace(/^-/, "")}`;
  return u === "" ? g : `${g} ${u}`;
}

/** A cell as a person reads it: money and percent carry their unit, numbers are grouped, empty is a dash. */
export function cellText(col: TableColumn, v: CellValue | undefined): string {
  if (v === null || v === undefined || v === "") return "–";
  if (typeof v === "string") return v;
  switch (col.kind) {
    case "money":
      return money(v, col.unit);
    case "percent":
      return `${group(v)}%`;
    default:
      return group(v);
  }
}

/** The header of a column: its label, and its unit when it is a plain number (money shows its unit in each cell). */
export function headerText(col: TableColumn): string {
  const u = col.kind === "number" && col.unit ? ` (${col.unit})` : col.kind === "money" && col.unit && !SYMBOL[col.unit.split("/")[0].trim()] ? "" : "";
  return `${col.label}${u}`;
}

export const isNumeric = (col: TableColumn): boolean => col.kind === "number" || col.kind === "money" || col.kind === "percent";

/** A value for the axis or the tooltip of a chart: a short number. */
export function short(n: number): string {
  const a = Math.abs(n);
  if (a >= 1e9) return `${group(n / 1e9, 1)}B`;
  if (a >= 1e6) return `${group(n / 1e6, 1)}M`;
  if (a >= 1e4) return `${group(n / 1e3, 1)}K`;
  return group(n, a < 10 ? 2 : 1);
}

/** A series value with its unit: `$9.8M`, `42 people`, `3.5 %`. */
export function seriesValue(n: number | null, unit?: string): string {
  if (n === null) return "–";
  const u = (unit ?? "").trim();
  const symbol = SYMBOL[u];
  if (symbol) return `${n < 0 ? "-" : ""}${symbol}${short(Math.abs(n))}`;
  if (u === "%" || u === "percent") return `${group(n)}%`;
  return u === "" ? short(n) : `${short(n)} ${u}`;
}

// --- The fallback Markdown (as `render_fallback`) --------------------------------------------------------------

function clean(s: string): string {
  return strip(s).split(/\s+/).filter(Boolean).join(" ").replace(/[*`]/g, "");
}
const cellMd = (s: string): string => clean(s).replace(/\|/g, "\\|");
const marks = (c: number[]): string => (c.length === 0 ? "" : ` [${c.join(", ")}]`);

function mdMoney(n: number, unit?: string): string {
  const u = (unit ?? "").trim();
  if (u === "USD" || u === "$") return `$${fmtNum(n)}`;
  if (u === "EUR" || u === "€") return `€${fmtNum(n)}`;
  if (u === "GBP" || u === "£") return `£${fmtNum(n)}`;
  return u !== "" ? `${fmtNum(n)} ${clean(u)}` : fmtNum(n);
}

function mdCell(col: TableColumn, v: CellValue | undefined): string {
  if (v === null || v === undefined) return "-";
  if (typeof v === "string") return cellMd(v);
  if (col.kind === "money") return mdMoney(v, col.unit);
  if (col.kind === "percent") return `${fmtNum(v)}%`;
  return fmtNum(v);
}

function mdHeader(label: string, unit?: string): string {
  const u = unit ? clean(unit) : "";
  return u !== "" ? `${cellMd(label)} (${u})` : cellMd(label);
}

function mdTable(header: string[], rows: string[][]): string {
  const lines = [`| ${header.join(" | ")} |`, `|${"---|".repeat(header.length)}`, ...rows.map((r) => `| ${r.join(" | ")} |`)];
  return lines.join("\n");
}

/** The same content as plain Markdown: a table or a list, with the `[n]` marks of the cites. Empty when the block has nothing to show. */
export function renderFallback(block: Block): string {
  let body = "";
  switch (block.type) {
    case "table": {
      if (block.columns.length === 0 || block.rows.length === 0) return "";
      const header = block.columns.map((c) => mdHeader(c.label, c.kind === "number" ? c.unit : undefined));
      const rows = block.rows.map((r) => {
        const cells = block.columns.map((c) => mdCell(c, r.cells[c.key]));
        cells[cells.length - 1] += marks(r.cite);
        return cells;
      });
      body = mdTable(header, rows);
      break;
    }
    case "chart": {
      if (block.series.length === 0 || block.x.values.length === 0) return "";
      const header = [cellMd(block.x.label ?? ""), ...block.series.map((s) => `${mdHeader(s.name, s.unit)}${marks(s.cite)}`)];
      const rows = block.x.values.map((x, i) => [cellMd(x), ...block.series.map((s) => (s.values[i] === null || s.values[i] === undefined ? "-" : fmtNum(s.values[i] as number)))]);
      body = mdTable(header, rows);
      break;
    }
    case "figures":
      body = block.items
        .map((i) => {
          let value = clean(i.value);
          const u = i.unit ? clean(i.unit) : "";
          if (u !== "" && !value.includes(u)) value = `${value} ${u}`;
          const c = i.change ? clean(i.change) : "";
          if (c !== "") value = `${value} (${c})`;
          return `- **${clean(i.label)}**: ${value}${marks(i.cite)}`;
        })
        .join("\n");
      break;
    case "steps":
      body = block.items
        .map((i, n) => {
          const d = i.detail ? clean(i.detail) : "";
          return `${n + 1}. **${clean(i.title)}**${d !== "" ? `: ${d}` : ""}${marks(i.cite)}`;
        })
        .join("\n");
      break;
  }
  if (body === "") return body;
  const note = block.note ? clean(block.note) : "";
  return note !== "" ? `${body}\n\n${note}` : body;
}

/** The title of a block, or a plain name for its type. */
export function blockTitle(b: Block): string {
  if (b.title && b.title.trim() !== "") return b.title;
  return { table: "Table", chart: "Chart", figures: "Figures", steps: "Steps" }[b.type];
}

export const TYPE_NAME: Record<BlockType, string> = { table: "table", chart: "chart", figures: "figures", steps: "steps" };

/** Every citation number a block carries, in order and without repeats. */
export function citesOf(b: Block): number[] {
  const all: number[] = [];
  const add = (c: number[]) => {
    for (const n of c) if (!all.includes(n)) all.push(n);
  };
  if (b.type === "table") b.rows.forEach((r) => add(r.cite));
  else if (b.type === "chart") b.series.forEach((s) => add(s.cite));
  else b.items.forEach((i) => add(i.cite));
  return all;
}

// --- CSV for table documents ------------------------------------------------------------------------------

export function csvCell(s: string): string {
  return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

export function toCsv(rows: string[][]): string {
  return rows.map((r) => r.map(csvCell).join(",")).join("\n") + "\n";
}

/** A table block as CSV: the labels (with the unit of a number column) as the header, then the cells as numbers or text. */
export function tableToCsv(b: TableBlock): string {
  const head = b.columns.map((c) => (c.unit && c.kind !== "text" ? `${c.label} (${c.unit})` : c.label));
  const rows = b.rows.map((r) =>
    b.columns.map((c) => {
      const v = r.cells[c.key];
      return v === null || v === undefined ? "" : String(v);
    }),
  );
  return toCsv([head, ...rows]);
}

/** A chart block as CSV, the way the table view of the chart shows it: x values down, one column per series. */
export function chartToRows(b: ChartBlock): string[][] {
  const head = [b.x.label ?? "", ...b.series.map((s) => (s.unit ? `${s.name} (${s.unit})` : s.name))];
  const rows = b.x.values.map((x, i) => [x, ...b.series.map((s) => (s.values[i] === null || s.values[i] === undefined ? "" : String(s.values[i])))]);
  return [head, ...rows];
}

/** A block as the Markdown text of a document: its fallback. */
export function blockMarkdown(b: Block): string {
  const t = b.title && b.title.trim() !== "" ? `## ${clean(b.title)}\n\n` : "";
  return `${t}${renderFallback(b)}\n`;
}
