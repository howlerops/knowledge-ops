import { effect, keymap, signal, View } from "nsh";
import type { InputRef } from "nsh";
import { Button as BaseButton, Input, Toggle } from "nsh/base";
import { composition } from "../state/composing";
import { prefs } from "../state/custom";
import { focusRequest } from "../state/shell";
import { FOCUS } from "./Button";
import { Icon } from "./Icon";
import { LAYOUT } from "./tokens";
import { TC } from "./motion";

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
  /** Take the keyboard focus when the composer appears. */
  autoFocus?: boolean;
}) {
  let input: InputRef | undefined;
  const ime = composition();
  const send = ime.guard(() => props.onSend());
  const height = signal(LINE);
  let first = true;
  effect(() => {
    focusRequest();
    if (first) {
      first = false;
      if (!props.autoFocus) return;
    }
    setTimeout(() => input?.focus(), 0);
  });
  // With "Enter sends" off (a setting), Enter breaks the line and Mod+Enter sends from the box.
  const focused = signal(false);
  keymap.bind("mod+enter", () => (focused() && !prefs().send_on_enter ? send() : undefined), { scope: "app", when: "always" });
  const canSend = () => props.value.trim() !== "" && !props.disabled;
  return (
    <View
      class={`w-full flex-row items-end gap-2 rounded-(--radius-composer) border bg-surface p-2 shadow-float dark:shadow-float-dark ${
        props.lock?.on ? "border-warn" : "border-border focus-within:border-accent"
      }`}
      style={{ maxWidth: LAYOUT.column }}
    >
      <If when={props.lock}>
        {(lock) => (
          <Toggle
            pressed={lock().on}
            onChange={({ pressed }) => lock().onToggle(pressed)}
            accessibilityLabel="Confidential"
            class={`h-8 w-8 items-center justify-center rounded-full ${TC()} aria-pressed:bg-warn-soft hover:bg-surface-2 ${FOCUS}`}
          >
            <Icon name="lock" tone={lock().on ? "warn" : "text-2"} />
          </Toggle>
        )}
      </If>
      <Input
        ref={input}
        multiline
        scrollbar={false}
        accessibilityLabel={props.accessibilityLabel}
        placeholder={props.placeholder}
        value={props.value}
        submitBehavior={prefs().send_on_enter ? "submit" : "newline"}
        onFocus={() => focused.set(true)}
        onBlur={() => focused.set(false)}
        onChange={({ value }) => props.onChange(value)}
        onSubmit={send}
        onCompositionChange={ime.onCompositionChange}
        onContentSizeChange={({ size }) => height.set(Math.min(LINE * MAX_LINES, Math.max(LINE, Math.ceil(size.height))))}
        class="min-w-0 flex-1 bg-transparent px-2 py-1 text-(length:--fs-compose) leading-(--lh-compose) text-text placeholder:text-text-2"
        style={{ height: height() + 8 }}
      />
      <If
        when={props.running}
        else={
          <BaseButton
            onPress={send}
            disabled={!canSend()}
            accessibilityLabel="Send"
            class={`h-8 w-8 items-center justify-center rounded-full ${TC()} ${FOCUS} ${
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
  );
}
