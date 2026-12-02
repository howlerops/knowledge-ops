import { Text } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import type { Tone } from "./tokens";

export type ButtonVariant = "primary" | "secondary" | "ghost";

const VARIANT: Record<ButtonVariant, { box: string; text: string; tone: Tone }> = {
  primary: { box: "bg-accent hover:opacity-90 active:opacity-80", text: "text-on-accent", tone: "on-accent" },
  secondary: {
    box: "border border-border bg-surface hover:bg-surface-2 active:bg-surface-2",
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
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      class={`flex-row items-center justify-center gap-2 rounded-control px-4 transition-colors duration-120 ${FOCUS} ${
        props.small ? "h-8" : "h-9"
      } ${v().box} ${props.disabled || props.busy ? "opacity-50" : ""}`}
    >
      <If when={props.icon}>{(n) => <Icon name={n()} tone={v().tone} />}</If>
      <Text class={`text-ui font-medium ${v().text}`}>{props.label}</Text>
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
      accessibilityLabel={props.label}
      class={`h-8 w-8 items-center justify-center rounded-control transition-colors duration-120 hover:bg-surface-2 active:bg-surface-2 ${FOCUS} ${
        props.disabled ? "opacity-50" : ""
      }`}
    >
      <Icon name={props.icon} tone={props.tone ?? "text-2"} />
    </BaseButton>
  );
}
