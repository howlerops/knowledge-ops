import { cleanup, keymap, safeArea, Scroll, Text, View, windowSize } from "nsh";
import type { JSX } from "nsh";
import { ResizablePanel, ResizablePanelGroup, Sheet } from "nsh/base";
import { KIND_NAME } from "../blocks/doc";
import { closeDocPanel, docDetail, openDoc, panel, panelOpen, panelWidth, rememberPanelWidth, retryPanel } from "../state/docs";
import { go } from "../state/router";
import { collapsed } from "../state/shell";
import { Button, IconButton, TextButton } from "../ui/Button";
import { Glass, material } from "../ui/Glass";
import { Callout, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { DocView } from "./Doc";

// The document panel beside the chat (spec 0212), as Claude shows artifacts: a document opened from a conversation (a
// "Saved in the Vault" chip, a document attached to a question, the version saved from a change) opens at the right of the
// conversation on a desktop or a tablet in landscape, the conversation staying usable and scrolling on its own. The divider
// between them can be dragged and the width is kept for this viewer. On a phone (and a window too narrow for both) it is a
// sheet over the chat. The document itself is the same `DocView` as the Vault page.

/** From this window width the document sits beside the chat; below it, it is a sheet over the chat. */
export const PANEL_FROM = 1000;
/** The narrowest the panel, and the conversation beside it, may be dragged. */
export const PANEL_MIN = 340;
export const CHAT_MIN = 360;

export const besideChat = () => windowSize().width >= PANEL_FROM;

/** The room the conversation and the panel share: the window less the sidebar and the shell's gutters. */
const room = () => windowSize().width - (collapsed() ? LAYOUT.rail : LAYOUT.sidebar) - 32;
const widest = () => Math.max(PANEL_MIN, room() - CHAT_MIN);
/** The panel's width: what the person dragged it to, else a little under half the room; always within its range. */
export const panelSize = () => Math.min(Math.max(panelWidth() ?? Math.round(room() * 0.45), PANEL_MIN), widest());

function Header(props: { sheet: boolean }) {
  const p = () => panel();
  const name = () => openDoc()?.name ?? docDetail()?.name ?? "Document";
  const line = () => {
    const d = openDoc();
    if (d !== null && d.id === p()?.id) return `${KIND_NAME[d.edit]} · Version ${d.version}`;
    if (p()?.status === "notdoc") return "A file, not a document";
    return "";
  };
  return (
    <View class="flex-row items-start gap-2 px-5 pb-3 pt-4">
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-(length:--fs-title) leading-(--lh-title) font-semibold tracking-heading text-text" role="header" style={{ numberOfLines: 2 }}>
          {name()}
        </Text>
        <If when={line() !== ""}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" accessibilityLabel="Kind and version">{line()}</Text>
        </If>
      </View>
      <If when={p()?.id}>
        {(id) => (
          <TextButton
            label="Open in the Vault"
            icon="folder"
            meta
            accessibilityLabel="Open in the Vault"
            onPress={() => go({ screen: "vault", branch: null, item: id() })}
          />
        )}
      </If>
      <IconButton icon="close" label="Close document" onPress={() => closeDocPanel()} />
    </View>
  );
}

function Body() {
  const p = () => panel();
  return (
    <View class="gap-6">
      <If when={p()?.status === "loading"}>
        <Skeleton rows={2} />
      </If>
      <If when={p()?.status === "missing"}>
        <Callout tone="neutral" icon="help" title="This document was not found">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
            It may have been erased, or you may not be allowed to read it. Documents you cannot read look the same as documents that do not exist.
          </Text>
        </Callout>
      </If>
      <If when={p()?.status === "error"}>
        <ErrorLine message={p()?.error ?? "The document could not be opened."} />
        <View class="flex-row">
          <Button label="Try again" variant="secondary" small icon="retry" onPress={() => retryPanel()} />
        </View>
      </If>
      <If when={p()?.status === "notdoc"}>
        <Callout tone="neutral" icon="file" title="This file is not a document">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
            Only Markdown, table and chart documents, and text files, open beside the conversation. The file itself, its text and who can see it are in the Vault.
          </Text>
        </Callout>
      </If>
      <If when={p()?.status === "ready" && openDoc()?.id === p()?.id ? openDoc() : null}>{(d) => <DocView d={d()} where="panel" />}</If>
    </View>
  );
}

/** The panel: a glass pane beside the chat, or the body of the phone's sheet. */
export function DocPanelFrame(props: { sheet: boolean }) {
  // Escape closes the pane (a sheet closes itself); a text field or an open menu keeps its own Escape.
  if (!props.sheet) {
    try {
      cleanup(keymap.bind("escape", () => closeDocPanel(), { scope: "app" }));
    } catch (_) {
      // the key is taken by the person's own keys
    }
  }
  const scroll = (
    <Scroll class="flex-1" contentStyle={{ paddingBottom: props.sheet ? 40 + Math.round(safeArea().bottom) : 24 }}>
      <View class="px-5 pb-4 pt-2">
        <Body />
      </View>
    </Scroll>
  );
  return props.sheet ? (
    <View class="flex-1" role="region" accessibilityLabel="Document panel">
      <View class="items-center pb-1 pt-2">
        <View class="h-1 w-9 rounded-full bg-text/25" />
      </View>
      <Header sheet />
      {scroll}
    </View>
  ) : (
    <Glass class="flex-1 overflow-hidden rounded-(--radius-card)" role="region" accessibilityLabel="Document panel">
      <Header sheet={false} />
      <View class="h-px bg-border" />
      {scroll}
    </Glass>
  );
}

/** A desktop or a tablet in landscape: the conversation and, when a document is open, the panel at its right, a handle between. */
export function ChatBesidePanel(props: { chat: JSX.Element }) {
  return (
    <ResizablePanelGroup
      axis="horizontal"
      class="flex-1"
      handleClass="w-[3px] rounded-full bg-transparent group-hover:bg-accent/50 group-active:bg-accent"
      handleAccessibilityLabel="Resize the conversation and the document"
    >
      {/* The conversation is the sized pane (as the Vault's list is) and the document takes the rest, so the width kept for the
          viewer is the document's: the conversation is the room less that. */}
      <ResizablePanel
        size={panelOpen() ? room() - panelSize() : undefined}
        minSize={panelOpen() ? CHAT_MIN : undefined}
        maxSize={panelOpen() ? Math.max(CHAT_MIN, room() - PANEL_MIN) : undefined}
        onResize={({ size }) => rememberPanelWidth(Math.round(room() - size))}
        class="min-w-0"
      >
        {props.chat}
      </ResizablePanel>
      <ResizablePanel visible={panelOpen()} minSize={PANEL_MIN} class="min-w-0">
        <View class="flex-1 pb-2 pl-2">
          <If when={panelOpen()}>
            <DocPanelFrame sheet={false} />
          </If>
        </View>
      </ResizablePanel>
    </ResizablePanelGroup>
  );
}

/** A phone, or a window too narrow for both: the document as a sheet over the chat. */
export function DocSheet() {
  return (
    <Sheet
      open={panelOpen() && !besideChat()}
      side="bottom"
      closeOnSwipe
      onOpenChange={(e) => {
        if (!e.open && panelOpen()) closeDocPanel();
      }}
      popupClass={`h-[90%] w-full rounded-t-(--radius-card) ${material("strong")}`}
      backdropClass="bg-text/30"
    >
      <If when={panelOpen()}>
        <DocPanelFrame sheet />
      </If>
    </Sheet>
  );
}
