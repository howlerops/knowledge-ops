import { signal, Scroll, Text, View } from "nsh";
import { Button as BaseButton, Input, Menu, MenuItem } from "nsh/base";
import type { ColumnKind } from "../blocks/model";
import { fits, gridFromPaste, inferTypes } from "../blocks/doc";
import { composition } from "../state/composing";
import { touchMin } from "../state/shell";
import { FOCUS, TextButton } from "./Button";
import { Field } from "./Field";
import { Icon } from "./Icon";
import { TC } from "./motion";

// The grid editor of a table document (spec 0207): the cells are text boxes in a grid that scrolls sideways inside its box.
// Edit a cell, add or remove a row or a column, paste what was copied from a spreadsheet, and give each column a type
// (text, number, money, percent, date). The first row is the header. The type is how the column is read and checked here
// (numbers are right-aligned, a cell that does not fit its type is marked); the stored text is plain CSV, so a type is
// worked out again from the cells when the document is opened.

const CELL_W = 148;
const ROW_H = 44;
const KINDS: { id: ColumnKind; label: string }[] = [
  { id: "text", label: "Text" },
  { id: "number", label: "Number" },
  { id: "money", label: "Money" },
  { id: "percent", label: "Percent" },
  { id: "date", label: "Date" },
];

const range = (n: number): number[] => Array.from({ length: n }, (_, i) => i);
const labelOf = (k: ColumnKind) => KINDS.find((x) => x.id === k)?.label ?? "Text";

