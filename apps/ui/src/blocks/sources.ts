// What a saved document keeps of the evidence it was made from (spec 0212, item 3). An answer's citation numbers (`[1]`, a
// block's `cite: [1, 2]`) only mean something next to that answer's citations, so a document made from an answer carries
// what each number pointed to:
//   - a chart: its `cite` arrays and a `sources` list, one entry per cited number (the claim and the underlying source ids
//     the citation points to, and its label: the statement as the answer showed it, its kind and probability), so the
//     document view draws the same chips and opens the same evidence in a later session;
//   - a table: a trailing "Sources" column holding the labels of each row's citations;
//   - Markdown: a "Sources" list at the end with the labels the `[n]` marks refer to.
// Editing the data keeps the sources of untouched rows and series and marks edited ones as "edited, not from a source".
// Pure helpers: the screens and `state/docs.ts` use them.

import type { Citation } from "../api";
import { blockMarkdown, citesOf, tableToCsv, toCsv } from "./model";
import type { Block, ChartBlock, TableBlock } from "./model";
import { parseCsv } from "../ui/prose";

/** One cited number of a saved document, and what it pointed to. */
export interface SourceRef {
  n: number;
  /** The claim the answer's citation points to. */
  claim: string;
  /** The underlying source ids of that claim. */
  sources: string[];
  /** The statement as the answer showed it. */
  label: string;
  kind?: string;
  probability?: number;
}

/** Said where a row or series was changed by hand after it was saved from an answer. */
export const EDITED = "edited, not from a source";
/** The header of a table document's sources column. */
export const SOURCES_HEADER = "Sources";

/** The references for some citation numbers, in the order given, without repeats; numbers the answer does not have are left out. */
export function refsFor(citations: Citation[], nums: number[]): SourceRef[] {
  const out: SourceRef[] = [];
  for (const n of nums) {
    if (out.some((r) => r.n === n)) continue;
    const c = citations.find((x) => x.index === n);
    if (!c) continue;
    out.push({ n, claim: c.claim, sources: [...c.sources], label: c.statement, kind: c.kind, probability: c.probability });
  }
  return out;
}

/** Reads a `sources` list from a saved chart's JSON (anything malformed is dropped, never an error). */
export function readRefs(value: unknown): SourceRef[] {
  if (!Array.isArray(value)) return [];
  const out: SourceRef[] = [];
  for (const r of value) {
    if (typeof r !== "object" || r === null) continue;
    const o = r as Record<string, unknown>;
    if (!Number.isInteger(o.n) || typeof o.label !== "string") continue;
    out.push({
      n: o.n as number,
      claim: typeof o.claim === "string" ? o.claim : "",
      sources: Array.isArray(o.sources) ? o.sources.filter((s): s is string => typeof s === "string") : [],
      label: o.label,
      ...(typeof o.kind === "string" ? { kind: o.kind } : {}),
      ...(typeof o.probability === "number" ? { probability: o.probability } : {}),
    });
  }
  return out;
}

// --- Charts ---------------------------------------------------------------------------------------------------

/** A chart block as a document: the block's JSON with its `cite` arrays kept and the `sources` they point to. */
export function chartWithSources(b: ChartBlock, citations: Citation[]): string {
  const refs = refsFor(citations, citesOf(b));
  const body = { ...b, id: b.id || "b1", ...(refs.length > 0 ? { sources: refs } : {}) };
  return JSON.stringify(body);
}

// --- Tables ---------------------------------------------------------------------------------------------------

/** The labels of some citations, for a table's "Sources" cell. */
export function labelsOf(citations: Citation[], nums: number[]): string {
  return refsFor(citations, nums)
    .map((r) => r.label.replace(/\s+/g, " ").trim())
    .join("; ");
}

