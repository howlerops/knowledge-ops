import { effect, Scroll, signal, Text, untracked, View, windowSize } from "nsh";
import { Button as BaseButton, Sheet } from "nsh/base";
import { chartBlockOf, chartDocFromText, chartDocText, chartGrid, csvFromGrid, gridFromCsv, KIND_NAME, markChartEdits } from "../blocks/doc";
import type { ChartDoc, EditKind } from "../blocks/doc";
import { EDITED, markEditedRows } from "../blocks/sources";
import type { SourceRef } from "../blocks/sources";
import { changedCells, changedLines, diffGrid, diffLines } from "../blocks/diff";
import type { ChartKind } from "../blocks/model";
import {
  askAboutDocument,
  askAboutHere,
  askChangeHere,
  closeDocEvidence,
  closeViewing,
  docEvidence,
  discardMine,
  openDoc,
  proposalFor,
  restore,
  revertDraft,
  saveAsNextVersion,
  saveMineOnTop,
  saveVersion,
  seeTheirs,
  setDraft,
  setNote,
  showDocEvidence,
  toggleVersions,
  unsaved,
  viewVersion,
} from "../state/docs";
import type { OpenDoc } from "../state/docs";
import { go, location } from "../state/router";
import { formatSize } from "../state/vault";
import { BlockEditor } from "../ui/BlockEditor";
import { Button, FOCUS, IconButton, TextButton } from "../ui/Button";
import { ChartDrawing } from "../ui/Charts";
import { DocumentText } from "../ui/DocumentText";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { GridEditor } from "../ui/GridEditor";
import { Markdown } from "../ui/Markdown";
import { Callout, Chip, Meter } from "../ui/Parts";
import { Segmented } from "../ui/Tabs";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { running } from "../state/thread";
import { keyboardInset } from "../state/net";
import { touchUi } from "../state/shell";
import { SourceRow } from "./Evidence";
import { relative } from "./Ledger";

// The document view (spec 0207): what the Vault shows for a Markdown, table or chart document, or an uploaded text file
// the server says may be edited. Beside the list on a wide window, in the file's sheet on a phone. It edits the text,
// saves it as a numbered version on request, keeps the list of versions, and starts a chat about the document.

const CHART_KINDS = [
  { id: "bar", label: "Bar" },
  { id: "line", label: "Line" },
  { id: "area", label: "Area" },
  { id: "pie", label: "Pie" },
];

const CELL = 144;

function gridOfText(edit: EditKind, text: string): string[][] {
  if (edit === "table") return gridFromCsv(text) ?? [[text]];
  if (edit === "chart") {
    const c = chartDocFromText(text);
    return c ? chartGrid(c) : [[text]];
  }
  return [];
}

// --- Editors ---------------------------------------------------------------------------------------------------

function TableEditor(props: { d: OpenDoc }) {
  const parse = (t: string): string[][] | null => {
    const g = gridFromCsv(t);
    return g !== null && g.length > 0 ? g : null;
  };
  // The grid is kept here as the person edits it: a row they just added is empty, and the CSV text does not keep an empty row at the end.
  const grid = signal<string[][] | null>(untracked(() => parse(props.d.draft)));
  const said = signal(untracked(() => props.d.draft));
  effect(() => {
    const t = props.d.draft;
    untracked(() => {
      if (t !== said()) {
        said.set(t);
        grid.set(parse(t));
      }
    });
  });
  // A table saved from an answer keeps a "Sources" column: a row changed by hand is marked as resting on no source (spec 0212).
  const change = (g: string[][]) => {
    const marked = markEditedRows(grid() ?? [], g);
    grid.set(marked);
    const t = csvFromGrid(marked);
    said.set(t);
    setDraft(t);
  };
  return (
    <If when={grid()} else={<Field label="Table text (CSV)" value={props.d.draft} onChange={setDraft} multiline tall />}>
      {(g) => <GridEditor label="Table data" rows={g()} onChange={change} />}
    </If>
  );
}

