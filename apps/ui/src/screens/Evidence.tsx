import { createMotion, effect, keymap, resource, Scroll, Text, View, windowSize } from "nsh";
import { Markdown } from "../ui/Markdown";
import type { ViewRef } from "nsh";
import { Button as BaseButton, Sheet } from "nsh/base";
import { go } from "../state/router";
import { ensureConflicts, openConflicts } from "../state/shell";
import { activeThread, closeEvidence, evidence, highlight, usedFiles } from "../state/thread";
import { panelOpen } from "../state/docs";
import type { Turn } from "../state/thread";
import { api } from "../api";
import type { Citation, CitedQuote } from "../api";
import { citedMoment, formatTime } from "../state/video";
import { askErase, eraseAsk, eraseOutcome, eraseSource, erasing, keepSource, shortId } from "../state/erase";
import { Button, FOCUS, IconButton, TextButton } from "../ui/Button";
import { Meter } from "../ui/Parts";
import { CorrectionForm, WrongButton } from "./Correction";
import { LAYOUT } from "../ui/tokens";
import { MOTION } from "../ui/motion";

// The chip that opened the panel gets the keyboard focus back when it closes.
const chips = new Map<string, ViewRef>();
let opener: string | null = null;

export const chipKey = (turn: number, index: number) => `${turn}:${index}`;
export function registerChip(turn: number, index: number, ref: ViewRef): void {
  chips.set(chipKey(turn, index), ref);
}
export function rememberOpener(turn: number, index: number | null): void {
  opener = index === null ? null : chipKey(turn, index);
}

/** Closes the panel and returns the keyboard focus to the chip that opened it. */
export function closePanel(): void {
  closeEvidence();
  const ref = opener ? chips.get(opener) : undefined;
  if (ref) setTimeout(() => ref.focus(), 0);
}

export const kindOf = (c: Citation) => (c.kind === "perception" ? "view" : "fact");

const turnOf = (): Turn | null => {
  const e = evidence();
  return activeThread()?.turns.find((t) => t.id === e?.turn) ?? null;
};

/** The conflict a citation's claim is part of, if one is open. */
const conflictOf = (c: Citation) => openConflicts().find((k) => k.claims.some((x) => x.id === c.claim)) ?? null;

/**
 * "Play from 12:40" under a source quoted from a video (spec 0214): opens the video in the Vault at that moment. Shown
 * only when the source names its file, its text starts with a time and the file is a video; when the server did not
 * say the file's type, the file is looked up first.
 */
function PlayFrom(props: { quote: CitedQuote }) {
  const moment = () => citedMoment(props.quote);
  const checked = resource(
    () => (moment()?.checkFile ? moment()!.file : null),
    (id) => api.file(id),
  );
  const shown = () => {
    const m = moment();
    if (m === null) return null;
    if (!m.checkFile) return m;
    const f = checked();
    return f && f.id === m.file && f.mime.toLowerCase().startsWith("video/") ? m : null;
  };
  return (
    <If when={shown()}>
      {(m) => (
        <TextButton
          label={`Play from ${formatTime(m().ms)}`}
          tone="accent"
          meta
          onPress={() => {
            const at = Math.floor(m().ms / 1000);
            closePanel();
            go({ screen: "vault", branch: null, item: m().file, at });
          }}
        />
      )}
    </If>
  );
}

/** One underlying source, with the erase action: asked twice, because it cannot be undone. Also used by a saved document's evidence (spec 0212). */
export function SourceRow(props: { id: string; quote?: CitedQuote }) {
  const outcome = () => eraseOutcome()[props.id];
  return (
    <View class="gap-2 rounded-(--radius-control) bg-surface-2 px-3 py-2" role="group" accessibilityLabel={`Source ${shortId(props.id)}`}>
      <View class="flex-row items-center gap-2">
        <Text class="flex-1 font-mono text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>
          {`Source ${shortId(props.id)}`}
        </Text>
        <If when={eraseAsk() !== props.id && outcome()?.ok !== true}>
          <TextButton
            label="Erase"
            meta
            icon="trash"
            accessibilityLabel={`Erase source ${shortId(props.id)}`}
            onPress={() => askErase(props.id)}
          />
        </If>
      </View>
      <If when={props.quote && eraseAsk() !== props.id && outcome()?.ok !== true}>
        <PlayFrom quote={props.quote!} />
      </If>
      <If when={eraseAsk() === props.id}>
        <View class="gap-2" role="group" accessibilityLabel="Confirm erase">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text">
            Erase this source for good? Its text and its encryption key are destroyed, and the statements that rest on it
            are withdrawn from answers. This cannot be undone and no one can get it back.
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button
              label="Erase for good"
              variant="secondary"
              small
              busy={erasing() === props.id}
              accessibilityLabel={`Confirm erase of source ${shortId(props.id)}`}
              onPress={() => void eraseSource(props.id)}
            />
            <TextButton label="Keep it" meta accessibilityLabel="Keep the source" onPress={keepSource} />
          </View>
        </View>
      </If>
      <If when={outcome()}>
        {(o) => (
          <View role={o().ok ? undefined : "alert"}>
            <Text class={`text-(length:--fs-meta) leading-(--lh-meta) ${o().ok ? "text-text-2" : "text-danger"}`}>{o().text}</Text>
          </View>
        )}
      </If>
    </View>
  );
}

