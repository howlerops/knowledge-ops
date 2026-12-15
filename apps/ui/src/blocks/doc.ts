// How the text of a Vault document is read for editing (spec 0207): Markdown as it is, a table as CSV, a chart as the JSON
// object of its block. These are pure helpers; the screens and `state/docs.ts` use them.

import { parseCsv } from "../ui/prose";
import { checkBlock, toCsv } from "./model";
import type { ChartBlock, ChartKind, ColumnKind } from "./model";
import { readRefs } from "./sources";
import type { SourceRef } from "./sources";

export type EditKind = "markdown" | "table" | "chart" | "plain";

/** What an item is edited as: the document's kind, or what an uploaded text file is. Null for what cannot be edited as text. */
export function editKindOf(d: { kind?: string | null; mime: string; name: string }): EditKind | null {
  if (d.kind === "markdown" || d.kind === "table" || d.kind === "chart") return d.kind;
  const m = d.mime.toLowerCase().split(";")[0].trim();
  if (m === "text/markdown" || /\.(md|markdown)$/i.test(d.name)) return "markdown";
  if (m === "text/csv" || /\.csv$/i.test(d.name)) return "table";
  if (m.startsWith("text/")) return "plain";
  return null;
}

export const KIND_NAME: Record<EditKind, string> = { markdown: "Markdown", table: "Table", chart: "Chart", plain: "Text" };

/** The empty text of a new document of a kind. */
export function emptyText(kind: "markdown" | "table" | "chart"): string {
  if (kind === "markdown") return "# Untitled\n\n";
  if (kind === "table") return "Name,Value\n,\n";
  const block: ChartBlock = {
    v: 1,
    id: "b1",
    type: "chart",
    title: "Untitled chart",
    kind: "bar",
    x: { label: "Category", values: ["A", "B", "C"] },
    series: [{ name: "Series 1", values: [1, 2, 3], cite: [] }],
  };
  return JSON.stringify(block);
}

// --- Tables -------------------------------------------------------------------------------------------

/** A table's CSV as a grid (the first row is the header). Null when it is too big for the grid: the caller shows the text. */
export function gridFromCsv(text: string): string[][] | null {
  if (text.trim() === "") return [[""]];
  return parseCsv(text, ",");
}

export function csvFromGrid(grid: string[][]): string {
  return toCsv(grid);
}

/** Tab- or comma-separated text as copied from a spreadsheet, as a grid. */
export function gridFromPaste(text: string): string[][] {
  const t = text.replace(/\r\n?/g, "\n").replace(/\n+$/, "");
  if (t === "") return [];
  const tab = t.includes("\t");
  const rows = tab ? t.split("\n").map((l) => l.split("\t")) : (parseCsv(t, ",") ?? t.split("\n").map((l) => [l]));
  const width = Math.max(1, ...rows.map((r) => r.length));
  return rows.map((r) => (r.length < width ? [...r, ...Array<string>(width - r.length).fill("")] : r));
}

const NUM = /^-?\d{1,3}(,\d{3})*(\.\d+)?$|^-?\d+(\.\d+)?$/;

/** The type each column looks like, from its cells: number, money, percent, date or text. */
export function inferTypes(grid: string[][]): ColumnKind[] {
  const width = Math.max(0, ...grid.map((r) => r.length));
  const out: ColumnKind[] = [];
  for (let j = 0; j < width; j++) {
    const cells = grid.slice(1).map((r) => (r[j] ?? "").trim()).filter((c) => c !== "");
    if (cells.length === 0) out.push("text");
    else if (cells.every((c) => /^[$€£]\s?-?[\d,]+(\.\d+)?$/.test(c))) out.push("money");
    else if (cells.every((c) => /^-?[\d.]+\s?%$/.test(c))) out.push("percent");
    else if (cells.every((c) => NUM.test(c))) out.push("number");
    else if (cells.every((c) => /^\d{4}-\d{2}-\d{2}$/.test(c))) out.push("date");
    else out.push("text");
  }
  return out;
}

/** Whether a cell fits its column's type (an empty cell always does). */
export function fits(kind: ColumnKind, cell: string): boolean {
  const c = cell.trim();
  if (c === "") return true;
  switch (kind) {
    case "number":
      return NUM.test(c);
    case "money":
      return /^[$€£]?\s?-?[\d,]+(\.\d+)?$/.test(c);
    case "percent":
      return /^-?[\d.]+\s?%?$/.test(c);
    case "date":
      return /^\d{4}-\d{2}-\d{2}$/.test(c) && !Number.isNaN(Date.parse(c));
    default:
      return true;
  }
}

// --- Charts -------------------------------------------------------------------------------------------

/** A chart document as the editor holds it: fields and a grid (x values down, one column per series). */
export interface ChartDoc {
  id: string;
  kind: ChartKind;
  title: string;
  xLabel: string;
  /**
   * One name and unit per series; `cite` the answer's citation numbers the series rests on (spec 0212), and `edited` once
   * its data was changed by hand (it then rests on no source).
   */
  series: ChartDocSeries[];
  /** `rows[i] = [x, v1, v2, …]`, every value as the person typed it. */
  rows: string[][];
  /** What each cited number pointed to when the chart was saved from an answer (empty for a chart made by hand). */
  refs: SourceRef[];
}

