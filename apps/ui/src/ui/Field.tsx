import { Text, View } from "nsh";
import { Input } from "nsh/base";
import { composition } from "../state/composing";
import { touchMin } from "../state/shell";

/** A labelled text box, 36 tall. Enter submits unless an IME composition is open. */
export function Field(props: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  onSubmit?: () => void;
  placeholder?: string;
  masked?: boolean;
  multiline?: boolean;
  /** Hide the visible label (the control keeps it for screen readers). */
  hideLabel?: boolean;
  /** A shorter multi-line box (two lines). */
  compact?: boolean;
  /** Shown but not editable. */
  disabled?: boolean;
  /** A tall multi-line box (a JSON document). */
  tall?: boolean;
}) {
  const ime = composition();
  const submit = ime.guard(() => props.onSubmit?.());
  return (
    <View class="gap-2">
      <If when={!props.hideLabel}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">{props.label}</Text>
      </If>
      <Input
        accessibilityLabel={props.label}
        value={props.value}
        placeholder={props.placeholder}
        masked={props.masked}
        multiline={props.multiline}
        readonly={props.disabled}
        style={props.multiline ? undefined : { minHeight: touchMin() }}
        submitBehavior={props.multiline ? "newline" : "submit"}
        onChange={({ value }) => props.onChange(value)}
        onCompositionChange={ime.onCompositionChange}
        onSubmit={submit}
        class={`${props.multiline ? "rounded-(--radius-control)" : "rounded-(--radius-pill)"} border border-control bg-surface px-4 text-(length:--fs-ui) leading-(--lh-ui) text-text placeholder:text-text-2 focus:border-accent focus-visible:ring-2 focus-visible:ring-accent ${
          props.multiline ? (props.tall ? "min-h-72 py-2" : props.compact ? "min-h-16 py-2" : "min-h-24 py-2") : "h-(--control-h)"
        }`}
      />
    </View>
  );
}