function ChartEditor(props: { d: OpenDoc }) {
  const fresh = (): ChartDoc =>
    chartDocFromText(props.d.draft) ?? { id: "b1", kind: "bar", title: "", xLabel: "", series: [{ name: "Value", unit: "" }], rows: [["A", "1"]], refs: [] };
  const doc = signal<ChartDoc>(untracked(fresh));
  const said = signal(untracked(() => props.d.draft));
  // The text changed from outside (revert, restore, a saved version): read the chart again.
  effect(() => {
    const t = props.d.draft;
    untracked(() => {
      if (t !== said()) {
        said.set(t);
        doc.set(fresh());
      }
    });
  });
  const made = () => chartBlockOf(doc());
  const drawn = () => {
    const m = made();
    return "block" in m ? m.block : null;
  };
  // A chart saved from an answer keeps the citations of the series that were not changed (spec 0212).
  const change = (c: ChartDoc) => {
    const next = markChartEdits(doc(), c);
    doc.set(next);
    const m = chartBlockOf(next);
    if ("block" in m) {
      const t = chartDocText(next, m.block);
      said.set(t);
      setDraft(t);
    }
  };
  const header = (): string[][] => [[doc().xLabel || "Category", ...doc().series.map((s) => s.name)], ...doc().rows];
  const fromGrid = (g: string[][]) => {
    const head = g[0] ?? [];
    const n = Math.max(1, head.length - 1);
    const series = Array.from({ length: n }, (_, k) => ({ name: head[k + 1] ?? "", unit: doc().series[k]?.unit ?? "" }));
    const rows = g.slice(1).map((r) => [r[0] ?? "", ...Array.from({ length: n }, (_, k) => r[k + 1] ?? "")]);
    change({ ...doc(), xLabel: (head[0] ?? "") === "Category" ? doc().xLabel : (head[0] ?? ""), series, rows });
  };
  return (
    <View class="gap-3">
      <If when={drawn()}>
        {(b) => (
          <View class="gap-2 rounded-(--radius-card) border border-border bg-surface p-3" role="group" accessibilityLabel="Chart preview">
            <ChartDrawing block={b()} />
          </View>
        )}
      </If>
      <If when={"error" in made()}>
        <Callout tone="warn" icon="alert" title="The chart cannot be drawn yet">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{(made() as { error: string }).error}</Text>
        </Callout>
      </If>
      <Segmented label="Chart kind" items={CHART_KINDS} value={doc().kind} onChange={(k) => change({ ...doc(), kind: k as ChartKind })} />
      <Field label="Title" value={doc().title} onChange={(v) => change({ ...doc(), title: v })} />
      <Field label="Label under the chart (x axis)" value={doc().xLabel} onChange={(v) => change({ ...doc(), xLabel: v })} />
      <Each of={doc().series.map((s, i) => ({ s, i }))} key={(x) => String(x.i)}>
        {(x) => (
          <Field
            label={`Unit of ${x().s.name || `series ${x().i + 1}`}`}
            value={x().s.unit}
            placeholder="for example EUR or %"
            onChange={(v) => change({ ...doc(), series: doc().series.map((s, k) => (k === x().i ? { ...s, unit: v } : s)) })}
          />
        )}
      </Each>
      <GridEditor label="Chart data" rows={header()} onChange={fromGrid} />
    </View>
  );
}

function Editor(props: { d: OpenDoc }) {
  const d = () => props.d;
  return (
    <If
      when={d().editable}
      else={
        <View class="gap-2">
          <ReadOnly edit={d().edit} text={d().draft} mime={d().mime} name={d().name} />
        </View>
      }
    >
      <If when={d().edit === "markdown"}>
        <BlockEditor label="Document text" size="tall" value={d().draft} onChange={setDraft} />
      </If>
      <If when={d().edit === "plain"}>
        <Field label="Document text" value={d().draft} onChange={setDraft} multiline tall />
      </If>
      <If when={d().edit === "table"}>
        <TableEditor d={d()} />
      </If>
      <If when={d().edit === "chart"}>
        <ChartEditor d={d()} />
      </If>
    </If>
  );
}

