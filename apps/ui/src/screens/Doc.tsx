import { effect, Scroll, signal, Text, untracked, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { chartBlockOf, chartDocFromText, chartGrid, chartText, csvFromGrid, gridFromCsv, KIND_NAME } from "../blocks/doc";
import type { ChartDoc, EditKind } from "../blocks/doc";
import { changedCells, changedLines, diffGrid, diffLines } from "../blocks/diff";
import type { ChartKind } from "../blocks/model";
import {
  askAboutDocument,
  closeViewing,
  discardMine,
  openDoc,
  restore,
  revertDraft,
  saveMineOnTop,
  saveVersion,
  seeTheirs,
  setDraft,
  setNote,
  toggleVersions,
  unsaved,
  viewVersion,
} from "../state/docs";
import type { OpenDoc } from "../state/docs";
import { go } from "../state/router";
import { formatSize } from "../state/vault";
import { BlockEditor } from "../ui/BlockEditor";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { ChartDrawing, Legend } from "../ui/Charts";
import { DocumentText } from "../ui/DocumentText";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { GridEditor } from "../ui/GridEditor";
import { Markdown } from "../ui/Markdown";
import { Callout, Chip } from "../ui/Parts";
import { Segmented } from "../ui/Tabs";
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
  const change = (g: string[][]) => {
    grid.set(g);
    const t = csvFromGrid(g);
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
    chartDocFromText(props.d.draft) ?? { id: "b1", kind: "bar", title: "", xLabel: "", series: [{ name: "Value", unit: "" }], rows: [["A", "1"]] };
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
  const change = (c: ChartDoc) => {
    doc.set(c);
    const m = chartBlockOf(c);
    if ("block" in m) {
      const t = chartText(m.block);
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
            <Legend block={b()} />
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

const asking = signal(false);
const change = signal("");

function AskBar(props: { d: OpenDoc }) {
  return (
    <View class="gap-2">
      <View class="flex-row flex-wrap items-center gap-2">
        <Button label="Ask about this" variant="secondary" small icon="chat" onPress={() => askAboutDocument("")} />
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
              disabled={change().trim() === ""}
              onPress={() => {
                const t = change();
                change.set("");
                asking.set(false);
                askAboutDocument(t);
              }}
            />
          </View>
        </View>
      </If>
    </View>
  );
}

/** The document view: the editor, the save bar and the versions. */
export function DocView(props: { d: OpenDoc }) {
  const d = () => props.d;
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
      <If when={d().origin}>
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
      <If when={d().viewing}>
        <ViewingCard d={d()} />
      </If>
      <Editor d={d()} />
      <If when={d().editable}>
        <View class="gap-2" role="group" accessibilityLabel="Save a version">
          <Field label="Note about this version (optional)" value={d().note} onChange={setNote} placeholder="What changed" />
          <View class="flex-row flex-wrap items-center gap-2">
            <Button label="Save version" busy={d().saving} disabled={!unsaved(d())} onPress={() => void saveVersion()} />
            <If when={unsaved(d())}>
              <Button label="Revert changes" variant="ghost" onPress={() => revertDraft()} />
            </If>
          </View>
        </View>
      </If>
      <AskBar d={d()} />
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
    </View>
  );
}
