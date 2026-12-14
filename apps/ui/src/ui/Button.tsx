import { Text } from "nsh";
import { Button as BaseButton, Toggle } from "nsh/base";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import type { Tone } from "./tokens";
import { TC } from "./motion";
import { touchMin, touchUi } from "../state/shell";

export type ButtonVariant = "primary" | "secondary" | "ghost";

const VARIANT: Record<ButtonVariant, { box: string; text: string; tone: Tone }> = {
  primary: { box: "bg-accent-fill hover:opacity-90 active:opacity-80", text: "text-on-accent", tone: "on-accent" },
  secondary: {
    box: "border border-control bg-surface hover:bg-surface-2 active:bg-surface-2",
    text: "text-text",
    tone: "text",
  },
  ghost: { box: "hover:bg-surface-2 active:bg-surface-2", text: "text-text-2", tone: "text-2" },
};

/** Every focusable thing draws the same 2px accent ring when the keyboard is on it. */
export const FOCUS = "focus-visible:ring-2 focus-visible:ring-accent";

/** A text button, 36 tall (32 when `small`), with an optional leading icon. */
export function Button(props: {
  label: string;
  onPress: () => void;
  variant?: ButtonVariant;
  icon?: IconName;
  small?: boolean;
  disabled?: boolean;
  busy?: boolean;
  /** Defaults to `label`; give a longer one when several buttons share a label. */
  accessibilityLabel?: string;
}) {
  const v = () => VARIANT[props.variant ?? "primary"];
  return (
    <BaseButton
      onPress={props.onPress}
      disabled={props.disabled || props.busy}
      busy={props.busy}
      style={{ minHeight: touchMin() }}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      class={`flex-row items-center justify-center gap-2 rounded-(--radius-pill) px-4 ${TC()} ${FOCUS} ${
        props.small ? "h-(--control-h-sm)" : "h-(--control-h)"
      } ${v().box} ${props.disabled || props.busy ? "opacity-50" : ""}`}
    >
      <If when={props.icon}>{(n) => <Icon name={n()} tone={v().tone} />}</If>
      <Text class={`text-(length:--fs-ui) leading-(--lh-ui) font-medium ${v().text}`}>{props.label}</Text>
    </BaseButton>
  );
}

/** A square icon-only button (32), for quiet actions. */
export function IconButton(props: {
  icon: IconName;
  label: string;
  onPress: () => void;
  tone?: Tone;
  disabled?: boolean;
  selected?: boolean;
}) {
  return (
    <BaseButton
      onPress={props.onPress}
      disabled={props.disabled}
      selected={props.selected}
      style={touchUi() ? { width: 44, height: 44 } : undefined}
      accessibilityLabel={props.label}
      class={`h-(--control-h-sm) w-(--control-h-sm) items-center justify-center rounded-(--radius-pill) ${TC()} hover:bg-surface-2 active:bg-surface-2 ${FOCUS} ${
        props.disabled ? "opacity-50" : ""
      } ${props.selected ? "bg-accent-soft" : ""}`}
    >
      <Icon name={props.icon} tone={props.selected ? "accent" : (props.tone ?? "text-2")} />
    </BaseButton>
  );
}

/** A text-only button for a quiet action inside a card ("Dismiss", "This is wrong"). */
export function TextButton(props: {
  label: string;
  onPress: () => void;
  accessibilityLabel?: string;
  tone?: "accent" | "quiet";
  icon?: IconName;
  disabled?: boolean;
  /** 13-point text, for actions inside a small card. */
  meta?: boolean;
}) {
  const accent = () => props.tone === "accent";
  return (
    <BaseButton
      onPress={props.onPress}
      disabled={props.disabled}
      style={{ minHeight: touchMin() }}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      class={`h-(--control-h-sm) flex-row items-center gap-1 self-start rounded-(--radius-pill) px-2 ${TC()} hover:bg-surface-2 active:bg-surface-2 ${FOCUS} ${
        props.disabled ? "opacity-50" : ""
      }`}
    >
      <If when={props.icon}>{(n) => <Icon name={n()} tone={accent() ? "accent" : "text-2"} />}</If>
      <Text class={`${props.meta ? "text-(length:--fs-meta) leading-(--lh-meta)" : "text-(length:--fs-ui) leading-(--lh-ui)"} font-medium ${accent() ? "text-accent" : "text-text-2"}`}>{props.label}</Text>
    </BaseButton>
  );
}

/** A pill toggle with a lock: marks something confidential (warn tones when on). */
export function LockToggle(props: {
  on: boolean;
  onChange: (on: boolean) => void;
  accessibilityLabel: string;
  label?: string;
}) {
  return (
    <Toggle
      pressed={props.on}
      onChange={({ pressed }) => props.onChange(pressed)}
      accessibilityLabel={props.accessibilityLabel}
      style={{ minHeight: touchMin(32) }}
      class={`h-(--control-h-sm) flex-row items-center gap-2 rounded-full border px-3 ${TC()} hover:bg-surface-2 ${FOCUS} ${
        props.on ? "border-warn bg-warn-soft" : "border-control"
      }`}
    >
      <Icon name="lock" tone={props.on ? "warn" : "text-2"} />
      <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${props.on ? "font-medium text-warn" : "text-text-2"}`}>{props.label ?? "Confidential"}</Text>
    </Toggle>
  );
}
