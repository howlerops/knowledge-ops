import { Text, View } from "nsh";
import type { JSX } from "nsh";
import { Icon } from "./Icon";

export function Muted(props: { children: JSX.Element }) {
  return <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{props.children}</Text>;
}

/** An error that stays on screen until the next attempt. */
export function ErrorLine(props: { message: string | null }) {
  return (
    <If when={props.message}>
      {(m) => (
        <View role="alert" class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="alert" tone="danger" />
          </View>
          <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-danger">{m()}</Text>
        </View>
      )}
    </If>
  );
}