// --- Read-only views, compare -----------------------------------------------------------------------------------

function ReadOnly(props: { edit: EditKind; text: string; mime: string; name: string }) {
  const chart = () => (props.edit === "chart" ? chartDocFromText(props.text) : null);
  const block = () => {
    const c = chart();
    if (c === null) return null;
    const m = chartBlockOf(c);
    return "block" in m ? m.block : null;
  };
  return (
    <View class="gap-2">
      <If when={props.edit === "markdown"}>
        <Markdown text={props.text} selectable />
      </If>
      <If when={props.edit === "plain"}>
        <DocumentText text={props.text} mime={props.mime} name={props.name} />
      </If>
      <If when={props.edit === "table"}>
        <GridEditor label="Table data (read only)" rows={gridOfText("table", props.text)} onChange={() => undefined} readOnly />
      </If>
      <If when={props.edit === "chart"}>
        <If when={block()} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">This chart cannot be drawn.</Text>}>
          {(b) => <ChartDrawing block={b()} />}
        </If>
        <GridEditor label="Chart data (read only)" rows={gridOfText("chart", props.text)} onChange={() => undefined} readOnly />
      </If>
    </View>
  );
}

function LineDiff(props: { a: string; b: string }) {
  const lines = () => diffLines(props.a, props.b);
  const n = () => changedLines(lines());
  return (
    <View class="gap-1" role="group" accessibilityLabel="Changes">
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" accessibilityLabel="Number of changed lines">
        {n() === 0 ? "No lines differ." : `${n()} ${n() === 1 ? "line differs" : "lines differ"}.`}
      </Text>
      <View class="overflow-hidden rounded-(--radius-control) border border-border bg-surface">
        <Each of={lines().map((l, i) => ({ l, i }))} key={(x) => String(x.i)}>
          {(x) => (
            <View
              class={`flex-row gap-2 px-3 py-1 ${x().l.op === "add" ? "bg-ok/15" : x().l.op === "del" ? "bg-danger-soft" : ""}`}
              role="row"
              accessibilityLabel={`${x().l.op === "add" ? "Added" : x().l.op === "del" ? "Removed" : "Unchanged"}: ${x().l.text}`}
            >
              <Text class="w-4 text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-text-2">{x().l.op === "add" ? "+" : x().l.op === "del" ? "−" : ""}</Text>
              <Text class="min-w-0 flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text">{x().l.text === "" ? " " : x().l.text}</Text>
            </View>
          )}
        </Each>
      </View>
    </View>
  );
}

