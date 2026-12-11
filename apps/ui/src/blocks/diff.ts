// Comparing two versions of a document (spec 0207): changed lines for text, changed cells for a table or a chart's data.
// Pure functions; nothing here touches the screen.

export interface DiffLine {
  op: "same" | "add" | "del";
  text: string;
}

/** The lines of `b` against `a`: what stayed, what was added and what was removed (a longest-common-subsequence diff). */
export function diffLines(a: string, b: string): DiffLine[] {
  const x = a === "" ? [] : a.replace(/\r\n?/g, "\n").replace(/\n$/, "").split("\n");
  const y = b === "" ? [] : b.replace(/\r\n?/g, "\n").replace(/\n$/, "").split("\n");
  // Trim what both share at the ends; the middle is where the table is worth building.
  let head = 0;
  while (head < x.length && head < y.length && x[head] === y[head]) head += 1;
  let tail = 0;
  while (tail < x.length - head && tail < y.length - head && x[x.length - 1 - tail] === y[y.length - 1 - tail]) tail += 1;
  const mx = x.slice(head, x.length - tail);
  const my = y.slice(head, y.length - tail);
  const out: DiffLine[] = x.slice(0, head).map((text) => ({ op: "same", text }));
  if (mx.length * my.length > 4_000_000) {
    // Too big to align: show the old middle as removed and the new as added.
    mx.forEach((text) => out.push({ op: "del", text }));
    my.forEach((text) => out.push({ op: "add", text }));
  } else {
    const n = mx.length;
    const m = my.length;
    const t: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) t[i][j] = mx[i] === my[j] ? t[i + 1][j + 1] + 1 : Math.max(t[i + 1][j], t[i][j + 1]);
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (mx[i] === my[j]) {
        out.push({ op: "same", text: mx[i] });
        i++;
        j++;
      } else if (t[i + 1][j] >= t[i][j + 1]) out.push({ op: "del", text: mx[i++] });
      else out.push({ op: "add", text: my[j++] });
    }
    while (i < n) out.push({ op: "del", text: mx[i++] });
    while (j < m) out.push({ op: "add", text: my[j++] });
  }
  x.slice(x.length - tail).forEach((text) => out.push({ op: "same", text }));
  return out;
}

export function changedLines(d: DiffLine[]): number {
  return d.filter((l) => l.op !== "same").length;
}

export interface CellDiff {
  text: string;
  /** The cell is new or its text changed; `was` is the text it had ("" when it is new). */
  changed: boolean;
  was: string;
}
export interface RowDiff {
  status: "same" | "added" | "removed" | "changed";
  cells: CellDiff[];
}

/** The grid of `b` (the version shown) against `a` (the other one): a row the other lacks is added, a row only the other has is removed (shown with its old cells). */
export function diffGrid(a: string[][], b: string[][]): RowDiff[] {
  const width = Math.max(0, ...a.map((r) => r.length), ...b.map((r) => r.length));
  const rows: RowDiff[] = [];
  const n = Math.max(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const old = a[i];
    const now = b[i];
    const cells: CellDiff[] = [];
    let any = false;
    for (let j = 0; j < width; j++) {
      const was = old?.[j] ?? "";
      const text = now ? (now[j] ?? "") : was;
      const changed = old !== undefined && now !== undefined ? was !== text : true;
      if (changed) any = true;
      cells.push({ text, changed, was: old !== undefined && now !== undefined ? was : "" });
    }
    rows.push({ status: now === undefined ? "removed" : old === undefined ? "added" : any ? "changed" : "same", cells });
  }
  return rows;
}

export function changedCells(d: RowDiff[]): number {
  return d.reduce((n, r) => n + (r.status === "added" || r.status === "removed" ? 1 : r.cells.filter((c) => c.changed).length), 0);
}
