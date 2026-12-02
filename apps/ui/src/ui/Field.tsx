import { Text, View } from "nsh";
import { Input } from "nsh/base";
import { composition } from "../state/composing";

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
}) {
  const ime = composition();
  const submit = ime.guard(() => props.onSubmit?.());
  return (
    <View class="gap-2">
      <If when={!props.hideLabel}>
        <Text class="text-meta font-medium text-text-2">{props.label}</Text>
      </If>
      <Input
        accessibilityLabel={props.label}
        value={props.value}
        placeholder={props.placeholder}
        masked={props.masked}
        multiline={props.multiline}
        submitBehavior={props.multiline ? "newline" : "submit"}
        onChange={({ value }) => props.onChange(value)}
        onCompositionChange={ime.onCompositionChange}
        onSubmit={submit}
        class={`rounded-control border border-border bg-surface px-3 text-ui text-text placeholder:text-text-2 focus:border-accent focus-visible:ring-2 focus-visible:ring-accent ${
          props.multiline ? (props.compact ? "min-h-16 py-2" : "min-h-24 py-2") : "h-9"
        }`}
      />
    </View>
  );
}