export function GridEditor(props: {
  /** The label for assistive technology: "Table data". */
  label: string;
  /** The grid, first row the header. */
  rows: string[][];
  onChange: (rows: string[][]) => void;
  readOnly?: boolean;
  /** Types per column: kept by the screen so they survive. Without them the editor works them out. */
  types?: ColumnKind[];
  onTypes?: (types: ColumnKind[]) => void;
}) {
  const ime = composition();
  // The types are worked out from the cells once, when the editor opens; after that they change only when the person changes them.
  const own = signal<ColumnKind[] | null>(props.types ?? inferTypes(props.rows));
  const pasteOpen = signal(false);
  const paste = signal("");
  const width = () => Math.max(1, ...props.rows.map((r) => r.length));
  const height = () => props.rows.length;
  const types = (): ColumnKind[] => {
    const t = props.types ?? own() ?? inferTypes(props.rows);
    return range(width()).map((j) => t[j] ?? "text");
  };
  const setTypes = (t: ColumnKind[]) => {
    own.set(t);
    props.onTypes?.(t);
  };
  const cell = (i: number, j: number) => props.rows[i]?.[j] ?? "";
  const set = (i: number, j: number, v: string) => {
    const next = props.rows.map((r) => [...r]);
    while (next.length <= i) next.push([]);
    while (next[i].length < width()) next[i].push("");
    next[i][j] = v;
    props.onChange(next);
  };
  const addRow = () => props.onChange([...props.rows.map((r) => [...r]), Array<string>(width()).fill("")]);
  const addColumn = () => {
    const next = props.rows.map((r, i) => [...r, ...Array<string>(width() - r.length).fill(""), i === 0 ? `Column ${width() + 1}` : ""]);
    setTypes([...types(), "text"]);
    props.onChange(next);
  };
  const removeRow = (i: number) => {
    if (height() <= 2) return;
    props.onChange(props.rows.filter((_, k) => k !== i));
  };
  const removeColumn = (j: number) => {
    if (width() <= 1) return;
    setTypes(types().filter((_, k) => k !== j));
    props.onChange(props.rows.map((r) => r.filter((_, k) => k !== j)));
  };
  const typeOf = (j: number): ColumnKind => types()[j] ?? "text";
  const misfits = (): number => {
    let n = 0;
    for (let i = 1; i < props.rows.length; i++) for (let j = 0; j < width(); j++) if (!fits(typeOf(j), cell(i, j))) n++;
    return n;
  };
  const replaceWithPaste = () => {
    const g = gridFromPaste(paste());
    if (g.length === 0) return;
    own.set(null);
    props.onTypes?.(inferTypes(g));
    props.onChange(g);
    paste.set("");
    pasteOpen.set(false);
  };
  const addPasteAsRows = () => {
    const g = gridFromPaste(paste());
    if (g.length === 0) return;
    const w = Math.max(width(), ...g.map((r) => r.length));
    const pad = (r: string[]) => (r.length < w ? [...r, ...Array<string>(w - r.length).fill("")] : r);
    props.onChange([...props.rows.map(pad), ...g.map(pad)]);
    paste.set("");
    pasteOpen.set(false);
  };
  const cellClass = (right: boolean, bad: boolean, head: boolean) =>
    `h-11 rounded-(--radius-control) border bg-surface px-3 text-(length:--fs-ui) leading-(--lh-ui) text-text focus:border-accent focus-visible:ring-2 focus-visible:ring-accent ${
      bad ? "border-danger" : "border-border"
    } ${right ? "text-right" : ""} ${head ? "font-semibold" : ""}`;
  return (
    <View class="min-w-0 gap-2" role="group" accessibilityLabel={props.label}>
      <View class="min-w-0 overflow-hidden rounded-(--radius-control) border border-border bg-surface-2">
        <Scroll horizontal scrollbar={false} accessibilityLabel={`${props.label}, scrolls sideways`}>
          <View class="gap-1 p-2">
            {/* Column controls: the type of each column and a way to remove it. */}
            <If when={!props.readOnly}>
              <View class="flex-row items-center gap-1">
                <View style={{ width: 36 }} />
                <Each of={range(width())}>
                  {(j) => (
                    <View class="flex-row items-center gap-1" style={{ width: CELL_W }}>
                      <Menu
                        offset={6}
                        popupClass="w-44 rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
                        trigger={
                          <View
                            role="button"
                            focusable
                            accessibilityLabel={`Column ${j() + 1} type: ${labelOf(typeOf(j()))}`}
                            class={`h-8 min-w-0 flex-row items-center gap-1 rounded-(--radius-pill) border border-border bg-surface px-2 ${FOCUS}`}
                            style={{ minHeight: touchMin(32) }}
                          >
                            <Text class="min-w-0 text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>
                              {labelOf(typeOf(j()))}
                            </Text>
                            <Icon name="chevron-down" tone="text-2" />
                          </View>
                        }
                      >
                        <Each of={KINDS}>
                          {(k) => (
                            <MenuItem
                              onSelect={() => setTypes(types().map((t, x) => (x === j() ? k().id : t)))}
                              class="h-10 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
                            >
                              <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{k().label}</Text>
                              <If when={typeOf(j()) === k().id}>
                                <Icon name="check" tone="accent" />
                              </If>
                            </MenuItem>
                          )}
                        </Each>
                      </Menu>
                      <View class="flex-1" />
                      <If when={width() > 1}>
                        <BaseButton
                          onPress={() => removeColumn(j())}
                          accessibilityLabel={`Remove column ${j() + 1}`}
                          class={`h-8 w-8 items-center justify-center rounded-full ${TC()} hover:bg-surface ${FOCUS}`}
                          style={{ minWidth: touchMin(32), minHeight: touchMin(32) }}
                        >
                          <Icon name="close" tone="text-2" />
                        </BaseButton>
                      </If>
                    </View>
                  )}
                </Each>
              </View>
            </If>
            <Each of={range(height())}>
              {(i) => (
                <View class="flex-row items-center gap-1" style={{ minHeight: ROW_H }}>
                  <View style={{ width: 36 }} class="items-center">
                    <If
                      when={i() > 0 && !props.readOnly && height() > 2}
                      else={<Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{i() === 0 ? "" : String(i())}</Text>}
                    >
                      <BaseButton
                        onPress={() => removeRow(i())}
                        accessibilityLabel={`Remove row ${i()}`}
                        class={`h-8 w-8 items-center justify-center rounded-full ${TC()} hover:bg-surface ${FOCUS}`}
                        style={{ minWidth: touchMin(32), minHeight: touchMin(32) }}
                      >
                        <Icon name="close" tone="text-2" />
                      </BaseButton>
                    </If>
                  </View>
                  <Each of={range(width())}>
                    {(j) => (
                      <View style={{ width: CELL_W }}>
                        <Input
                          accessibilityLabel={i() === 0 ? `Column ${j() + 1} name` : `Row ${i()}, ${cell(0, j()) || `column ${j() + 1}`}`}
                          value={cell(i(), j())}
                          readonly={props.readOnly}
                          onChange={({ value }) => set(i(), j(), value)}
                          onCompositionChange={ime.onCompositionChange}
                          style={{ minHeight: touchMin(44) }}
                          class={cellClass(i() > 0 && typeOf(j()) !== "text" && typeOf(j()) !== "date", i() > 0 && !fits(typeOf(j()), cell(i(), j())), i() === 0)}
                        />
                      </View>
                    )}
                  </Each>
                </View>
              )}
            </Each>
          </View>
        </Scroll>
      </View>
      <If when={misfits() > 0}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-danger" accessibilityLabel="Cells that do not fit">
          {`${misfits()} ${misfits() === 1 ? "cell does" : "cells do"} not fit the type of ${misfits() === 1 ? "its" : "their"} column (outlined in red). Change the cell or the column type.`}
        </Text>
      </If>
      <If when={!props.readOnly}>
        <View class="flex-row flex-wrap items-center gap-1">
          <TextButton label="Add row" icon="plus" accessibilityLabel="Add row" onPress={addRow} />
          <TextButton label="Add column" icon="plus" accessibilityLabel="Add column" onPress={addColumn} />
          <TextButton label="Paste from a spreadsheet" icon="copy" accessibilityLabel="Paste from a spreadsheet" onPress={() => pasteOpen.update((o) => !o)} />
        </View>
        <If when={pasteOpen()}>
          <View class="gap-2 rounded-(--radius-control) border border-border bg-surface p-3" role="group" accessibilityLabel="Paste cells">
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
              Copy cells in a spreadsheet and paste them here. Tabs separate the cells, line breaks the rows.
            </Text>
            <Field label="Pasted cells" value={paste()} onChange={(v) => paste.set(v)} multiline compact />
            <View class="flex-row flex-wrap items-center gap-2">
              <TextButton label="Replace the table" tone="accent" accessibilityLabel="Replace the table with the pasted cells" disabled={paste().trim() === ""} onPress={replaceWithPaste} />
              <TextButton label="Add as rows" tone="accent" accessibilityLabel="Add the pasted cells as rows" disabled={paste().trim() === ""} onPress={addPasteAsRows} />
            </View>
          </View>
        </If>
      </If>
    </View>
  );
}