function GridDiff(props: { a: string[][]; b: string[][] }) {
  const rows = () => diffGrid(props.a, props.b);
  const n = () => changedCells(rows());
  return (
    <View class="gap-1" role="group" accessibilityLabel="Changes">
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" accessibilityLabel="Number of changed cells">
        {n() === 0 ? "No cells differ." : `${n()} ${n() === 1 ? "cell differs" : "cells differ"}. Changed cells are marked.`}
      </Text>
      <View class="overflow-hidden rounded-(--radius-control) border border-border bg-surface">
        <Scroll horizontal scrollbar={false} accessibilityLabel="Compared table, scrolls sideways">
          <View class="p-1">
            <Each of={rows().map((r, i) => ({ r, i }))} key={(x) => String(x.i)}>
              {(x) => (
                <View
                  class={`flex-row ${x().r.status === "added" ? "bg-ok/15" : x().r.status === "removed" ? "bg-danger-soft" : ""}`}
                  role="row"
                  accessibilityLabel={`${x().r.status === "added" ? "Added row" : x().r.status === "removed" ? "Removed row" : x().r.status === "changed" ? "Changed row" : "Row"} ${x().i + 1}`}
                >
                  <View style={{ width: 56 }} class="justify-center px-2">
                    <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-text-2">
                      {x().r.status === "added" ? "Added" : x().r.status === "removed" ? "Removed" : ""}
                    </Text>
                  </View>
                  <Each of={x().r.cells.map((c, j) => ({ c, j }))} key={(y) => String(y.j)}>
                    {(y) => (
                      <View
                        style={{ width: CELL }}
                        class={`gap-0 px-2 py-1 ${y().c.changed && x().r.status === "changed" ? "border-l-2 border-warn bg-warn-soft" : ""}`}
                        accessibilityLabel={y().c.changed && x().r.status === "changed" ? `Changed from ${y().c.was || "empty"} to ${y().c.text || "empty"}` : undefined}
                      >
                        <Text class={`text-(length:--fs-meta) leading-(--lh-meta) ${x().i === 0 ? "font-semibold" : ""} text-text`} style={{ numberOfLines: 2 }}>
                          {y().c.text === "" ? " " : y().c.text}
                        </Text>
                        <If when={y().c.changed && x().r.status === "changed"}>
                          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>{`was ${y().c.was || "empty"}`}</Text>
                        </If>
                      </View>
                    )}
                  </Each>
                </View>
              )}
            </Each>
          </View>
        </Scroll>
      </View>
    </View>
  );
}

function Compared(props: { edit: EditKind; mine: string; shown: string }) {
  return (
    <If
      when={props.edit === "table" || props.edit === "chart"}
      else={<LineDiff a={props.mine} b={props.shown} />}
    >
      <GridDiff a={gridOfText(props.edit, props.mine)} b={gridOfText(props.edit, props.shown)} />
    </If>
  );
}

function ViewingCard(props: { d: OpenDoc }) {
  const d = () => props.d;
  const v = () => d().viewing!;
  const title = () => (v().why === "theirs" ? `Their version ${v().row.n}` : `Version ${v().row.n}, read only`);
  const mine = () => (v().why === "theirs" ? d().draft : d().base);
  const mineName = () => (v().why === "theirs" ? "your changes" : `the current version ${d().version}`);
  return (
    <View class="gap-3 rounded-(--radius-card) border border-border bg-surface-2 p-4" role="region" accessibilityLabel={title()}>
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">{title()}</Text>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        {`${v().row.author_name ?? "Someone"} · ${relative(v().row.at)}${v().row.note ? ` · ${v().row.note}` : ""}`}
      </Text>
      <If when={v().compare} else={<ReadOnly edit={d().edit} text={v().text} mime={d().mime} name={d().name} />}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`Compared with ${mineName()}: what ${mineName()} would become if it were this version.`}</Text>
        <Compared edit={d().edit} mine={mine()} shown={v().text} />
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={!v().compare}>
          <Button label="Compare with current" variant="secondary" small onPress={() => void viewVersion(v().row, true)} />
        </If>
        <If when={v().compare && v().why === "version"}>
          <Button label="Show the version" variant="secondary" small accessibilityLabel="Show the version without comparing" onPress={() => void viewVersion(v().row, false)} />
        </If>
        <If when={v().why === "version" && d().editable && v().row.n !== d().version}>
          <Button label="Restore this version" small accessibilityLabel={`Restore version ${v().row.n}`} onPress={() => void restore(v().row.n)} />
        </If>
        <Button label="Close" variant="ghost" small accessibilityLabel="Close the version" onPress={() => closeViewing()} />
      </View>
    </View>
  );
}

// --- Parts --------------------------------------------------------------------------------------------------------

