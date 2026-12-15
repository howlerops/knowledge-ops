import { Text, View } from "nsh";
import type { JSX } from "nsh";
import { Button as BaseButton, Menu, MenuItem, Tab, Tabs } from "nsh/base";
import { touchMin, touchUi } from "../state/shell";
import { FOCUS, IconButton } from "./Button";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import { TC } from "./motion";

// The part of a sheet or side panel that stays put while its body scrolls (the Vault item, spec 0195 and the 2026-12-11
// review): the name, its badges, one row of actions, an optional media preview, and the tabs. A phone keeps the sheet
// about one screen tall because only the selected tab's body scrolls under it.

/**
 * The fixed header: name and close, badges, one row of actions, what an action asks or says (`below`), then the optional
 * `preview` and the `tabs`. Nothing in it scrolls; the screen puts its body in a `Scroll` after it.
 */
export function SheetHeader(props: {
  title: string;
  onClose: () => void;
  closeLabel: string;
  /** Under the name: the sensitivity badge first, then anything else that says what the item is. */
  badges?: JSX.Element;
  /** One row of actions (it wraps on a very narrow screen rather than leave the screen). */
  actions?: JSX.Element;
  /** Under the actions: a confirmation an action asks for, or what it did. */
  below?: JSX.Element;
  /**
   * Optional media preview (a video player, spec 0214): drawn under the actions and above the tabs, in the part that
   * stays put. Leave it out and nothing is drawn.
   */
  preview?: JSX.Element | null;
  /** The tabs (`SheetTabs`); the body of the selected one follows the header. */
  tabs?: JSX.Element;
}) {
  return (
    <View class="gap-3 px-5 pt-3" role="group" accessibilityLabel="File header">
      <View class="flex-row items-start gap-3">
        <Text
          class="min-w-0 flex-1 pt-1 text-(length:--fs-title) leading-(--lh-title) font-semibold tracking-heading text-text"
          role="header"
          style={{ numberOfLines: 2 }}
        >
          {props.title}
        </Text>
        <IconButton icon="close" label={props.closeLabel} onPress={props.onClose} />
      </View>
      <If when={props.badges}>
        <View class="flex-row flex-wrap items-center gap-2">{props.badges}</View>
      </If>
      <If when={props.actions}>
        <View class="flex-row flex-wrap items-center gap-2" role="toolbar" accessibilityLabel="File actions">
          {props.actions}
        </View>
      </If>
      <If when={props.below}>
        <View class="gap-2">{props.below}</View>
      </If>
      <If when={props.preview !== undefined && props.preview !== null}>
        <View class="overflow-hidden rounded-(--radius-control)" role="region" accessibilityLabel="Preview">
          {props.preview}
        </View>
      </If>
      <If when={props.tabs} else={<View class="h-1" />}>
        {props.tabs}
      </If>
    </View>
  );
}

/**
 * An outlined action for the header's row: the look of a secondary button (a control edge at 3:1), at least 44 tall on a
 * phone, with less side padding so Open, Share, Download and "..." keep to one row on a 375-point phone. On a phone the
 * icon is left out for the same reason; the label always shows.
 */
export function ActionButton(props: { label: string; onPress: () => void; icon?: IconName; accessibilityLabel?: string; disabled?: boolean }) {
  return (
    <BaseButton
      onPress={props.onPress}
      disabled={props.disabled}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      style={{ minHeight: touchMin() }}
      class={`h-(--control-h) flex-row items-center justify-center gap-2 rounded-(--radius-pill) border border-control bg-surface px-3 ${TC()} hover:bg-surface-2 active:bg-surface-2 ${FOCUS} ${
        props.disabled ? "opacity-50" : ""
      }`}
    >
      <If when={props.icon && !touchUi() ? props.icon : null}>{(n) => <Icon name={n()} tone="text" />}</If>
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text" style={{ numberOfLines: 1 }}>
        {props.label}
      </Text>
    </BaseButton>
  );
}

export interface SheetTab {
  id: string;
  label: string;
}

/**
 * The tabs under a sheet's header: a row of equal tabs on a phone (each at least 44 tall), left-aligned on a wide window,
 * with a gold bar under the selected one and a hairline under the row. Built on nsh's `Tabs` (the arrow keys move between
 * them, Home and End jump), so screen readers hear a tab list.
 */
export function SheetTabs(props: { label: string; items: SheetTab[]; value: string; onChange: (id: string) => void }) {
  const wide = () => !touchUi();
  return (
    <View class="-mx-5 border-b border-border px-5">
      <Tabs
        accessibilityLabel={props.label}
        orientation="horizontal"
        class="flex-row gap-1"
        indicatorClass="bottom-0 mx-2 h-[3px] rounded-full bg-accent"
      >
        <Each of={props.items} key={(i) => i.id}>
          {(item) => (
            <Tab
              selected={props.value === item().id}
              onPress={() => props.onChange(item().id)}
              accessibilityLabel={item().label}
              style={{ minHeight: touchMin(40) }}
              class={`group h-10 items-center justify-center rounded-t-(--radius-control) px-4 ${wide() ? "" : "flex-1"} ${TC()} hover:bg-surface-2 ${FOCUS}`}
            >
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text-2 group-selected:text-text" style={{ numberOfLines: 1 }}>
                {item().label}
              </Text>
            </Tab>
          )}
        </Each>
      </Tabs>
    </View>
  );
}

export interface MoreAction {
  id: string;
  label: string;
  /** What screen readers say, when the label is not enough ("Erase Draft pricing.csv"). */
  accessibilityLabel?: string;
  icon: IconName;
  /** A destructive action: drawn in the danger colour. */
  danger?: boolean;
  onSelect: () => void;
}

/**
 * The "..." button at the end of an action row: a menu of the actions that are not on the row (a popup on a wide window, a
 * sheet on a phone). The trigger has a control edge and is at least 44 square on a phone.
 */
export function MoreActions(props: { label?: string; items: MoreAction[] }) {
  const size = () => (touchUi() ? 44 : 36);
  const trigger = (
    <View
      role="button"
      focusable
      accessibilityLabel={props.label ?? "More actions"}
      style={{ width: size(), height: size() }}
      class={`items-center justify-center rounded-(--radius-pill) border border-control bg-surface ${TC()} hover:bg-surface-2 ${FOCUS}`}
    >
      <Icon name="dots" tone="text" />
    </View>
  );
  return (
    <Menu
      align="end"
      offset={8}
      trigger={trigger}
      popupClass="min-w-56 rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
      backdropClass="bg-text/30"
    >
      <Each of={props.items} key={(i) => i.id}>
        {(item) => (
          <MenuItem
            onSelect={() => item().onSelect()}
            destructive={item().danger === true}
            accessibilityLabel={item().accessibilityLabel ?? item().label}
            style={{ minHeight: touchMin(40) }}
            class="h-10 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
          >
            <Icon name={item().icon} tone={item().danger ? "danger" : "text-2"} />
            <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${item().danger ? "text-danger" : "text-text"}`}>{item().label}</Text>
          </MenuItem>
        )}
      </Each>
    </Menu>
  );
}
