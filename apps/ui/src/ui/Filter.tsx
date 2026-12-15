import { signal, Text, View } from "nsh";
import { Button as BaseButton, Input, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { composition } from "../state/composing";
import { fieldText } from "../state/shell";
import { FOCUS } from "./Button";
import { Icon } from "./Icon";
import { TC } from "./motion";

// The pieces of a filter bar (spec 0183): a pill that opens a menu of choices, the chip that says
// a filter is on, and a search box with a clear control. They carry no list logic; a screen
// gives them the choices and hears what was chosen.

export interface FilterChoice {
  id: string;
  label: string;
}

/**
 * A compact pill that shows its filter and its current value ("Type: PDF") and opens a menu of
 * choices. With a value it is drawn selected. `multiple` lets several choices be on at once (the
 * menu stays open while they are picked, and its first row, `anyLabel`, takes them all off).
 *
 * Nsh's own `Menu`: a popup under the pill on a wide screen, a sheet from the bottom on a phone.
 * Return, Space or Down on the pill opens it; Up and Down move; Escape closes; each row is a
 * radio or a checkbox menu item that says whether it is on.
 */
export function FilterPill(props: {
  /** "Type": the filter's name; the pill's label and the menu's title. */
  name: string;
  /** The value to show after the name; null while the filter is off (the pill then shows the name alone). */
  summary: string | null;
  /** Shows the summary even when `selected` is not set: a sort order always has one. */
  alwaysValue?: boolean;
  choices: FilterChoice[];
  /** The ids that are on. For one choice, the one id (the default's included). */
  selected: string[];
  /** Drawn as selected (a value that is not the default). */
  active: boolean;
  multiple?: boolean;
  /** With `multiple`: the first row, which clears the choice ("Any type"). */
  anyLabel?: string;
  /** What is chosen now: the ids that should be on after it. */
  onChange: (ids: string[]) => void;
  /** Where the menu lines up with the pill. */
  align?: "start" | "end";
  /** The words drawn on the pill when they should be fewer than its label (a phone's Sort: "Sort"); the label stays full for assistive technology. */
  shown?: string | null;
}) {
  const open = signal(false);
  const on = (id: string) => props.selected.includes(id);
  const label = () => (props.summary === null ? props.name : `${props.name}: ${props.summary}`);
  const choose = (id: string) => {
    if (!props.multiple) {
      props.onChange([id]);
    } else if (id === "") {
      props.onChange([]);
    } else {
      props.onChange(on(id) ? props.selected.filter((x) => x !== id) : [...props.selected, id]);
    }
  };
  const rows = (): { id: string; label: string; on: boolean }[] => {
    const list = props.choices.map((c) => ({ id: c.id, label: c.label, on: on(c.id) }));
    return props.multiple && props.anyLabel ? [{ id: "", label: props.anyLabel, on: props.selected.length === 0 }, ...list] : list;
  };
  const trigger = (
    <View
      role="button"
      focusable
      accessibilityLabel={label()}
      class={`h-(--control-h) flex-none flex-row items-center gap-1 rounded-full border pl-3 pr-2 ${TC()} ${FOCUS} ${
        props.active ? "border-accent bg-accent-soft" : open() ? "border-control bg-surface-2" : "border-control bg-surface hover:bg-surface-2"
      }`}
    >
      <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${props.active ? "font-medium text-accent" : "text-text-2"}`} style={{ numberOfLines: 1 }}>
        {props.shown ?? label()}
      </Text>
      <Icon name="chevron-down" tone={props.active ? "accent" : "text-2"} />
    </View>
  );
  return (
    <Menu
      align={props.align ?? "start"}
      offset={6}
      onOpenChange={(e) => open.set(e.open)}
      trigger={trigger}
      popupClass="min-w-56 rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
    >
      <Text class="px-3 pb-1 pt-2 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2" role="header">
        {props.name}
      </Text>
      <Each of={rows()} key={(r) => r.id}>
        {(r) => (
          <MenuItem
            role={props.multiple && r().id !== "" ? "menuitemcheckbox" : "menuitemradio"}
            checked={r().on}
            closeOnSelect={!props.multiple || r().id === ""}
            accessibilityLabel={r().label}
            onSelect={() => choose(r().id)}
            class="h-10 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
          >
            <View class="w-4 items-center">
              <If when={r().on}>
                <Icon name="check" tone="accent" />
              </If>
            </View>
            <Text class={`flex-1 text-(length:--fs-ui) leading-(--lh-ui) ${r().on ? "font-medium text-text" : "text-text"}`}>{r().label}</Text>
          </MenuItem>
        )}
      </Each>
      <If when={props.multiple}>
        <MenuSeparator class="my-1 h-px bg-border" />
        <MenuItem
          accessibilityLabel="Done"
          onSelect={() => undefined}
          class="h-10 flex-row items-center justify-end rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
        >
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-accent">Done</Text>
        </MenuItem>
      </If>
    </Menu>
  );
}

/** A filter that is on, with an (x) that takes it off: pressing anywhere on the chip does. */
export function FilterChip(props: { label: string; onRemove: () => void }) {
  return (
    <BaseButton
      onPress={props.onRemove}
      accessibilityLabel={`Remove filter: ${props.label}`}
      class={`h-7 flex-row items-center gap-1 rounded-full bg-surface-2 pl-3 pr-2 ${TC()} hover:bg-border ${FOCUS}`}
    >
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text" style={{ numberOfLines: 1 }}>
        {props.label}
      </Text>
      <Icon name="close" tone="text-2" size={14} />
    </BaseButton>
  );
}

/**
 * A search box: the field, a magnifier in front and, while it holds text, an (x) that empties it.
 * Enter submits unless an IME composition is open (as `Field`).
 */
export function SearchBox(props: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  onSubmit: () => void;
  onClear: () => void;
  placeholder?: string;
}) {
  const ime = composition();
  const submit = ime.guard(() => props.onSubmit());
  return (
    <View class="relative">
      <Input
        accessibilityLabel={props.label}
        value={props.value}
        placeholder={props.placeholder}
        submitBehavior="submit"
        onChange={({ value }) => props.onChange(value)}
        onCompositionChange={ime.onCompositionChange}
        onSubmit={submit}
        class={`h-(--control-h) rounded-(--radius-control) border border-control bg-surface pl-9 pr-10 ${fieldText()} text-text placeholder:text-text-2 focus:border-accent focus-visible:ring-2 focus-visible:ring-accent`}
      />
      <View class="absolute left-3 top-0 h-(--control-h) justify-center" style={{ pointerEvents: "none" }}>
        <Icon name="search" tone="text-2" />
      </View>
      <If when={props.value !== ""}>
        <BaseButton
          onPress={props.onClear}
          accessibilityLabel="Clear search"
          class={`absolute right-1 top-0 h-(--control-h) w-9 items-center justify-center rounded-(--radius-control) ${TC()} hover:bg-surface-2 ${FOCUS}`}
        >
          <Icon name="close" tone="text-2" />
        </BaseButton>
      </If>
    </View>
  );
}