function Conflict(props: { d: OpenDoc }) {
  const d = () => props.d;
  return (
    <Callout tone="warn" icon="alert" title={`Someone saved version ${d().conflict?.current ?? ""} meanwhile`}>
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
        {`You started from version ${d().version}. Your changes are not lost. Look at their version, put yours on top of it as the next version, or drop yours.`}
      </Text>
      <View class="flex-row flex-wrap items-center gap-2 pt-2">
        <Button label="See their version" variant="secondary" small busy={d().conflict?.loading === true} onPress={() => void seeTheirs()} />
        <Button label="Save mine as the next version" small busy={d().saving} onPress={() => void saveMineOnTop()} />
        <Button label="Discard mine" variant="ghost" small onPress={() => void discardMine()} />
      </View>
    </Callout>
  );
}

function VersionList(props: { d: OpenDoc }) {
  const d = () => props.d;
  return (
    <View class="gap-2" role="region" accessibilityLabel="Versions">
      <If when={d().versionsError}>{(e) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-danger">{e()}</Text>}</If>
      <If when={d().versions} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Loading the versions…</Text>}>
        {(rows) => (
          <View class="gap-2" role="list">
            <If when={unsaved(d()) && d().editable}>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-warn">Restoring a version replaces your unsaved changes.</Text>
            </If>
            <Each of={rows()} key={(r) => String(r.n)}>
              {(r) => (
                <View class="gap-2 rounded-(--radius-control) border border-border bg-surface p-3" role="row" accessibilityLabel={`Version ${r().n}${r().current ? ", current" : ""}`}>
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{`Version ${r().n}`}</Text>
                    <If when={r().current}>
                      <Chip label="Current" tone="accent" icon="check" />
                    </If>
                  </View>
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                    {`${r().author_name ?? "Someone"} · ${relative(r().at)} · ${formatSize(r().size)}`}
                  </Text>
                  <If when={r().note}>{(n) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text">{n()}</Text>}</If>
                  <View class="flex-row flex-wrap items-center gap-1">
                    <TextButton label="Open" meta accessibilityLabel={`Open version ${r().n}`} onPress={() => void viewVersion(r(), false)} />
                    <If when={!r().current}>
                      <TextButton label="Compare" meta accessibilityLabel={`Compare version ${r().n} with the current one`} onPress={() => void viewVersion(r(), true)} />
                      <If when={d().editable}>
                        <TextButton label="Restore" meta tone="accent" accessibilityLabel={`Restore version ${r().n}`} onPress={() => void restore(r().n)} />
                      </If>
                    </If>
                  </View>
                </View>
              )}
            </Each>
          </View>
        )}
      </If>
    </View>
  );
}

// --- Sources of a saved chart (spec 0212, item 3) -----------------------------------------------------------------

/** A cited number of a saved chart: the same pill as in an answer, opening what the citation pointed to. */
function RefChip(props: { ref: SourceRef; refs: SourceRef[] }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={`Citation ${props.ref.n}: ${props.ref.label}`}
      onPress={() => showDocEvidence(props.ref, props.refs)}
      class={`ml-1 h-5 min-w-5 items-center justify-center rounded-full bg-accent-soft px-1.5 hover:bg-accent/20 ${FOCUS}`}
    >
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent" style={{ fontVariant: ["tabular-nums"] }}>
        {String(props.ref.n)}
      </Text>
    </View>
  );
}

