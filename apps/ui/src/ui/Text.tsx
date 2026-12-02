import { Text } from "nsh";
import type { JSX } from "nsh";

export function Heading(props: { children: JSX.Element }) {
  return <Text class="text-lg font-semibold text-foreground">{props.children}</Text>;
}

export function Muted(props: { children: JSX.Element }) {
  return <Text class="text-sm text-muted-foreground">{props.children}</Text>;
}

/** An error that stays on screen until the next attempt. */
export function ErrorLine(props: { message: string | null }) {
  return (
    <If when={props.message}>
      {(m) => (
        <Text role="alert" class="text-sm text-destructive">
          {m()}
        </Text>
      )}
    </If>
  );
}
