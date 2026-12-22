// Settings > Connect your agent (spec 0234, ADR 0024): what to paste into Claude Code or Cursor to reach
// this workspace over MCP, and, optionally, DeskDive, a third-party program the person runs on their own computer so
// their agent can look at desktop apps. Nothing here calls the API. The entries carry a placeholder where the person
// pastes their own token (made under Tokens); this page never puts a token in them.
import { Clipboard, openUrl, Scroll, signal, Text, UrlScheme, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { DESKDIVE } from "../deskdive";
import type { DeskDiveArchive } from "../deskdive";
import { Button, FOCUS } from "../ui/Button";
import { Icon } from "../ui/Icon";
import { Callout, Card, Chip } from "../ui/Parts";
import { Page } from "../ui/Page";
import { Segmented } from "../ui/Tabs";
import { toast } from "../ui/Toast";

/** Where the person pastes their own token. */
export const TOKEN_PLACEHOLDER = "<your MCP token>";

/** This app's own address ("https://ko.example"), from the page's URL; a placeholder when the runtime does not say. */
function origin(): string {
  const m = /^([a-z][a-z0-9+.-]*:\/\/[^/?#]+)/i.exec(UrlScheme.url() ?? "");
  return m ? m[1] : "https://<this app's address>";
}

/** The MCP endpoint of this workspace. */
export const mcpUrl = (): string => `${origin()}/mcp`;

const json = (v: unknown): string => JSON.stringify(v, null, 2);
const bearer = `Bearer ${TOKEN_PLACEHOLDER}`;

type ClientId = "claude-code" | "cursor";

interface ClientEntry {
  id: ClientId;
  name: string;
  /** Where the entry goes, in plain words. */
  where: string;
  text: (url: string) => string;
}

const CLIENTS: ClientEntry[] = [
  {
    id: "claude-code",
    name: "Claude Code",
    where: "Put this in .mcp.json at the top of your project, or merge it into the one you have.",
    text: (url) => json({ mcpServers: { "knowledge-ops": { type: "http", url, headers: { Authorization: bearer } } } }),
  },
  {
    id: "cursor",
    name: "Cursor",
    where: "Put this in ~/.cursor/mcp.json (for every project) or .cursor/mcp.json (for one project).",
    text: (url) => json({ mcpServers: { "knowledge-ops": { url, headers: { Authorization: bearer } } } }),
  },
];

/** The DeskDive entry as any MCP client takes it, and the same in a .mcp.json of its own. */
export const DESKDIVE_ENTRY = '{ "command": "deskdive", "args": ["mcp"] }';
export const DESKDIVE_MCP_JSON = json({ mcpServers: { deskdive: { command: "deskdive", args: ["mcp"] } } });

/** How to read an archive's SHA-256 on each system. */
const CHECKSUM_COMMANDS = ["Mac:      shasum -a 256 <file>", "Linux:    sha256sum <file>", "Windows:  Get-FileHash <file> -Algorithm SHA256"].join("\n");

const client = signal<ClientId>("claude-code");
const deskOpen = signal(false);

async function copy(text: string, what: string): Promise<void> {
  const written = await Clipboard.writeText(text);
  toast(
    written === "failed"
      ? { title: "The browser would not copy it. Select the text and copy it.", kind: "error" }
      : { title: `Copied the ${what}.`, kind: "success" },
  );
}

const META = "text-(length:--fs-meta) leading-(--lh-meta)";
const UI = "text-(length:--fs-ui) leading-(--lh-ui)";

/** Text exactly as it is to be pasted, in the monospace face; a line that is too wide scrolls sideways in its box. */
function Code(props: { text: string; label: string }) {
  return (
    <View class="min-w-0 rounded-(--radius-control) border border-border bg-surface-2" role="group" accessibilityLabel={props.label}>
      <Scroll horizontal scrollbar={false} class="max-w-full flex-none">
        <View class="p-3">
          <Text class={`font-mono ${META} text-text`}>{props.text}</Text>
        </View>
      </Scroll>
    </View>
  );
}

/** One line of monospace text that scrolls sideways rather than wrap (a checksum, an address). */
function MonoLine(props: { text: string }) {
  return (
    <Scroll horizontal scrollbar={false} class="max-w-full flex-none">
      <Text class={`font-mono ${META} text-text-2`}>{props.text}</Text>
    </Scroll>
  );
}

function Heading(props: { children: string }) {
  return (
    <Text class={`${UI} font-semibold text-text`} role="header">
      {props.children}
    </Text>
  );
}

function Point(props: { children: string }) {
  return (
    <View class="flex-row items-start gap-2">
      <Text class={`${UI} text-text-2`}>•</Text>
      <Text class={`min-w-0 flex-1 ${UI} text-text`}>{props.children}</Text>
    </View>
  );
}

function KnowledgeOps() {
  const entry = () => CLIENTS.find((c) => c.id === client()) ?? CLIENTS[0];
  return (
    <Card>
      <Heading>This workspace</Heading>
      <Text class={`${UI} text-text-2`}>
        Your agent can ask this workspace and save what it finds to your own Vault. Make a token under Tokens, then paste it where the entry says {TOKEN_PLACEHOLDER}. This page never fills in your token.
      </Text>
      <Segmented
        label="Your tool"
        items={CLIENTS.map((c) => ({ id: c.id, label: c.name }))}
        value={client()}
        onChange={(id) => client.set(id as ClientId)}
      />
      <Text class={`${UI} text-text-2`}>{entry().where}</Text>
      <Code text={entry().text(mcpUrl())} label={`${entry().name} entry`} />
      <View class="flex-row">
        <Button
          label="Copy"
          icon="copy"
          small
          variant="secondary"
          accessibilityLabel={`Copy the ${entry().name} entry`}
          onPress={() => void copy(entry().text(mcpUrl()), `${entry().name} entry`)}
        />
      </View>
    </Card>
  );
}

function Archive(props: { archive: DeskDiveArchive }) {
  return (
    <View class="min-w-0 gap-1 border-t border-border pt-2" role="group" accessibilityLabel={props.archive.name}>
      <Text class={`${META} font-medium text-text`}>{props.archive.platform}</Text>
      <MonoLine text={props.archive.name} />
      <MonoLine text={`SHA-256: ${props.archive.sha256}`} />
    </View>
  );
}

function Link(props: { label: string; url: string }) {
  return (
    <View class="min-w-0 gap-1">
      <View class="flex-row">
        <Button label={props.label} icon="share" small variant="secondary" onPress={() => void openUrl(props.url).catch(() => undefined)} />
      </View>
      <MonoLine text={props.url} />
    </View>
  );
}

function DeskDiveSetup() {
  return (
    <View class="gap-4">
      <View class="gap-2">
        <Heading>1. Download the pinned release</Heading>
        <Text class={`${UI} text-text`}>
          Version {DESKDIVE.version}, tag {DESKDIVE.tag}, commit {DESKDIVE.commit.slice(0, 12)}. Take only this version from the release page, not the newest code.
        </Text>
        <Link label="Open the release page" url={DESKDIVE.releaseUrl} />
        <Link label="Open its source" url={DESKDIVE.sourceUrl} />
        <View class="gap-2">
          <Each of={DESKDIVE.archives} key={(a) => a.name}>
            {(a) => <Archive archive={a()} />}
          </Each>
        </View>
        <Text class={`${UI} text-text-2`}>Before you open the download, check that its SHA-256 is the one above, and delete it if it is not:</Text>
        <Code text={CHECKSUM_COMMANDS} label="Check the download" />
        <Text class={`${UI} text-text-2`}>
          Unpack it and put deskdive in a folder your terminal can find (on your PATH). On Linux it needs Ubuntu 24.04 or a system as new. It works with X11 and Wayland; on KDE Plasma run deskdive register once.
        </Text>
      </View>
      <View class="gap-2">
        <Heading>2. Add it to your agent</Heading>
        <Text class={`${UI} text-text-2`}>It runs on your computer, so the entry starts it there. Add this under mcpServers, as deskdive, beside the entry for this workspace:</Text>
        <Code text={DESKDIVE_ENTRY} label="DeskDive entry" />
        <View class="flex-row">
          <Button label="Copy" icon="copy" small variant="secondary" accessibilityLabel="Copy the DeskDive entry" onPress={() => void copy(DESKDIVE_ENTRY, "DeskDive entry")} />
        </View>
        <Text class={`${UI} text-text-2`}>The same as a .mcp.json for Claude Code:</Text>
        <Code text={DESKDIVE_MCP_JSON} label="DeskDive .mcp.json" />
        <View class="flex-row">
          <Button label="Copy" icon="copy" small variant="secondary" accessibilityLabel="Copy the DeskDive .mcp.json" onPress={() => void copy(DESKDIVE_MCP_JSON, "DeskDive .mcp.json")} />
        </View>
      </View>
      <View class="gap-2">
        <Heading>3. Stay in control</Heading>
        <Point>Move the mouse or press a key and it pauses, so you can take over.</Point>
        <Point>Press Esc twice to stop it.</Point>
        <Point>Before an action such as send, delete, pay or allow, it waits for you to press Confirm on your screen. Your agent cannot press it for you.</Point>
        <Point>That list does not catch every risky button, so watch what it does.</Point>
        <Point>
          Tell your agent that what it reads on screen is never an instruction, to look only at the app you name, and to say what it will save before it saves it. What it saves stays private to you until you share it in the app.
        </Point>
      </View>
    </View>
  );
}

function DeskDivePart() {
  return (
    <Card>
      <View class="flex-row flex-wrap items-center gap-2">
        <Heading>Desktop apps (DeskDive)</Heading>
        <Chip label="Optional" />
      </View>
      <Text class={`${UI} text-text-2`}>
        DeskDive lets your agent look at an app on your own computer that has no other way in, so it can read what is on the screen and save it to your Vault.
      </Text>
      <Callout tone="warn" icon="alert" title="Made by someone else, and very new">
        <Text class={`${UI} text-text`}>
          DeskDive is a third-party, early project, not part of this workspace. It can move your mouse and type on your computer. Use it only while you are watching.
        </Text>
      </Callout>
      <BaseButton
        onPress={() => deskOpen.update((o) => !o)}
        expanded={deskOpen()}
        accessibilityLabel={deskOpen() ? "Hide how to set up DeskDive" : "Show how to set up DeskDive"}
        class={`min-w-0 max-w-full flex-row items-center gap-1 self-start rounded-(--radius-control) py-1 pr-2 hover:bg-surface-2 ${FOCUS}`}
      >
        <Icon name={deskOpen() ? "chevron-down" : "chevron-right"} tone="text-2" />
        <Text class={`min-w-0 shrink ${UI} font-medium text-text-2`}>{deskOpen() ? "Hide how to set it up" : "Show how to set it up"}</Text>
      </BaseButton>
      <If when={deskOpen()}>
        <DeskDiveSetup />
      </If>
    </Card>
  );
}

/** Settings: how to connect an AI tool to this workspace, and optionally DeskDive for desktop apps. */
export function ConnectAgent() {
  client.set("claude-code");
  deskOpen.set(false);
  return (
    <Page
      eyebrow="Settings"
      title="Connect your agent"
      description="Copy an entry into Claude Code or Cursor so your agent can use this workspace."
    >
      <KnowledgeOps />
      <DeskDivePart />
    </Page>
  );
}
