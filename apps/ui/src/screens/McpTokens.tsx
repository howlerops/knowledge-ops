// Tokens for AI tools (spec 0217): a person makes, sees and revokes their own tokens for MCP clients.
// A token is shown once, when it is made; the server keeps only its hash and accepts it on /mcp only.
import { Clipboard, signal, Text, View } from "nsh";
import { api, ApiError, describeError } from "../api";
import type { McpToken, McpTokenMade } from "../api";
import { Button, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Card, Empty, Skeleton } from "../ui/Parts";
import { Page } from "../ui/Page";
import { ErrorLine } from "../ui/Text";
import { toast } from "../ui/Toast";
import { relative } from "./Ledger";

const tokens = signal<McpToken[] | null>(null);
const loadError = signal<string | null>(null);
const name = signal("");
const busy = signal(false);
const actionError = signal<string | null>(null);
/** The token just made, shown once. */
const made = signal<McpTokenMade | null>(null);

function failure(e: unknown): string {
  if (e instanceof ApiError && e.code === "too_many_tokens") return "You already have ten tokens. Revoke one first.";
  if (e instanceof ApiError && e.status === 400) return "Give the token a name of up to 60 characters.";
  return describeError(e);
}

async function load(): Promise<void> {
  loadError.set(null);
  try {
    tokens.set(await api.mcpTokens());
  } catch (e) {
    loadError.set(describeError(e));
  }
}

async function make(): Promise<void> {
  const n = name().trim();
  if (n === "" || busy()) return;
  busy.set(true);
  actionError.set(null);
  try {
    made.set(await api.createMcpToken(n));
    name.set("");
    await load();
  } catch (e) {
    actionError.set(failure(e));
  } finally {
    busy.set(false);
  }
}

async function revoke(t: McpToken): Promise<void> {
  actionError.set(null);
  try {
    await api.revokeMcpToken(t.id);
    if (made()?.id === t.id) made.set(null);
    toast({ title: `${t.name} revoked.`, kind: "success" });
  } catch (e) {
    actionError.set(failure(e));
  }
  await load();
}

async function copyMade(): Promise<void> {
  const m = made();
  if (m === null) return;
  const written = await Clipboard.writeText(m.token);
  toast(written === "failed" ? { title: "The browser would not copy it. Select the token and copy it.", kind: "error" } : { title: "Token copied.", kind: "success" });
}

function day(at: string): string {
  return new Date(at).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function Made() {
  return (
    <If when={made()}>
      {(m) => (
        <View class="gap-3 rounded-(--radius-control) border border-border bg-surface-2 p-3" role="group" accessibilityLabel="New token">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Token for {m().name}</Text>
          <Field label="New token" hideLabel value={m().token} onChange={() => undefined} disabled />
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
            This is the only time it is shown. Put it in your tool's settings as a bearer token. It works until {day(m().expires_at)}.
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button label="Copy token" icon="copy" small onPress={() => void copyMade()} />
            <TextButton label="Done" accessibilityLabel="Done with the new token" onPress={() => made.set(null)} />
          </View>
        </View>
      )}
    </If>
  );
}

function Row(props: { token: McpToken }) {
  const used = () => (props.token.last_used_at ? `last used ${relative(props.token.last_used_at)}` : "not used yet");
  return (
    <View class="flex-row items-center gap-4 border-t border-border py-3" role="group" accessibilityLabel={`Token ${props.token.name}`}>
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{props.token.name}</Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
          Made {relative(props.token.created_at)}, works until {day(props.token.expires_at)}, {used()}
        </Text>
      </View>
      <TextButton label="Revoke" accessibilityLabel={`Revoke ${props.token.name}`} onPress={() => void revoke(props.token)} />
    </View>
  );
}

/** Settings: the caller's own tokens for AI tools that connect over MCP. */
export function McpTokens() {
  made.set(null);
  actionError.set(null);
  void load();
  return (
    <Page
      eyebrow="Settings"
      title="Tokens for AI tools"
      description="Connect a tool such as Claude Desktop to this workspace. A token acts as you, works only for that connection, and lasts 90 days. Revoke it when you stop using the tool."
    >
      <Card>
        <Field label="Token name" value={name()} onChange={(v) => name.set(v)} onSubmit={() => void make()} placeholder="For example, work laptop" />
        <View class="flex-row">
          <Button label="Make a token" busy={busy()} disabled={name().trim() === ""} onPress={() => void make()} />
        </View>
        <ErrorLine message={actionError()} />
        <Made />
      </Card>
      <ErrorLine message={loadError()} />
      <If when={tokens() === null && loadError() === null}>
        <Skeleton rows={2} />
      </If>
      <If when={tokens()?.length === 0}>
        <Empty icon="plug" title="No tokens yet">
          <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Make one above when you connect a tool.</Text>
        </Empty>
      </If>
      <If when={(tokens()?.length ?? 0) > 0}>
        <Card>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
            Your tokens
          </Text>
          <View>
            <Each of={tokens() ?? []} key={(t) => t.id}>
              {(t) => <Row token={t()} />}
            </Each>
          </View>
        </Card>
      </If>
    </Page>
  );
}
