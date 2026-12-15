import { Text, View } from "nsh";
import type { JSX } from "nsh";
import { Icon } from "./Icon";
import { Button } from "./Button";

export function Muted(props: { children: JSX.Element }) {
  return <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{props.children}</Text>;
}

/**
 * An error that stays on screen until the next attempt. With `onRetry` (a list or a page that failed to load, spec 0219)
 * it offers Try again under the words.
 */
export function ErrorLine(props: { message: string | null; onRetry?: () => void; retryLabel?: string }) {
  return (
    <If when={props.message}>
      {(m) => (
        <View role="alert" class="gap-2">
          <View class="flex-row items-start gap-2">
            <View class="pt-0.5">
              <Icon name="alert" tone="danger" />
            </View>
            <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-danger">{m()}</Text>
          </View>
          <If when={props.onRetry}>
            {(retry) => (
              <View class="flex-row">
                <Button label="Try again" variant="secondary" small icon="retry" accessibilityLabel={props.retryLabel ?? "Try again"} onPress={() => retry()()} />
              </View>
            )}
          </If>
        </View>
      )}
    </If>
  );
}
