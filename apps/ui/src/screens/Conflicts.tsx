import { resource, Scroll, signal, Text, View } from "nsh";
import { api, describeError } from "../api";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { ErrorLine, Heading, Muted } from "../ui/Text";

// Per-conflict drafts and errors are data keyed by conflict id.
const notes = signal<Record<string, string>>({});
const errors = signal<Record<string, string>>({});
const resolving = signal<string | null>(null);
const lastResolved = signal<string | null>(null);

const percent = (p: number) => `${Math.round(p * 100)}%`;

function setKey(sig: typeof notes, id: string, value: string | null) {
  sig.update((m) => {
    const next = { ...m };
    if (value === null) delete next[id];
    else next[id] = value;
    return next;
  });
}

export function Conflicts() {
  const list = resource(() => api.conflicts());

  async function resolve(id: string, winner: string | null) {
    if (resolving() !== null) return;
    resolving.set(id);
    setKey(errors, id, null);
    try {
      const done = await api.resolveConflict(id, winner, notes()[id] ?? "");
      setKey(notes, id, null);
      lastResolved.set(`Resolved conflict ${id} (${winner === null ? "both stand" : "winner chosen"}, commit ${done.commit}).`);
      await list.refetch();
    } catch (e) {
      setKey(errors, id, describeError(e));
    } finally {
      resolving.set(null);
    }
  }

  return (
    <View class="flex-1 gap-3 p-4">
      <Heading>Conflicts</Heading>
      <Muted>Statements that disagree. Choose the one that holds, or say both stand.</Muted>
      <View class="flex-row">
        <Button label="Refresh" variant="secondary" onPress={() => void list.refetch()} />
      </View>
      <If when={lastResolved()}>{(t) => <Text class="text-sm text-foreground">{t()}</Text>}</If>
      <ErrorLine message={list.error() ? describeError(list.error()) : null} />
      <If when={list.state() === "ready" && (list() ?? []).length === 0}>
        <Muted>No open conflicts.</Muted>
      </If>
      <Scroll class="flex-1">
        <View class="gap-4">
          <Each of={list() ?? []} key={(c) => c.id}>
            {(c) => (
              <View class="gap-2 rounded-(--radius) border border-border p-3">
                <Text class="font-medium text-foreground">{c().summary}</Text>
                <Each of={c().claims} key={(k) => k.id}>
                  {(k) => (
                    <View class="gap-1">
                      <Text class="text-foreground">{k().statement}</Text>
                      <Text class="text-xs text-muted-foreground">{`${percent(k().probability)} · ${k().kind}`}</Text>
                      <View class="flex-row">
                        <Button
                          label="This one holds"
                          variant="secondary"
                          accessibilityLabel={`Winner: ${k().statement}`}
                          disabled={resolving() !== null}
                          onPress={() => void resolve(c().id, k().id)}
                        />
                      </View>
                    </View>
                  )}
                </Each>
                <Field
                  label="Note"
                  value={notes()[c().id] ?? ""}
                  onChange={(v) => setKey(notes, c().id, v)}
                />
                <View class="flex-row">
                  <Button
                    label="Both stand"
                    accessibilityLabel={`Both stand: ${c().summary}`}
                    disabled={resolving() !== null}
                    onPress={() => void resolve(c().id, null)}
                  />
                </View>
                <ErrorLine message={errors()[c().id] ?? null} />
              </View>
            )}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}
