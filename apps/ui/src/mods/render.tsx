// Draws a checked mod tree (spec 0120). The mod's data never becomes code or a style string: every
// class was mapped from the token table in `tree.ts`, every element is one of ours, and a handler is
// an id that goes back to the manager, which only runs ids the tree named.

import { Text, View, untracked } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { signal } from "nsh";
import { Field } from "../ui/Field";
import { FOCUS } from "../ui/Button";
import { structureKey, styleOf } from "./tree";
import type { Node } from "./tree";

export type EventSink = (id: string, value?: string) => void;

const TEXT_SIZE = "text-(length:--fs-ui) leading-(--lh-ui)";

function Draw(props: { node: Node; onEvent: EventSink }) {
  const n = props.node;
  const kids = () => (
    <Each of={n.children ?? []}>{(c) => <Draw node={c()} onEvent={props.onEvent} />}</Each>
  );
  switch (n.type) {
    case "column":
    case "list":
      return <View class={styleOf(n, { base: "gap-3" })}>{kids()}</View>;
    case "row":
      return <View class={styleOf(n, { base: "flex-row flex-wrap items-center gap-3" })}>{kids()}</View>;
    case "text":
      return <Text class={styleOf(n, { size: TEXT_SIZE, colour: "text-text" })}>{n.text ?? ""}</Text>;
    case "heading":
      return (
        <Text role="header" class={styleOf(n, { base: "font-semibold", size: "text-(length:--fs-h2) leading-(--lh-h2)", colour: "text-text" })}>
          {n.text ?? ""}
        </Text>
      );
    case "badge":
      return (
        <View class={styleOf(n, { base: "h-6 flex-row items-center self-start rounded-full bg-surface-2 px-2" })}>
          <Text class={styleOf({ tokens: [], class: "" }, { size: "text-(length:--fs-meta) leading-(--lh-meta)", colour: "text-text-2" })}>{n.text ?? ""}</Text>
        </View>
      );
    case "divider":
      return <View class={styleOf(n, { base: "h-px bg-border" })} />;
    case "callout":
      return (
        <View class={styleOf(n, { base: "gap-2 rounded-(--radius-card) border border-border bg-surface p-4" })}>
          <Text class={styleOf({ tokens: [], class: "" }, { size: TEXT_SIZE, colour: "text-text" })}>{n.text ?? ""}</Text>
          {kids()}
        </View>
      );
    case "button": {
      const label = n.label ?? n.text ?? "Button";
      const id = n.on?.press;
      return (
        <BaseButton
          onPress={() => {
            if (id !== undefined) props.onEvent(id);
          }}
          accessibilityLabel={label}
          class={`h-(--control-h) flex-row items-center justify-center self-start rounded-(--radius-control) border border-control bg-surface px-4 hover:bg-surface-2 ${FOCUS} ${n.class}`}
        >
          <Text class={styleOf({ tokens: [], class: "" }, { size: TEXT_SIZE, colour: "text-text" })}>{n.text ?? label}</Text>
        </BaseButton>
      );
    }
    case "input": {
      // The text typed is kept here; the mod hears about it through its handler. Redrawing for a new
      // value alone does not remount (see `structureKey`), so the field keeps the keyboard.
      const typed = signal(n.value ?? "");
      return (
        <Field
          label={n.label ?? "Field"}
          value={typed()}
          onChange={(v) => {
            typed.set(v);
            if (n.on?.change !== undefined) props.onEvent(n.on.change, v);
          }}
          onSubmit={() => {
            if (n.on?.submit !== undefined) props.onEvent(n.on.submit, typed());
          }}
        />
      );
    }
  }
}

/** The tree of one mod. A new structure remounts it; a changed input value alone does not. */
export function ModTree(props: { tree: Node; onEvent: EventSink }) {
  return (
    <Each of={[structureKey(props.tree)]} key={(k) => k}>
      {() => <Draw node={untracked(() => props.tree)} onEvent={props.onEvent} />}
    </Each>
  );
}