/** Under a chart saved from an answer: what each series rests on, or that it was edited by hand. */
function ChartSources(props: { text: string }) {
  const c = () => chartDocFromText(props.text);
  const shown = () => {
    const x = c();
    return x !== null && (x.refs.length > 0 || x.series.some((s) => s.edited === true));
  };
  return (
    <If when={shown()}>
      <View class="gap-2" role="group" accessibilityLabel="Sources of the chart">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Sources</Text>
        <Each of={(c()?.series ?? []).map((s, i) => ({ s, i }))} key={(x) => `${x.i}:${x.s.name}`}>
          {(x) => {
            const refs = () => c()?.refs ?? [];
            const cited = () => (x().s.cite ?? []).map((n) => refs().find((r) => r.n === n)).filter((r): r is SourceRef => r !== undefined);
            return (
              <View class="min-w-0 flex-row flex-wrap items-center gap-1" role="group" accessibilityLabel={`Sources of ${x().s.name}`}>
                <Text class="min-w-0 shrink text-(length:--fs-ui) leading-(--lh-ui) text-text">{x().s.name}</Text>
                <If
                  when={x().s.edited === true || cited().length === 0}
                  else={
                    <Each of={cited()} key={(r) => String(r.n)}>
                      {(r) => <RefChip ref={r()} refs={refs()} />}
                    </Each>
                  }
                >
                  <Text class="min-w-0 shrink text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{x().s.edited === true ? EDITED : "no source cited"}</Text>
                </If>
              </View>
            );
          }}
        </Each>
      </View>
    </If>
  );
}

/** What a saved chart's citation pointed to, as the answer showed it: the statement, its kind and probability, its sources. */
function RefCard(props: { ref: SourceRef; active: boolean }) {
  const r = () => props.ref;
  return (
    <View
      class={`gap-3 border-l-2 py-4 pl-4 pr-4 ${props.active ? "border-accent bg-accent-soft/50" : "border-transparent"}`}
      role="group"
      accessibilityLabel={`Evidence ${r().n}`}
    >
      <View class="flex-row items-center gap-2">
        <View class="h-5 min-w-5 items-center justify-center rounded-full bg-accent-soft px-1.5">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent" style={{ fontVariant: ["tabular-nums"] }}>{String(r().n)}</Text>
        </View>
        <If when={r().kind}>
          {(k) => (
            <View class="h-5 justify-center rounded-full bg-surface-2 px-2">
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{k() === "perception" ? "view" : "fact"}</Text>
            </View>
          )}
        </If>
      </View>
      <Markdown text={r().label} size="ui" />
      <If when={r().probability !== undefined}>
        <Meter value={r().probability ?? 0} />
      </If>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        {`${r().sources.length} underlying ${r().sources.length === 1 ? "source" : "sources"}`}
      </Text>
      <View class="gap-2">
        <Each of={r().sources} key={(id) => id}>
          {(id) => <SourceRow id={id()} />}
        </Each>
      </View>
    </View>
  );
}

/** The evidence of a saved chart: a sheet from the right, the same panel an answer's citations open. */
function DocEvidence() {
  return (
    <Sheet
      open={docEvidence() !== null}
      side="right"
      onOpenChange={(e) => {
        if (!e.open) closeDocEvidence();
      }}
      popupClass="h-full"
      backdropClass="bg-text/40"
    >
      <If when={docEvidence()}>
        {(ev) => (
          <View class="h-full border-border bg-surface" style={{ width: Math.min(LAYOUT.evidence, windowSize().width) }} role="region" accessibilityLabel="Evidence">
            <View class="h-14 flex-row items-center gap-2 border-b border-border pl-4 pr-2">
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">Evidence</Text>
              <View class="flex-1" />
              <IconButton icon="close" label="Close evidence" onPress={() => closeDocEvidence()} />
            </View>
            <Scroll class="flex-1">
              <View class="px-4 pt-3">
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">What the answer cited when this was saved.</Text>
              </View>
              <View class="py-2">
                <Each of={ev().refs} key={(r) => String(r.n)}>
                  {(r) => (
                    <View class="border-b border-border">
                      <RefCard ref={r()} active={r().n === ev().ref.n} />
                    </View>
                  )}
                </Each>
              </View>
            </Scroll>
          </View>
        )}
      </If>
    </Sheet>
  );
}

// --- Asking about the document ------------------------------------------------------------------------------------

const asking = signal(false);
const change = signal("");
const askProblem = signal<string | null>(null);

