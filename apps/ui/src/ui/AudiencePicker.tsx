import { safeArea, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, Input, Popover, Sheet } from "nsh/base";
import { composition } from "../state/composing";
import { narrow, touchMin } from "../state/shell";
import { FOCUS, IconButton } from "./Button";
import { Icon } from "./Icon";
import { Chip } from "./Parts";
import { material } from "./Glass";
import { TC } from "./motion";

// One "Share" control for every place the app shares something with a team (spec 0203): a button that opens a popover under
// it on a wide window and a sheet from the bottom on a phone, with a searchable list of the audiences to pick from and a check
// on those that already have it. The current audience shows as chips beside the button. The control carries no sharing rules:
// a screen says what each row is, which are on, and what a press on a row does.

export interface AudienceOption {
  id: string;
  /** What the row says: "Sales team", "Everyone in the company". */
  label: string;
  /** Already shared with: drawn with a check and takes no press (sharing here only widens; there is no call that takes it back). */
  on: boolean;
  /** Said for assistive technology and on the row for one that is on ("Can see it"). */
  onHint?: string;
}

/** A label as it starts a line: "the Sales team" is "The Sales team". */
const sentence = (label: string) => label.charAt(0).toUpperCase() + label.slice(1);

function Row(props: { option: AudienceOption; verb: string; onPick: (id: string) => void }) {
  const o = () => props.option;
  // A row that can be picked looks like a button (an edge at 3:1, a "Share" label in the accent at its end), so it
  // reads as something to tap on a phone and not as a line of text; one that already has it is plain, with a check.
  return (
    <BaseButton
      onPress={() => props.onPick(o().id)}
      disabled={o().on}
      accessibilityLabel={o().on ? `${o().label}, ${o().onHint ?? "has it"}` : `${props.verb} ${o().label}`}
      class={`min-h-11 flex-row items-center gap-3 rounded-(--radius-control) px-3 py-2 ${TC()} ${FOCUS} ${
        o().on ? "" : "border border-control bg-surface hover:bg-surface-2 active:bg-surface-2"
      }`}
    >
      <View class="w-5 items-center">
        <Icon name={o().on ? "check" : "users"} tone={o().on ? "accent" : "text-2"} />
      </View>
      <Text class={`min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) ${o().on ? "font-medium text-text" : "text-text"}`}>{sentence(o().label)}</Text>
      <If when={o().on}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{o().onHint ?? "Has it"}</Text>
      </If>
      <If when={!o().on}>
        <View class="flex-row items-center gap-1">
          <Icon name="plus" tone="accent" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-accent">Share</Text>
        </View>
      </If>
    </BaseButton>
  );
}

function Panel(props: {
  title: string;
  hint?: string;
  options: AudienceOption[];
  verb: string;
  searchLabel: string;
  query: () => string;
  setQuery: (q: string) => void;
  onPick: (id: string) => void;
  onClose: () => void;
  sheet: boolean;
}) {
  const ime = composition();
  const shown = () => {
    const q = props.query().trim().toLowerCase();
    return q === "" ? props.options : props.options.filter((o) => o.label.toLowerCase().includes(q));
  };
  return (
    <View class="gap-3 px-4 pb-4 pt-3" role="group" accessibilityLabel={props.title}>
      <View class="flex-row items-start gap-2">
        <View class="min-w-0 flex-1 gap-1">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
            {props.title}
          </Text>
          <If when={props.hint}>{(h) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{h()}</Text>}</If>
        </View>
        <If when={props.sheet}>
          <IconButton icon="close" label="Close" onPress={props.onClose} />
        </If>
      </View>
      <View class="h-11 flex-row items-center gap-2 rounded-(--radius-control) border border-control bg-surface px-3 focus-within:border-accent">
        <Icon name="search" tone="text-2" />
        <Input
          accessibilityLabel={props.searchLabel}
          placeholder={props.searchLabel}
          value={props.query()}
          onChange={({ value }) => props.setQuery(value)}
          onCompositionChange={ime.onCompositionChange}
          class="min-w-0 flex-1 bg-transparent text-(length:--fs-ui) leading-(--lh-ui) text-text placeholder:text-text-2"
        />
      </View>
      <View style={{ maxHeight: props.sheet ? 320 : 280 }}>
        <Scroll>
          <View role="list" class="gap-2">
            <Each of={shown()} key={(o) => o.id}>
              {(o) => <Row option={o()} verb={props.verb} onPick={props.onPick} />}
            </Each>
            <If when={shown().length === 0}>
              <Text class="px-3 py-2 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`Nothing matches "${props.query().trim()}".`}</Text>
            </If>
          </View>
        </Scroll>
      </View>
      <If when={props.sheet}>
        <View style={{ height: Math.round(safeArea().bottom) }} />
      </If>
    </View>
  );
}

/**
 * The control: a "Share" button and, beside it, the audience as chips. A press on a row that is not on calls `onPick` and
 * closes the list (a screen that asks "are you sure" first does so after it).
 */
export function AudiencePicker(props: {
  /** The list's title: "Share this file". */
  title: string;
  hint?: string;
  /** The button: "Share". */
  label?: string;
  options: AudienceOption[];
  /** The chips beside the button: who has it now. */
  audience?: string[];
  /** The start of a row's accessible name: "Share with" (then the row's label). */
  verb?: string;
  searchLabel?: string;
  disabled?: boolean;
  onPick: (id: string) => void;
}) {
  const open = signal(false);
  const query = signal("");
  const label = () => props.label ?? "Share";
  const close = () => {
    open.set(false);
    query.set("");
  };
  const set = (e: { open: boolean }) => {
    if (e.open && props.disabled) return;
    open.set(e.open);
    if (!e.open) query.set("");
  };
  const pick = (id: string) => {
    close();
    props.onPick(id);
  };
  const panel = (sheet: boolean) => (
    <Panel
      title={props.title}
      hint={props.hint}
      options={props.options}
      verb={props.verb ?? "Share with"}
      searchLabel={props.searchLabel ?? "Search teams"}
      query={() => query()}
      setQuery={(q) => query.set(q)}
      onPick={pick}
      onClose={close}
      sheet={sheet}
    />
  );
  const button = (
    <View
      role="button"
      focusable
      accessibilityLabel={label()}
      class={`h-(--control-h) flex-none flex-row items-center gap-2 rounded-(--radius-pill) border border-control bg-surface px-4 ${TC()} hover:bg-surface-2 ${FOCUS} ${props.disabled ? "opacity-50" : ""}`}
      style={{ minHeight: touchMin() }}
      onPress={narrow() ? () => !props.disabled && open.set(true) : undefined}
    >
      <Icon name="share" tone="text" />
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{label()}</Text>
    </View>
  );
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <If when={!narrow()}>
        <Popover
          open={open()}
          onOpenChange={set}
          placement="bottom"
          align="start"
          offset={8}
          trigger={button}
          popupClass={`w-[360px] rounded-(--radius-card) shadow-float dark:shadow-float-dark ${material("strong")}`}
        >
          {panel(false)}
        </Popover>
      </If>
      <If when={narrow()}>
        {button}
        <Sheet
          open={open()}
          side="bottom"
          onOpenChange={set}
          accessibilityLabel={props.title}
          popupClass={`w-full rounded-t-(--radius-card) ${material("strong")}`}
          backdropClass="bg-text/30"
        >
          {panel(true)}
        </Sheet>
      </If>
      <Each of={props.audience ?? []} key={(a) => a}>
        {(a) => (
          <View class="self-center">
            <Chip label={a()} icon="users" />
          </View>
        )}
      </Each>
    </View>
  );
}
