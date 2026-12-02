import { List, resource, Text, View } from "nsh";
import { api, describeError } from "../api";
import { Button } from "../ui/Button";
import { ErrorLine, Heading, Muted } from "../ui/Text";

/** "system", or the single key and value of { person: id } style objects. */
export function who(v: unknown): string {
  if (typeof v === "string") return v;
  if (v && typeof v === "object") {
    const entries = Object.entries(v as Record<string, unknown>);
    if (entries.length > 0) {
      const [k, val] = entries[0];
      return typeof val === "string" ? `${k} ${val}` : k;
    }
  }
  return "unknown";
}

export function Ledger() {
  const commits = resource(() => api.ledger(200));
  return (
    <View class="flex-1 gap-3 p-4">
      <Heading>Ledger</Heading>
      <Muted>The newest commits first. Time, who acted, why, and what changed.</Muted>
      <View class="flex-row">
        <Button label="Refresh" variant="secondary" onPress={() => void commits.refetch()} />
      </View>
      <ErrorLine message={commits.error() ? describeError(commits.error()) : null} />
      <List each={commits() ?? []} keyExtractor={(c) => c.id} estimatedItemSize={48} class="flex-1">
        {(c) => (
          <View class="border-b border-border py-2">
            <Text class="text-foreground">{c().message}</Text>
            <Text class="text-xs text-muted-foreground">
              {`${c().at} · actor ${who(c().actor)} · cause ${who(c().cause)}`}
            </Text>
          </View>
        )}
      </List>
    </View>
  );
}
