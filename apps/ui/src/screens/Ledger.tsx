import { effect, List, resource, Text, View } from "nsh";
import { Markdown } from "../ui/Markdown";
import { Tooltip } from "nsh/base";
import { ApiError, api, describeError } from "../api";
import type { LedgerCommit } from "../api";
import type { IconName } from "../ui/Icon";
import { Chip, Column, Empty, Skeleton } from "../ui/Parts";
import { ActivityChart, perDay } from "../ui/Activity";
import { PageHeader, underChrome, useLargeTitle } from "../ui/Page";
import { Button } from "../ui/Button";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { forbids } from "../state/session";
import { markRestricted } from "../state/shell";

/** The kind and the name inside a ledger actor or cause: "system", or { person: id }. */
export function kindAndName(v: unknown): { kind: string; name: string } {
  if (typeof v === "string") return { kind: v, name: v };
  if (v && typeof v === "object") {
    const entries = Object.entries(v as Record<string, unknown>);
    if (entries.length > 0) {
      const [k, val] = entries[0];
      return { kind: k, name: typeof val === "string" ? val : k };
    }
  }
  return { kind: "unknown", name: "unknown" };
}

const ACTOR_ICON: Record<string, IconName> = {
  person: "person",
  agent: "bot",
  connector: "plug",
  skill: "spark",
  system: "gear",
};

export function actorLabel(v: unknown): string {
  const { kind, name } = kindAndName(v);
  return kind === "system" ? "System" : name;
}

export function causeLabel(v: unknown): string {
  const { kind, name } = kindAndName(v);
  if (typeof v === "string") return v === "human" ? "Human" : v;
  return `${kind.charAt(0).toUpperCase()}${kind.slice(1)} ${name}`;
}

/** "just now", "5 min ago", "3 h ago", "2 d ago"; older than a month shows the date. */
export function relative(at: string, now: number = Date.now()): string {
  const t = Date.parse(at);
  if (Number.isNaN(t)) return at;
  const s = Math.max(0, Math.round((now - t) / 1000));
  if (s < 45) return "just now";
  if (s < 3600) return `${Math.max(1, Math.round(s / 60))} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  if (s < 30 * 86400) return `${Math.round(s / 86400)} d ago`;
  return at.slice(0, 10);
}

const absolute = (at: string) => at.replace("T", " ").replace(/\.\d+Z$|Z$/, " UTC");

function Row(props: { commit: LedgerCommit }) {
  const c = () => props.commit;
  const icon = (): IconName => ACTOR_ICON[kindAndName(c().actor).kind] ?? "gear";
  return (
    <View class="items-center px-4">
      <View class="w-full gap-2 border-b border-border py-3" style={{ maxWidth: LAYOUT.column }}>
        <Markdown text={c().message} size="ui" />
        <View class="flex-row flex-wrap items-center gap-2">
          <Chip label={actorLabel(c().actor)} icon={icon()} />
          <Chip label={causeLabel(c().cause)} />
          <View
            focusable
            accessibilityLabel={absolute(c().at)}
            tooltip={
              <Tooltip placement="top" class="rounded-(--radius-control) bg-text px-2 py-1">
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-bg">{absolute(c().at)}</Text>
              </Tooltip>
            }
          >
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{relative(c().at)}</Text>
          </View>
          <View class="flex-1" />
          <Text class="font-mono text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{c().id.slice(0, 8)}</Text>
        </View>
      </View>
    </View>
  );
}

export function Ledger() {
  // `/v1/me` says what the person can do, so a member is not sent to the server to be refused.
  const commits = resource(() => (forbids("merge") ? Promise.resolve<LedgerCommit[]>([]) : api.ledger(200)));
  const forbidden = () => {
    const e = commits.error();
    return forbids("merge") || (e instanceof ApiError && e.status === 403);
  };
  // The first 403 puts a lock on the sidebar row.
  effect(() => {
    if (forbidden()) markRestricted("ledger");
  });
  const rows = () => commits() ?? [];
  const title = useLargeTitle();
  const under = underChrome();
  return (
    <View class="flex-1">
      <List
        each={rows()}
        keyExtractor={(c) => c.id}
        estimatedItemSize={76}
        class="flex-1"
        style={under.style}
        contentStyle={under.contentStyle}
        onScroll={title.onScroll}
        header={
        <Column class="gap-6 pb-4 pt-4">
          <PageHeader
            title="Ledger"
            description="Every change to what the company knows: when, who or what acted, and why."
            actions={<Button label="Refresh" variant="secondary" icon="retry" small onPress={() => void commits.refetch()} />}
          />
          <If when={commits.state() === "pending" || commits.state() === "unresolved"}>
            <Skeleton rows={4} />
          </If>
          <If when={forbidden()}>
            <Empty icon="lock" title="The ledger is for leads and owners">
              <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
                Only people who can merge changes can read it. Ask a lead if you need to see how something came to be recorded.
              </Text>
            </Empty>
          </If>
          <ErrorLine message={commits.error() ? describeError(commits.error()) : null} />
          <If when={rows().length > 0 && !forbidden()}>
            <ActivityChart days={perDay(rows().map((c) => c.at), 14)} title="Changes, last 14 days" noun="changes" />
          </If>
          <If when={commits.state() === "ready" && rows().length === 0 && !forbidden()}>
            <Empty icon="book" title="Nothing recorded yet">
              <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Changes appear here as soon as the first one is made.</Text>
            </Empty>
          </If>
        </Column>
        }
      >
        {(c) => <Row commit={c()} />}
      </List>
    </View>
  );
}