/** A table block as CSV with a trailing "Sources" column holding each row's labels (no column when nothing is cited). */
export function tableWithSources(b: TableBlock, citations: Citation[]): string {
  const csv = tableToCsv(b);
  if (!b.rows.some((r) => r.cite.length > 0) || b.columns.some((c) => c.label === SOURCES_HEADER)) return csv;
  const grid = parseCsv(csv, ",");
  if (grid === null || grid.length !== b.rows.length + 1) return csv;
  const out = grid.map((row, i) => [...row, i === 0 ? SOURCES_HEADER : labelsOf(citations, b.rows[i - 1].cite)]);
  return toCsv(out);
}

/** Where a table document keeps its sources: the last column headed "Sources", or -1. */
export function sourcesColumn(grid: string[][]): number {
  const head = grid[0] ?? [];
  for (let j = head.length - 1; j >= 0; j--) if ((head[j] ?? "").trim() === SOURCES_HEADER) return j;
  return -1;
}

/**
 * After an edit of a table document with a "Sources" column: a row whose data no longer matches a row of the table before
 * the edit is marked "edited, not from a source"; a row that matches keeps its sources. Rows are matched by their cells
 * under each column's name (an empty cell of a new column changes nothing), so adding, removing or moving rows marks
 * nothing that was not changed. A table without the column is returned as it is.
 */
export function markEditedRows(before: string[][], after: string[][]): string[][] {
  const sa = sourcesColumn(after);
  if (sa < 0) return after;
  const sb = sourcesColumn(before);
  const sig = (grid: string[][], s: number, row: string[]): string => {
    const head = grid[0] ?? [];
    const parts: string[] = [];
    head.forEach((h, j) => {
      if (j === s) return;
      const v = (row[j] ?? "").trim();
      if (v !== "") parts.push(`${h.trim()}\u0000${v}`);
    });
    return parts.sort().join("\u0001");
  };
  const pool = new Map<string, number>();
  for (const row of before.slice(1)) {
    const k = sig(before, sb, row);
    pool.set(k, (pool.get(k) ?? 0) + 1);
  }
  let changed = false;
  const out = after.map((row, i) => {
    if (i === 0) return row;
    const k = sig(after, sa, row);
    if (k === "") return row; // an empty row is nothing yet
    const left = pool.get(k) ?? 0;
    if (left > 0) {
      pool.set(k, left - 1);
      return row;
    }
    if ((row[sa] ?? "") === EDITED) return row;
    changed = true;
    const next = [...row];
    while (next.length <= sa) next.push("");
    next[sa] = EDITED;
    return next;
  });
  return changed ? out : after;
}

// --- Markdown -------------------------------------------------------------------------------------------------

/** The citation numbers the `[n]` and `[n, m]` marks of a Markdown text refer to, in order of first use. */
export function marksIn(md: string): number[] {
  const out: number[] = [];
  const re = /\\?\[(\d+(?:\s*,\s*\d+)*)\\?\]/g;
  for (let m = re.exec(md); m !== null; m = re.exec(md)) {
    for (const part of m[1].split(",")) {
      const n = Number(part.trim());
      if (Number.isInteger(n) && n >= 1 && !out.includes(n)) out.push(n);
    }
  }
  return out;
}

/** A Markdown text with a "Sources" list at its end: the label of each `[n]` it uses. Unchanged when it cites nothing the answer has. */
export function markdownWithSources(md: string, citations: Citation[]): string {
  const refs = refsFor(citations, marksIn(md)).sort((a, b) => a.n - b.n);
  if (refs.length === 0) return md;
  const list = refs.map((r) => `- [${r.n}] ${r.label.replace(/\s+/g, " ").trim()}`).join("\n");
  return `${md.replace(/\s+$/, "")}\n\n## ${SOURCES_HEADER}\n\n${list}\n`;
}

/** A block written as Markdown (figures, steps) with its title and its sources list. */
export function blockMarkdownWithSources(b: Block, citations: Citation[]): string {
  return markdownWithSources(blockMarkdown(b), citations);
}
