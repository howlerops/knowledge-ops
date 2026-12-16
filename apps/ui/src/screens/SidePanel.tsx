import { cleanup, effect, keymap, safeArea, Scroll, Text, View, windowSize } from "nsh";
import type { JSX, ViewRef } from "nsh";
import { Button as BaseButton, MenuItem, ResizablePanel, ResizablePanelGroup, Sheet } from "nsh/base";
import { parseBlocks } from "../blocks/model";
import { panelOpen, rememberPanelWidth } from "../state/docs";
import { location } from "../state/router";
import { me } from "../state/session";
import { collapsed, touchMin } from "../state/shell";
import {
  anchorText,
  anchorTurn,
  bringBack,
  bringing,
  BRING_DONE,
  canOpenSide,
  chipLabel,
  chipText,
  closeSide,
  hasAnswer,
  openSideChat,
  openSideOn,
  sideAnswering,
  sideCount,
  sideOpen,
  sidesOn,
} from "../state/sides";
import {
  askSide,
  canAskSide,
  loadSide,
  personName,
  reaskSide,
  sideDraft,
  sideLoad,
  sideLoadError,
  sideNote,
  sideRunning,
  sideThread,
  stepDetail,
  stepLabel,
  stopSide,
  summarise,
} from "../state/thread";
import type { Turn } from "../state/thread";
import { BlockView, PendingBlock } from "../ui/Blocks";
import { Button, FOCUS, IconButton, TextButton } from "../ui/Button";
import { Composer } from "../ui/Composer";
import { Glass, material } from "../ui/Glass";
import { Icon } from "../ui/Icon";
import { Markdown } from "../ui/Markdown";
import { MOTION, PULSE, TC } from "../ui/motion";
import { Callout, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { besideChat, CHAT_MIN, DocPanelFrame, PANEL_MIN, panelSize } from "./DocPanel";
import { relative } from "./Ledger";

// Side chats on the Ask screen (spec 0232). A side chat opens from a turn's More actions ("Side chat") or from its chip
// under the turn. On a desktop it is a panel beside the conversation, with the document panel's width rules (spec 0212),
// and takes the document's place while it is open; on a phone it is a full-height sheet over the conversation. The panel
// quotes the turn it is anchored to, shows its own turns and has its own composer and Stop, and "Bring back to the main
// chat" posts a summary of it into the conversation, which shows it as a card. State is in `state/sides.ts` and
// `state/thread.ts`.

const META = "text-(length:--fs-meta) leading-(--lh-meta)";
const UI = "text-(length:--fs-ui) leading-(--lh-ui)";
const ITEM = "h-11 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2 disabled:opacity-50";

function Pulse() {
  return (
    <View class="h-4 w-4 items-center justify-center">
      <View class={`h-2 w-2 rounded-full bg-accent ${PULSE()}`} style={{ animationDuration: MOTION.pulse }} />
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// In the main conversation: the menu item, the chips, the card of a side chat brought back

/** "Side chat" in a turn's More actions (owners and participants of the conversation). */
export function SideChatItem(props: { turn: Turn }) {
  return (
    <If when={canOpenSide(props.turn)}>
      <MenuItem accessibilityLabel="Side chat" onSelect={() => openSideOn(props.turn)} style={{ minHeight: touchMin(40) }} class={ITEM}>
        <Icon name="panel" tone="text-2" />
        <Text class={`min-w-0 flex-1 ${UI} text-text`} style={{ numberOfLines: 1 }}>
          Side chat
        </Text>
      </MenuItem>
    </If>
  );
}

/** Under a turn: one chip for each side chat on it, "Side chat · N", with a pulse while it answers. Viewers have them too. */
export function SideChips(props: { turn: Turn }) {
  const rows = () => sidesOn(props.turn);
  const isOpen = (id: string) => sideThread()?.id === id;
  return (
    <If when={rows().length > 0}>
      <View class="flex-row flex-wrap gap-2" role="group" accessibilityLabel="Side chats on this message">
        <Each of={rows()} key={(r) => r.id}>
          {(r) => (
            <BaseButton
              onPress={() => openSideChat(r().id)}
              accessibilityLabel={chipLabel(r())}
              style={{ minHeight: touchMin(32) }}
              class={`h-8 max-w-full flex-row items-center gap-2 self-start rounded-full border px-3 ${TC()} hover:bg-surface-2 ${FOCUS} ${
                isOpen(r().id) ? "border-accent bg-accent-soft" : "border-border bg-surface"
              }`}
            >
              <If when={sideAnswering(r())} else={<Icon name="panel" tone="text-2" />}>
                <Pulse />
              </If>
              <Text class={`${META} font-medium text-text`} style={{ numberOfLines: 1 }}>
                {chipText(sideCount(r()))}
              </Text>
            </BaseButton>
          )}
        </Each>
      </View>
    </If>
  );
}

/** A turn that brought a side chat back: "From a side chat", the summary, and Open side chat. */
export function FromSideCard(props: { turn: Turn }) {
  const t = () => props.turn;
  const from = () => t().fromSide;
  const who = () => (t().asker === null || t().asker === me()?.person ? "You" : personName(t().asker));
  const text = () => t().noted?.text ?? "";
  return (
    <View class="gap-3 rounded-(--radius-card) border border-border bg-surface p-4" role="group" accessibilityLabel="From a side chat">
      <View class="flex-row items-center gap-2">
        <Icon name="corner-down-right" tone="text-2" />
        <Text class={`min-w-0 flex-1 ${UI} font-semibold text-text`} role="header" style={{ numberOfLines: 1 }}>
          From a side chat
        </Text>
      </View>
      <Text class={`${META} text-text-2`}>{`${who()} brought this back${t().at ? ` · ${relative(t().at ?? "")}` : ""}`}</Text>
      <If when={from()?.title}>
        {(title) => (
          <Text class={`${META} text-text-2`} style={{ numberOfLines: 1 }}>
            {title()}
          </Text>
        )}
      </If>
      <If when={text() !== ""} else={<Text class={`${UI} text-text-2`}>The summary can't be shown.</Text>}>
        <Markdown text={text()} size="ui" />
      </If>
      {/* A side chat this reader can still read has a title (empty until its first question names it); null: gone, or not theirs. */}
      <If when={from() !== null && from()?.title !== null && from()?.title !== undefined}>
        <TextButton label="Open side chat" icon="panel" tone="accent" accessibilityLabel="Open side chat" onPress={() => openSideChat(from()?.thread ?? "")} />
      </If>
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// The panel's body

/** `[2]` in a side chat's answer: a quiet marker (the evidence panel belongs to the conversation on screen). */
function CiteMark(props: { marker: string }) {
  return (
    <View class="ml-1 mr-0.5 h-5 min-w-5 items-center justify-center rounded-full bg-accent-soft px-1.5" accessibilityLabel={`Citation ${props.marker}`}>
      <Text class={`${META} font-medium text-accent`} style={{ fontVariant: ["tabular-nums"] }}>
        {props.marker}
      </Text>
    </View>
  );
}

function SideAnswer(props: { text: string }) {
  const segments = () => parseBlocks(props.text);
  const host = { cite: (n: number) => <CiteMark marker={String(n)} /> };
  return (
    <View class="min-w-0 gap-3">
      <Each of={segments()}>
        {(seg) => {
          const s = seg();
          if (s.kind === "markdown") return s.text.trim() === "" ? <View /> : <Markdown text={s.text} size="ui" cite={(m) => <CiteMark marker={m} />} />;
          if (s.kind === "block") return <BlockView block={s.block} host={host} />;
          if (s.kind === "pending") return <PendingBlock type={s.type} />;
          return <View />;
        }}
      </Each>
    </View>
  );
}

/** The work of a side chat's turn: the steps while it answers, one line once it has. */
function SideWork(props: { turn: Turn }) {
  const t = () => props.turn;
  return (
    <View class="gap-2">
      <If when={t().ack}>{(a) => <Markdown text={a()} size="ui" />}</If>
      <If when={t().steps.length > 0}>
        <If
          when={t().status === "working"}
          else={<Text class={`${META} text-text-2`}>{summarise(t().steps, t().elapsedMs)}</Text>}
        >
          <View class="gap-1.5">
            <Each of={t().steps} key={(s) => s.id}>
              {(s, i) => (
                <View class="flex-row items-start gap-2">
                  <If when={i() === t().steps.length - 1} else={<Icon name="check" tone="ok" />}>
                    <Pulse />
                  </If>
                  <View class="min-w-0 flex-1">
                    <Text class={`${UI} text-text`}>{stepLabel(s().tool)}</Text>
                    <If when={stepDetail(s().tool, s().detail)}>{(d) => <Text class={`${META} text-text-2`}>{d()}</Text>}</If>
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
      </If>
    </View>
  );
}

function SideTurn(props: { turn: Turn }) {
  const t = () => props.turn;
  const byOther = () => t().asker !== null && t().asker !== me()?.person;
  return (
    <If
      when={!t().hidden}
      else={
        <View class="flex-row items-center gap-3 rounded-(--radius-card) border border-dashed border-border px-4 py-3" role="group" accessibilityLabel="Hidden answer">
          <Icon name="lock" tone="text-2" />
          <Text class={`min-w-0 flex-1 ${META} text-text-2`}>{`You don't have access to this answer · Asked by ${personName(t().asker)}`}</Text>
        </View>
      }
    >
      <View class="gap-3">
        <If when={byOther()}>
          <Text class={`${META} text-text-2`}>{`${personName(t().asker)} asked${t().at ? ` · ${relative(t().at ?? "")}` : ""}`}</Text>
        </If>
        <Text class={`${UI} font-semibold text-text`} role="header">
          {t().question}
        </Text>
        <SideWork turn={t()} />
        <If when={t().answer}>{(a) => <SideAnswer text={a().text} />}</If>
        <If when={t().clarify}>{(q) => <Markdown text={q()} size="ui" />}</If>
        <If when={t().unanswered}>
          <Callout tone="neutral" icon="help" title="I couldn't answer that from what's recorded" />
        </If>
        <If when={t().noted}>{(n) => <Markdown text={n().text} size="ui" />}</If>
        <If when={t().status === "stopped"}>
          <Text class={`${UI} text-text-2`}>You stopped this answer.</Text>
        </If>
        <If when={t().error}>
          {(e) => (
            <Callout tone="danger" icon="alert" title={e()}>
              <If when={canAskSide()}>
                <View class="mt-1 flex-row">
                  <Button label="Try again" variant="secondary" small icon="retry" accessibilityLabel="Try again in the side chat" onPress={() => reaskSide(t().id)} />
                </View>
              </If>
            </Callout>
          )}
        </If>
      </View>
    </If>
  );
}

/** The top of the panel: the turn it is about, its question and the first two lines of its reply. */
function AnchorQuote() {
  return (
    <View class="gap-1 border-l-2 border-accent/50 pl-3" role="group" accessibilityLabel="About this message">
      <If
        when={anchorTurn()}
        else={<Text class={`${META} text-text-2`}>About a message in this conversation</Text>}
      >
        {(t) => (
          <>
            <Text class={`${UI} font-semibold text-text`} style={{ numberOfLines: 2 }}>
              {t().question}
            </Text>
            <If when={anchorText(t()) !== ""}>
              <Text class={`${META} text-text-2`} style={{ numberOfLines: 2 }}>
                {anchorText(t())}
              </Text>
            </If>
          </>
        )}
      </If>
    </View>
  );
}

function PanelHeader() {
  const canBring = () => canAskSide() && sideThread()?.id != null;
  return (
    <View class="gap-2 px-5 pb-3 pt-3">
      <View class="flex-row items-center gap-2">
        <Icon name="panel" tone="text-2" />
        <Text class="min-w-0 flex-1 text-(length:--fs-title) leading-(--lh-title) font-semibold tracking-heading text-text" role="header" style={{ numberOfLines: 1 }}>
          Side chat
        </Text>
        <IconButton icon="close" label="Close side chat" onPress={() => closeSide()} />
      </View>
      {/* Viewers read side chats; only those who may ask in them bring one back. */}
      <If when={canAskSide()}>
        <View class="gap-2">
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            label="Bring back to the main chat"
            variant="secondary"
            small
            icon="corner-down-right"
            disabled={!canBring() || !hasAnswer()}
            busy={bringing().busy}
            onPress={() => void bringBack()}
          />
        </View>
        <If when={bringing().done}>
          <View class="flex-row items-center gap-1" accessibilityLiveRegion="polite">
            <Icon name="check" tone="ok" />
            <Text class={`${META} text-text-2`}>{BRING_DONE}</Text>
          </View>
        </If>
        <ErrorLine message={bringing().error} />
        </View>
      </If>
    </View>
  );
}

function PanelLoad() {
  return (
    <>
      <If when={sideLoad() === "loading"}>
        <Skeleton rows={2} />
      </If>
      <If when={sideLoad() === "missing"}>
        <Callout tone="neutral" icon="lock" title="This side chat isn't available">
          <Text class={`${UI} text-text-2`}>It may have been deleted, or it was never shared with you.</Text>
        </Callout>
      </If>
      <If when={sideLoad() === "error"}>
        <ErrorLine
          message={sideLoadError()}
          onRetry={() => {
            const id = location().side ?? null;
            if (id !== null) void loadSide(id);
          }}
        />
      </If>
    </>
  );
}

function PanelComposer(props: { sheet: boolean }) {
  const bottom = () => (props.sheet ? Math.max(12, Math.round(safeArea().bottom)) : 12);
  return (
    <View class="items-center gap-2 px-3 pt-2" style={{ paddingBottom: bottom() }}>
      <If
        when={canAskSide()}
        else={
          <View class="w-full flex-row items-center gap-3 rounded-(--radius-composer) border border-border bg-surface-2 px-4 py-3" role="group" accessibilityLabel="Read only">
            <Icon name="lock" tone="text-2" />
            <Text class={`min-w-0 flex-1 ${UI} text-text-2`}>You can read this side chat but not ask in it.</Text>
          </View>
        }
      >
        <View class="w-full items-center gap-2">
        <Composer
          value={sideDraft()}
          onChange={(v) => sideDraft.set(v)}
          onSend={askSide}
          onStop={() => void stopSide()}
          running={sideRunning()}
          placeholder="Ask in this side chat…"
          accessibilityLabel="Side chat question"
          voice={false}
          autoFocus={!props.sheet}
        />
        <If when={sideNote()}>
          {(n) => (
            <View role="alert" class="w-full flex-row items-start gap-2">
              <View class="pt-0.5">
                <Icon name="alert" tone="warn" />
              </View>
              <Text class={`min-w-0 flex-1 ${UI} text-text`}>{n()}</Text>
            </View>
          )}
        </If>
        </View>
      </If>
    </View>
  );
}

/** The side chat: a glass pane beside the chat, or the body of the phone's sheet. */
export function SidePanelFrame(props: { sheet: boolean }) {
  // Escape closes the pane (a sheet closes itself); a text field or an open menu keeps its own Escape.
  if (!props.sheet) {
    try {
      cleanup(keymap.bind("escape", () => closeSide(), { scope: "app" }));
    } catch (_) {
      // the key is taken by the person's own keys
    }
  }
  let end: ViewRef | undefined;
  // New turns, and what arrives in the last one, keep the end of the side chat in view.
  effect(() => {
    void sideThread()?.turns;
    setTimeout(() => end?.reveal({ vertical: "end", animated: false }), 30);
  });
  const body = (
    <>
      <PanelHeader />
      <View class="h-px bg-border" />
      <Scroll class="flex-1">
        <View class="gap-6 px-5 pb-4 pt-4">
          <AnchorQuote />
          <PanelLoad />
          <Each of={sideThread()?.turns ?? []} key={(t) => t.id}>
            {(t) => <SideTurn turn={t()} />}
          </Each>
          <If when={sideLoad() === "idle" && (sideThread()?.turns.length ?? 0) === 0 && canAskSide()}>
            <Text class={`${UI} text-text-2`}>Ask about this here. The main conversation stays as it is.</Text>
          </If>
          <View ref={end} class="h-2" />
        </View>
      </Scroll>
      <If when={sideLoad() === "idle" && sideThread() !== null}>
        <PanelComposer sheet={props.sheet} />
      </If>
    </>
  );
  return props.sheet ? (
    <View class="flex-1" role="region" accessibilityLabel="Side chat" style={{ paddingTop: Math.round(safeArea().top) }}>
      {body}
    </View>
  ) : (
    <Glass class="flex-1 overflow-hidden rounded-(--radius-card)" role="region" accessibilityLabel="Side chat">
      {body}
    </Glass>
  );
}

// ---------------------------------------------------------------------------------------
// Where the panel goes

/** The room the conversation and the panel share: the window less the sidebar and the shell's gutters (as DocPanel.tsx). */
const room = () => windowSize().width - (collapsed() ? LAYOUT.rail : LAYOUT.sidebar) - 32;

/**
 * A desktop or a tablet in landscape: the conversation and, at its right, the side chat or the document (spec 0212), a
 * handle between. One pane serves both, so opening one in place of the other keeps the conversation where it was; the
 * width kept for the viewer is the same.
 */
export function ChatBesidePanes(props: { chat: JSX.Element }) {
  const open = () => sideOpen() || panelOpen();
  return (
    <ResizablePanelGroup
      axis="horizontal"
      class="flex-1"
      handleClass="w-[3px] rounded-full bg-transparent group-hover:bg-accent/50 group-active:bg-accent"
      handleAccessibilityLabel={sideOpen() ? "Resize the conversation and the side chat" : "Resize the conversation and the document"}
    >
      <ResizablePanel
        size={open() ? room() - panelSize() : undefined}
        minSize={open() ? CHAT_MIN : undefined}
        maxSize={open() ? Math.max(CHAT_MIN, room() - PANEL_MIN) : undefined}
        onResize={({ size }) => rememberPanelWidth(Math.round(room() - size))}
        class="min-w-0"
      >
        {props.chat}
      </ResizablePanel>
      <ResizablePanel visible={open()} minSize={PANEL_MIN} class="min-w-0">
        <View class="flex-1 pb-2 pl-2">
          <If when={sideOpen()} else={<If when={panelOpen()}><DocPanelFrame sheet={false} /></If>}>
            <SidePanelFrame sheet={false} />
          </If>
        </View>
      </ResizablePanel>
    </ResizablePanelGroup>
  );
}

/** A phone, or a window too narrow for both: the side chat as a full-height sheet over the conversation. */
export function SideSheet() {
  return (
    <Sheet
      open={sideOpen() && !besideChat()}
      side="bottom"
      closeOnSwipe
      onOpenChange={(e) => {
        if (!e.open && sideOpen()) closeSide();
      }}
      accessibilityLabel="Side chat"
      popupClass={`h-full w-full ${material("strong")}`}
      backdropClass="bg-text/30"
    >
      <If when={sideOpen()}>
        <SidePanelFrame sheet />
      </If>
    </Sheet>
  );
}
