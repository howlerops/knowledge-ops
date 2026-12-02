import { Text, View } from "nsh";
import { Input } from "nsh/base";
import { composition } from "../state/composing";

/** A labelled text box. Enter submits unless an IME composition is open. */
export function Field(props: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  onSubmit?: () => void;
  placeholder?: string;
  masked?: boolean;
  multiline?: boolean;
}) {
  const ime = composition();
  const submit = ime.guard(() => props.onSubmit?.());
  return (
    <View class="gap-1">
      <Text class="text-sm font-medium text-foreground">{props.label}</Text>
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
        class={`rounded-(--radius) border border-input px-3 py-1.5 text-sm text-foreground ${props.multiline ? "min-h-24" : "h-8"}`}
      />
    </View>
  );
}