function Block(props: { turn: number; citation: Citation }) {
  const c = () => props.citation;
  let ref: ViewRef | undefined;
  const active = () => evidence()?.index === c().index;
  // Open the panel scrolled to this citation.
  // Whether a citation is part of an open disagreement comes from the conflicts list: loaded once, when a citation is shown.
  ensureConflicts();
  effect(() => {
    if (active()) setTimeout(() => ref?.reveal({ vertical: "start", animated: false }), 0);
  });
  return (
    <View
      ref={ref}
      class={`gap-3 border-l-2 py-4 pl-4 pr-4 ${active() ? "border-accent bg-accent-soft/50" : "border-transparent"} ${
        highlight()?.index === c().index && highlight()?.turn === evidence()?.turn ? "bg-surface-2" : ""
      }`}
    >
      <View class="flex-row items-center gap-2">
        <View class="h-5 min-w-5 items-center justify-center rounded-full bg-accent-soft px-1.5">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent" style={{ fontVariant: ["tabular-nums"] }}>
            {String(c().index)}
          </Text>
        </View>
        <View class="h-5 justify-center rounded-full bg-surface-2 px-2">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{kindOf(c())}</Text>
        </View>
      </View>
      <Markdown text={c().statement} size="ui" />
      <Meter value={c().probability} />
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        {`${c().sources.length} underlying ${c().sources.length === 1 ? "source" : "sources"}`}
      </Text>
      <View class="gap-2">
        <Each of={c().sources} key={(id) => id}>
          {(id) => <SourceRow id={id()} quote={c().quotes?.find((q) => q.source === id())} />}
        </Each>
      </View>
      <If when={conflictOf(c())}>
        {(k) => (
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-warn">Part of an open disagreement</Text>
            <BaseButton
              onPress={() => {
                closePanel();
                go({ screen: "conflicts", branch: null });
              }}
              accessibilityLabel={`See the disagreement: ${k().summary}`}
              class={`rounded-(--radius-control) px-1 ${FOCUS}`}
            >
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent">See it</Text>
            </BaseButton>
          </View>
        )}
      </If>
      <View class="-ml-2 flex-row">
        <WrongButton turn={props.turn} index={c().index} where="panel" />
      </View>
      <CorrectionForm turn={props.turn} index={c().index} where="panel" statement={c().statement} />
    </View>
  );
}

/** The attached files the answer read: "A1 · name", and "An attachment you don't have access to" for one the reader may not see. */
function FilesBlock() {
  const used = () => (turnOf() ? usedFiles(turnOf()!) : []);
  return (
    <If when={used().length > 0}>
      <View class="gap-2 border-b border-border px-4 py-4" role="group" accessibilityLabel="Attached files used">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Attached files the answer read</Text>
        <Each of={used()} key={(u, i) => `${i}:${u.name ?? "hidden"}`}>
          {(u, i) => (
            <View class="flex-row items-center gap-2 rounded-(--radius-control) bg-surface-2 px-3 py-2">
              <View class="h-5 min-w-5 items-center justify-center rounded-full bg-accent-soft px-1.5">
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent">{u().marker ?? `A${i() + 1}`}</Text>
              </View>
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">
                {`${u().marker ?? `A${i() + 1}`} · ${u().name ?? "An attachment you don't have access to"}`}
              </Text>
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

function PanelBody(props: { sheet: boolean }) {
  const turn = turnOf;
  const m = createMotion({ initial: { opacity: 0, translateX: 24 } });
  if (!props.sheet) m.play({ duration: MOTION.panel, keyframes: { opacity: [0, 1], translateX: [24, 0] } });
  if (!props.sheet) keymap.bind("escape", closePanel, { scope: "app" });
  const citations = () => turn()?.answer?.citations ?? [];
  return (
    <View
      class={`h-full border-border bg-surface ${props.sheet ? "" : "border-l"}`}
      style={[{ width: props.sheet ? Math.min(LAYOUT.evidence, windowSize().width) : LAYOUT.evidence }, props.sheet ? {} : m.style]}
      role="region"
      accessibilityLabel="Evidence"
    >
      <View class="h-14 flex-row items-center gap-2 border-b border-border pl-4 pr-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          Evidence
        </Text>
        <View class="h-5 min-w-5 items-center justify-center rounded-full bg-surface-2 px-1.5">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ fontVariant: ["tabular-nums"] }}>
            {String(citations().length)}
          </Text>
        </View>
        <View class="flex-1" />
        <IconButton icon="close" label="Close evidence" onPress={closePanel} />
      </View>
      <Scroll class="flex-1">
        <FilesBlock />
        <View class="py-2">
          <Each of={citations()} key={(c) => c.index}>
            {(c) => (
              <View class="border-b border-border">
                <Block turn={turn()?.id ?? 0} citation={c()} />
              </View>
            )}
          </Each>
        </View>
      </Scroll>
    </View>
  );
}

/**
 * The evidence panel: docked at the right of a wide window, a full-height sheet below 1100. While a document is open beside
 * the chat (spec 0212) that place is the document's, so the evidence comes as a sheet over it.
 */
export function EvidencePanel() {
  const open = () => evidence() !== null && turnOf() !== null;
  const wide = () => windowSize().width >= LAYOUT.sheetBelow && !panelOpen();
  return (
    <>
      <If when={open() && wide()}>
        <PanelBody sheet={false} />
      </If>
      <Sheet
        open={open() && !wide()}
        side="right"
        onOpenChange={(e) => {
          if (!e.open) closePanel();
        }}
        popupClass="h-full"
        backdropClass="bg-text/40"
      >
        <PanelBody sheet />
      </Sheet>
    </>
  );
}
