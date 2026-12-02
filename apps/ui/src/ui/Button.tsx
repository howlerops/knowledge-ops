import { Text } from "nsh";
import { Button as BaseButton } from "nsh/base";

export type ButtonVariant = "primary" | "secondary" | "nav" | "navActive";

const VARIANT: Record<ButtonVariant, { box: string; text: string }> = {
  primary: { box: "bg-primary", text: "text-primary-foreground" },
  secondary: { box: "border border-input bg-background", text: "text-foreground" },
  nav: { box: "bg-background", text: "text-muted-foreground" },
  navActive: { box: "bg-muted", text: "text-foreground font-semibold" },
};

export function Button(props: {
  label: string;
  onPress: () => void;
  variant?: ButtonVariant;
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
      class={`rounded-(--radius) px-3 py-1.5 active:opacity-80 ${v().box} ${props.disabled ? "opacity-50" : ""}`}
    >
      <Text class={`text-sm ${v().text}`}>{props.label}</Text>
    </BaseButton>
  );
}