export interface ChartDocSeries {
  name: string;
  unit: string;
  cite?: number[];
  edited?: boolean;
}

export function chartDocFromText(text: string): ChartDoc | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch (_) {
    return null;
  }
  const b = checkBlock("chart", value);
  if (b === null || b.type !== "chart") return null;
  const raw = value as { sources?: unknown; series?: { edited?: unknown }[] };
  const refs = readRefs(raw.sources);
  return {
    id: b.id || "b1",
    kind: b.kind,
    title: b.title ?? "",
    xLabel: b.x.label ?? "",
    series: b.series.map((s, k) => ({
      name: s.name,
      unit: s.unit ?? "",
      ...(s.cite.length > 0 ? { cite: s.cite } : {}),
      ...(raw.series?.[k]?.edited === true ? { edited: true } : {}),
    })),
    rows: b.x.values.map((x, i) => [x, ...b.series.map((s) => (s.values[i] === null || s.values[i] === undefined ? "" : String(s.values[i])))]),
    refs,
  };
}

/**
 * After an edit of a chart that came from an answer: a series whose values or unit changed, or every series when the
 * categories (the x values, their number) changed, rests on no source any more: its citations go and it is marked edited.
 * A series is followed by its name; a new one is edited from the start. A chart without sources is returned as it is.
 */
export function markChartEdits(before: ChartDoc, after: ChartDoc): ChartDoc {
  if (before.refs.length === 0 && !before.series.some((s) => (s.cite?.length ?? 0) > 0)) return after;
  const xs = (c: ChartDoc) => c.rows.map((r) => (r[0] ?? "").trim()).join("\u0000");
  const allEdited = xs(before) !== xs(after);
  const used = new Set<number>();
  const series = after.series.map((s, k) => {
    if (s.edited) return s;
    let j = before.series.findIndex((p, i) => !used.has(i) && p.name === s.name);
    if (j < 0 && before.series.length === after.series.length && !used.has(k)) j = k;
    if (j < 0) return { name: s.name, unit: s.unit, edited: true };
    used.add(j);
    const was = before.series[j];
    const col = (c: ChartDoc, i: number) => c.rows.map((r) => (r[i + 1] ?? "").trim()).join("\u0000");
    const changed = allEdited || col(before, j) !== col(after, k) || was.unit.trim() !== s.unit.trim();
    if (!changed) return { ...s, ...(was.cite ? { cite: was.cite } : {}), ...(was.edited ? { edited: true } : {}) };
    return { name: s.name, unit: s.unit, edited: true };
  });
  return { ...after, series };
}

/** The text of a chart document: its block, and when it came from an answer, the cites of untouched series and the sources list. */
export function chartDocText(c: ChartDoc, b: ChartBlock): string {
  if (c.refs.length === 0 && !c.series.some((s) => s.edited)) return chartText(b);
  const body = {
    ...b,
    series: b.series.map((s, k) => (c.series[k]?.edited ? { ...s, cite: [], edited: true } : s)),
    ...(c.refs.length > 0 ? { sources: c.refs } : {}),
  };
  return JSON.stringify(body);
}

/** The chart block the editor's state makes, or the sentence that says what is wrong with it. */
export function chartBlockOf(c: ChartDoc): { block: ChartBlock } | { error: string } {
  if (c.rows.length === 0) return { error: "The chart needs at least one row." };
  if (c.series.length === 0) return { error: "The chart needs at least one series." };
  const series = [];
  for (let k = 0; k < c.series.length; k++) {
    const values: (number | null)[] = [];
    for (const r of c.rows) {
      const raw = (r[k + 1] ?? "").trim().replace(/,/g, "");
      if (raw === "") values.push(null);
      else if (Number.isFinite(Number(raw))) values.push(Number(raw));
      else return { error: `"${r[k + 1]}" under ${c.series[k].name || `series ${k + 1}`} is not a number.` };
    }
    const cite = c.series[k].edited ? [] : (c.series[k].cite ?? []);
    series.push({ name: c.series[k].name, ...(c.series[k].unit.trim() ? { unit: c.series[k].unit.trim() } : {}), values, cite });
  }
  const block = {
    v: 1,
    id: c.id || "b1",
    type: "chart" as const,
    ...(c.title.trim() ? { title: c.title.trim() } : {}),
    kind: c.kind,
    x: { ...(c.xLabel.trim() ? { label: c.xLabel.trim() } : {}), values: c.rows.map((r) => r[0] ?? "") },
    series,
  };
  const checked = checkBlock("chart", block);
  if (checked === null || checked.type !== "chart") {
    return { error: c.kind === "pie" && c.series.length !== 1 ? "A pie shows exactly one series." : "A name or label is empty or too long, or has characters a chart cannot hold." };
  }
  return { block: checked };
}

/** The JSON text of a chart document. */
export function chartText(b: ChartBlock): string {
  return JSON.stringify(b);
}

/** A chart's data as the grid compare uses: the header, then the rows. */
export function chartGrid(c: ChartDoc): string[][] {
  return [[c.xLabel || "x", ...c.series.map((s) => (s.unit ? `${s.name} (${s.unit})` : s.name))], ...c.rows];
}