function AskBar(props: { d: OpenDoc; where: "vault" | "panel" }) {
  const here = () => props.where === "panel";
  return (
    <View class="gap-2">
      <View class="flex-row flex-wrap items-center gap-2">
        <Button
          label="Ask about this"
          variant="secondary"
          small
          icon="chat"
          accessibilityLabel={here() ? "Ask about this in the conversation" : "Ask about this"}
          onPress={() => (here() ? askAboutHere() : askAboutDocument(""))}
        />
        <If when={props.d.editable}>
          <Button label="Ask for a change" variant="secondary" small icon="pen" accessibilityLabel="Ask for a change" onPress={() => asking.update((v) => !v)} />
        </If>
      </View>
      <If when={asking() && props.d.editable}>
        <View class="gap-2" role="group" accessibilityLabel="Ask for a change">
          <Field label="What should change?" value={change()} onChange={(v) => change.set(v)} multiline compact placeholder="For example: add a column for the owner" />
          <View class="flex-row">
            <Button
              label="Send to the assistant"
              small
              disabled={change().trim() === "" || (here() && running())}
              onPress={() => {
                const t = change();
                if (here()) {
                  if (!askChangeHere(t)) {
                    askProblem.set(running() ? "Wait for the answer being written, then send the change." : "You can read this conversation but not ask in it.");
                    return;
                  }
                  askProblem.set(null);
                } else askAboutDocument(t);
                change.set("");
                asking.set(false);
              }}
            />
          </View>
          <If when={here()}>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">The change is asked in this conversation. When the answer comes, it shows here as a compare before you save it.</Text>
          </If>
          <ErrorLine message={askProblem()} />
        </View>
      </If>
    </View>
  );
}

/** In the panel: the change the assistant wrote for this document, as a compare with the current version, to save as the next one. */
function ProposalCard(props: { d: OpenDoc }) {
  const p = () => proposalFor(props.d.id);
  return (
    <If when={p()}>
      {(x) => (
        <View class="gap-3 rounded-(--radius-card) border border-accent/40 bg-surface-2 p-4" role="region" accessibilityLabel="Proposed change">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">The change you asked for</Text>
          <If when={x().turn.status === "working"}>
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">The assistant is writing the change…</Text>
          </If>
          <If when={x().turn.status !== "working" && x().offer === null}>
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
              {`The answer has no ${props.d.edit === "table" ? "table" : props.d.edit === "chart" ? "chart" : "text"} to save as a version.`}
            </Text>
          </If>
          <If when={x().offer}>
            {(o) => (
              <If
                when={x().change.saved === null}
                else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-ok">{`Saved as version ${x().change.saved ?? ""}.`}</Text>}
              >
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                  {`${o().what}, compared with version ${props.d.version}: what the document becomes if you save it.`}
                </Text>
                <Compared edit={props.d.edit} mine={props.d.base} shown={o().text} />
                <View class="flex-row flex-wrap items-center gap-2">
                  <Button
                    label="Save as the next version"
                    small
                    accessibilityLabel="Save the change as the next version"
                    busy={x().change.busy}
                    onPress={() => void saveAsNextVersion(x().turn.id)}
                  />
                </View>
                <ErrorLine message={x().change.error} />
              </If>
            )}
          </If>
        </View>
      )}
    </If>
  );
}

/** Whether the on-screen keyboard covers the page (a phone): Save then docks just above it (spec 0219). */
const overKeyboard = (): boolean => keyboardInset() > 0 && touchUi();

/** Save version, and Revert while there are changes. */
function SaveRow(props: { d: OpenDoc }) {
  const d = () => props.d;
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <Button label="Save version" busy={d().saving} disabled={!unsaved(d())} onPress={() => void saveVersion()} />
      <If when={unsaved(d())}>
        <Button label="Revert changes" variant="ghost" onPress={() => revertDraft()} />
      </If>
    </View>
  );
}

/** The conversation the Ask screen shows, if it is open. */
const hereThread = (): string | null => (location().screen === "ask" ? (location().thread ?? null) : null);

