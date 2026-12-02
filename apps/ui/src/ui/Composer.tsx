import { signal, Text, View } from "nsh";
import type { InputRef } from "nsh";
import { Button as BaseButton, Input, Toggle } from "nsh/base";
import { composition } from "../state/composing";
import { FOCUS } from "./Button";
import { Icon } from "./Icon";
import { LAYOUT } from "./tokens";

/** Eight lines of 24-point text, then the box scrolls. */
const LINE = 24;
const MAX_LINES = 8;

/**
 * The composer: a card with a growing text area (Enter sends, Shift+Enter breaks the
 * line, Enter during an IME composition never sends) and a round send button that becomes
 * a stop button while an answer is streaming. Used by Ask and by Interviews.
 */
export function Composer(props: {
  value: string;
  onChange: (value: string) => void;
  onSend: () => void;
  onStop?: () => void;
  running?: boolean;
  placeholder: string;
  accessibilityLabel: string;
  /** Interviews: a lock toggle at the left that marks the reply confidential. */
  lock?: { on: boolean; onToggle: (on: boolean) => void };
  disabled?: boolean;
  ref?: (input: InputRef) => void;
}) {
  const ime = composition();
  const send = ime.guard(() => props.onSend());
  const height = signal(LINE);
  const canSend = () => props.value.trim() !== "" && !props.disabled;
  return (
    <View
      class={`w-full gap-2 rounded-composer border bg-surface p-3 shadow-float dark:shadow-float-dark ${
        props.lock?.on ? "border-warn" : "border-border focus-within:border-accent"
      }`}
      style={{ maxWidth: LAYOUT.column }}
    >
      <Input
        ref={props.ref}
        multiline
        scrollbar={false}
        accessibilityLabel={props.accessibilityLabel}
        placeholder={props.placeholder}
        value={props.value}
        submitBehavior="submit"
        onChange={({ value }) => props.onChange(value)}
        onSubmit={send}
        onCompositionChange={ime.onCompositionChange}
        onContentSizeChange={({ size }) => height.set(Math.min(LINE * MAX_LINES, Math.max(LINE, Math.ceil(size.height))))}
        class="bg-transparent px-1 text-compose text-text placeholder:text-text-2"
        style={{ height: height() }}
      />
      <View class="flex-row items-center gap-2">
        <If when={props.lock}>
          {(lock) => (
            <Toggle
              pressed={lock().on}
              onChange={({ pressed }) => lock().onToggle(pressed)}
              accessibilityLabel="Confidential"
              class={`group h-8 flex-row items-center gap-2 rounded-full px-3 transition-colors duration-120 aria-pressed:bg-warn-soft hover:bg-surface-2 ${FOCUS}`}
            >
              <Icon name="lock" tone={lock().on ? "warn" : "text-2"} />
              <Text class="text-meta text-text-2 group-aria-pressed:text-warn">Confidential</Text>
            </Toggle>
          )}
        </If>
        <View class="flex-1" />
        <If
          when={props.running}
          else={
            <BaseButton
              onPress={send}
              disabled={!canSend()}
              accessibilityLabel="Send"
              class={`h-8 w-8 items-center justify-center rounded-full transition-colors duration-120 ${FOCUS} ${
                canSend() ? "bg-accent hover:opacity-90" : "bg-surface-2"
              }`}
            >
              <Icon name="send" tone={canSend() ? "on-accent" : "text-2"} />
            </BaseButton>
          }
        >
          <BaseButton
            onPress={() => props.onStop?.()}
            accessibilityLabel="Stop"
            class={`h-8 w-8 items-center justify-center rounded-full bg-accent hover:opacity-90 ${FOCUS}`}
          >
            <Icon name="stop" tone="on-accent" size={20} />
          </BaseButton>
        </If>
      </View>
    </View>
  );
}
