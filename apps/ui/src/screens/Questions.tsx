import { List, resource, Text, View } from "nsh";
import { api, describeError } from "../api";
import { Button } from "../ui/Button";
import { ErrorLine, Heading, Muted } from "../ui/Text";

export function Questions() {
  const items = resource(() => api.questions());
  return (
    <View class="flex-1 gap-3 p-4">
      <Heading>Questions</Heading>
      <Muted>Open questions, ranked by how much answering them would help.</Muted>
      <View class="flex-row">
        <Button label="Refresh" variant="secondary" onPress={() => void items.refetch()} />
      </View>
      <ErrorLine message={items.error() ? describeError(items.error()) : null} />
      <If when={items.state() === "ready" && (items() ?? []).length === 0}>
        <Muted>No open questions.</Muted>
      </If>
      <List each={items() ?? []} keyExtractor={(q) => q.id} estimatedItemSize={48} class="flex-1">
        {(q) => (
          <View class="border-b border-border py-2">
            <Text class="text-foreground">{q().text}</Text>
            <Text class="text-xs text-muted-foreground">
              {`score ${q().score.toFixed(2)} · priority ${q().priority} · ${q().status}`}
            </Text>
          </View>
        )}
      </List>
    </View>
  );
}