/**
 * The document view: the editor, the save bar and the versions. One component for the Vault page and the panel beside the
 * chat (spec 0212); `where` only changes what "Ask about this" and "Ask for a change" do (a new chat from the Vault, the same
 * conversation from the panel) and shows the assistant's proposed change in the panel.
 */
export function DocView(props: { d: OpenDoc; where?: "vault" | "panel" }) {
  const d = () => props.d;
  const where = () => props.where ?? "vault";
  return (
    <View class="min-w-0 gap-4" role="region" accessibilityLabel="Document">
      <View class="flex-row flex-wrap items-center gap-2">
        <Chip label={KIND_NAME[d().edit]} icon={d().edit === "table" ? "table" : d().edit === "chart" ? "chart" : "file"} />
        <Chip label={`Version ${d().version}`} icon="history" />
        <If when={unsaved(d())}>
          <Chip label="Unsaved changes" tone="warn" icon="dot" />
        </If>
        <If when={!d().editable}>
          <Chip label="Read only" icon="lock" />
        </If>
      </View>
      {/* In the panel beside the conversation it was made from, the link back would only close the panel. */}
      <If when={d().origin && !(where() === "panel" && hereThread() === d().origin?.thread) ? d().origin : null}>
        {(o) => (
          <BaseButton
            onPress={() => go({ screen: "ask", branch: null, thread: o().thread })}
            accessibilityLabel="Made from a chat: open the conversation"
            class={`h-9 flex-row items-center gap-2 self-start rounded-(--radius-control) px-2 hover:bg-surface-2 ${FOCUS}`}
          >
            <Icon name="chat" tone="accent" />
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-accent">Made from a chat</Text>
          </BaseButton>
        )}
      </If>
      <If when={!d().editable && d().why !== ""}>
        <Callout tone="neutral" icon="lock" title="You cannot edit this here">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{d().why}</Text>
        </Callout>
      </If>
      <If when={d().notice}>{(n) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-ok" accessibilityLabel="Notice">{n()}</Text>}</If>
      <If when={d().error}>{(e) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-danger" accessibilityLabel="Error">{e()}</Text>}</If>
      <If when={d().conflict}>
        <Conflict d={d()} />
      </If>
      <If when={where() === "panel"}>
        <ProposalCard d={d()} />
      </If>
      <If when={d().viewing}>
        <ViewingCard d={d()} />
      </If>
      <Editor d={d()} />
      <If when={d().edit === "chart"}>
        <ChartSources text={d().draft} />
      </If>
      <If when={d().editable}>
        <View class="gap-2" role="group" accessibilityLabel="Save a version">
          <Field label="Note about this version (optional)" value={d().note} onChange={setNote} placeholder="What changed" />
          {/* While the on-screen keyboard is up the same buttons sit just above it instead (spec 0219). */}
          <If when={!overKeyboard()}>
            <SaveRow d={d()} />
          </If>
        </View>
      </If>
      <If when={d().editable && overKeyboard()}>
        <View
          role="toolbar"
          accessibilityLabel="Save a version"
          style={{ position: "fixed", left: 0, right: 0, bottom: keyboardInset(), zIndex: 50 }}
          class="border-t border-border bg-glass-solid px-4 py-2 shadow-float dark:shadow-float-dark"
        >
          <SaveRow d={d()} />
        </View>
      </If>
      <AskBar d={d()} where={where()} />
      <View class="gap-2">
        <Button
          label={d().versionsOpen ? "Hide versions" : "Versions"}
          variant="secondary"
          small
          icon="history"
          accessibilityLabel={d().versionsOpen ? "Hide the versions" : "Show the versions"}
          onPress={() => toggleVersions()}
        />
        <If when={d().versionsOpen}>
          <VersionList d={d()} />
        </If>
      </View>
      <DocEvidence />
    </View>
  );
}
