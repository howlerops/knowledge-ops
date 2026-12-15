import { List, resource, Text, View } from "nsh";
import { api, describeError } from "../api";
import type { Question } from "../api";
import { Button } from "../ui/Button";
import { Chip, Empty, Skeleton } from "../ui/Parts";
import { Column } from "../ui/Parts";
import { PageHeader, underChrome, useLargeTitle } from "../ui/Page";
import { ErrorLine } from "../ui/Text";
import { ensureConflicts, openConflicts } from "../state/shell";
import { startOn } from "./Interview";

/** A question that targets a claim in an open conflict came from a disagreement. */
function fromDisagreement(q: Question): boolean {
  return typeof q.target === "string" && openConflicts().some((c) => c.claims.some((k) => k.id === q.target));
}

export function Questions() {
  ensureConflicts(); // for the "From a disagreement" chip
  const items = resource(() => api.questions());
  const rows = () => items() ?? [];
  const title = useLargeTitle();
  const under = underChrome();
  return (
    <View class="flex-1">
      <List
        each={rows()}
        keyExtractor={(q) => q.id}
        estimatedItemSize={64}
        class="flex-1"
        style={under.style}
        contentStyle={under.contentStyle}
        onScroll={title.onScroll}
        header={
          <Column class="gap-6 pb-4 pt-4">
            <PageHeader
              title="Open questions"
              description="Ranked by how much answering them would help the company know more."
            />
            <ErrorLine message={items.error() ? describeError(items.error()) : null} onRetry={() => void items.refetch()} />
            <If when={items.state() === "pending" || items.state() === "unresolved"}>
              <Skeleton rows={4} />
            </If>
            <If when={items.state() === "ready" && rows().length === 0}>
              <Empty icon="help" title="Nothing waiting to be asked">
                <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
                  Questions the assistant could not answer show up here, so someone can.
                </Text>
              </Empty>
            </If>
          </Column>
        }
      >
        {(q) => (
          <View class="items-center px-4">
            <View
              class="w-full flex-row items-center gap-4 border-b border-border py-3"
              style={{ maxWidth: 760 }}
            >
              <View class="flex-1 gap-2">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{q().text}</Text>
                <If when={fromDisagreement(q())}>
                  <Chip label="From a disagreement" icon="scale" tone="warn" />
                </If>
              </View>
              <Button
                label="Answer this"
                variant="secondary"
                small
                accessibilityLabel={`Answer this: ${q().text}`}
                onPress={() => startOn(q().text)}
              />
            </View>
          </View>
        )}
      </List>
    </View>
  );
}
