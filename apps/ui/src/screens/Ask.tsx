import { Clipboard, computed, createMotion, effect, keymap, resource, Scroll, signal, Text, untracked, View, windowSize } from "nsh";
import type { ScrollRef, ViewRef } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { api, ApiError } from "../api";
import type { Citation, Conflict, UnansweredReason } from "../api";
import { go, location } from "../state/router";
import { askForName, greetingName, me, saveOwnName, setNameAside } from "../state/session";
import { chromeBottom, chromeTop, ensureConflicts, keyboardHints, narrow, openConflicts, openCount, touchMin, touchUi } from "../state/shell";
import {
  activeId,
  activeThread,
  addPending,
  ask,
  askNote,
  attachNote,
  canAsk,
  confidenceWords,
  correctionFor,
  dismissCapture,
  draft,
  editComment,
  evidence,
  highlight,
  hintSeen,
  pendingFiles,
  personName,
  rateTurn,
  removePending,
  reask,
  running,
  saveCapture,
  sendComment,
  showEvidence,
  stepLabel,
  stop,
  summarise,
  threadLoad,
  threadLoadError,
  toggleCaptureConfidential,
  toggleSteps,
  stepDetail,
  usedFiles,
  openThread,
} from "../state/thread";
import type { Turn } from "../state/thread";
import { newThread } from "../state/thread";
import { Button, FOCUS, IconButton, LockToggle, TextButton } from "../ui/Button";
import { AttachBar, FileChipView, hiddenFilesLine } from "../ui/Attach";
import { Composer } from "../ui/Composer";
import { BottomFade } from "../ui/Glass";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Callout, Column, Empty, Meter, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { chordLabel, chordOf } from "../state/commands";
import { evidencePlaced, prefs } from "../state/custom";
import { LAYOUT } from "../ui/tokens";
import { MOTION } from "../ui/motion";
import { Markdown } from "../ui/Markdown";
import { answerAsMarkdown, parseBlocks } from "../blocks/model";
import type { Block } from "../blocks/model";
import { BlockMenu, BlockView, PendingBlock } from "../ui/Blocks";
import { changeFor } from "../state/thread";
import { loadPanelWidth, loadSavedDocs, nextVersionText, openInPanel, openSaveAnswer, openSaveBlock, saveAsNextVersion, savedFor, syncPanel } from "../state/docs";
import { besideChat, DocSheet } from "./DocPanel";
import { ChatBesidePanes, FromSideCard, SideChatItem, SideChips, SideSheet } from "./SidePanel";
import { syncSide } from "../state/sides";
import { CorrectionForm, WrongButton } from "./Correction";
import { EvidencePanel, kindOf, registerChip, rememberOpener } from "./Evidence";
import { ShareControl } from "./Share";
import { DeleteRow, headerMode, RenameRow, resetHeader, ThreadActionError, ThreadMenu } from "./ThreadMenu";
import { CarriedCard, EditButton, EditQuestion, ForksList, ForkStatus, LeftOutNote, OriginLine, TurnMore } from "./Forks";
import { canEdit, canFork, editing, leaveThread, threadTitle } from "../state/forks";
import { markSeen } from "../state/runs";
import { relative } from "./Ledger";
import { TC, PULSE } from "../ui/motion";

/** Height of one line of 15-point UI text, so a status mark centres on its row. */
const LINE_UI = 21;

// ---------------------------------------------------------------------------------------
// Inline pieces of an answer

/** `[2]` in the prose: a focusable pill that opens the evidence at that citation. */
function CitationChip(props: { turn: number; index: number }) {
  let ref: ViewRef | undefined;
  const hot = () => highlight()?.turn === props.turn && highlight()?.index === props.index;
  effect(() => {
    if (ref) registerChip(props.turn, props.index, ref);
  });
  return (
    <View
      ref={ref}
      role="button"
      focusable
      accessibilityLabel={`Citation ${props.index}`}
      onPress={() => {
        rememberOpener(props.turn, props.index);
        showEvidence(props.turn, props.index);
      }}
      onFocus={() => highlight.set({ turn: props.turn, index: props.index })}
      onBlur={() => highlight.set(null)}
      onMouseEnter={() => highlight.set({ turn: props.turn, index: props.index })}
      onMouseLeave={() => highlight.set(null)}
      class={`ml-1 mr-0.5 h-5 min-w-5 items-center justify-center rounded-full px-1.5 ${TC()} hover:bg-accent/20 ${FOCUS} ${
        hot() ? "bg-accent/20" : "bg-accent-soft"
      }`}
    >
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent" style={{ fontVariant: ["tabular-nums"] }}>
        {String(props.index)}
      </Text>
    </View>
  );
}

/** `[A1]` in the prose: the first attached file the answer read. It opens the list of files used. */
function FileMarker(props: { turn: number; marker: string }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={`Attached file ${props.marker}`}
      onPress={() => {
        rememberOpener(props.turn, null);
        showEvidence(props.turn, null);
      }}
      class={`ml-1 mr-0.5 h-5 min-w-5 items-center justify-center rounded-full bg-surface-2 px-1.5 ${TC()} hover:bg-accent/20 ${FOCUS}`}
    >
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2" style={{ fontVariant: ["tabular-nums"] }}>
        {props.marker}
      </Text>
    </View>
  );
}

/** Text of the answer between its blocks, as Markdown; `[n]` markers become citation chips, `[A1]` markers file chips. */
function Prose(props: { turn: number; text: string }) {
  return (
    <Markdown
      text={props.text}
      cite={(marker) => {
        const n = /^\d+$/.exec(marker);
        return n ? <CitationChip turn={props.turn} index={Number(marker)} /> : <FileMarker turn={props.turn} marker={marker} />;
      }}
    />
  );
}

/**
 * "Saved in the Vault: name" under an answer, for each document made from it (spec 0212). The list comes from the server
 * (`GET /v1/files?origin_thread=`), so the chips are there after a reload and on another device; a document that was erased,
 * or that this person cannot read, is not listed and shows no chip. Pressing one opens the document beside the conversation.
 */
function SavedChips(props: { turn: Turn }) {
  const docs = () => savedFor(props.turn.serverId);
  return (
    <If when={docs().length > 0}>
      <View class="flex-row flex-wrap gap-2" role="group" accessibilityLabel="Saved from this answer">
        <Each of={docs()} key={(d) => d.id}>
          {(m) => (
            <BaseButton
              onPress={() => openInPanel(m().id)}
              accessibilityLabel={`Saved in the Vault: ${m().name}`}
              class={`h-7 max-w-full flex-row items-center gap-1 self-start rounded-full bg-accent-soft px-3 hover:bg-accent/20 ${FOCUS}`}
            >
              <Icon name="folder" tone="accent" />
              <Text class="min-w-0 shrink text-(length:--fs-meta) leading-(--lh-meta) text-accent" style={{ numberOfLines: 1 }}>{`Saved in the Vault: ${m().name}`}</Text>
            </BaseButton>
          )}
        </Each>
      </View>
    </If>
  );
}

/**
 * The answer: Markdown and blocks in the order they were written (spec 0207). A block is drawn by the app, with the same
 * citation chips as the text; a fence that is not a valid block shows nothing; one still being written shows a placeholder.
 */
function AnswerBody(props: { turn: number; text: string; canSave: boolean }) {
  const segments = () => parseBlocks(props.text);
  const host = () => ({
    cite: (n: number) => <CitationChip turn={props.turn} index={n} />,
    onSave: props.canSave ? (b: Block) => openSaveBlock(props.turn, b) : undefined,
  });
  return (
    <View class="min-w-0 gap-4">
      <Each of={segments()}>
        {(seg) => {
          const s = seg();
          if (s.kind === "markdown") return s.text.trim() === "" ? <View /> : <Prose turn={props.turn} text={s.text} />;
          if (s.kind === "block") return <BlockView block={s.block} host={host()} />;
          if (s.kind === "pending") return <PendingBlock type={s.type} />;
          return <View />;
        }}
      </Each>
    </View>
  );
}

/** After "Ask for a change": the answer offers to become the document's next version. */
function ChangeOffer(props: { turn: Turn }) {
  const ch = () => changeFor()[props.turn.id];
  const offer = () => {
    const c = ch();
    const a = props.turn.answer;
    return c && a ? nextVersionText(c.edit, a.text, a.citations) : null;
  };
  return (
    <If when={ch()}>
      {(c) => (
        <View class="gap-2 rounded-(--radius-card) border border-border bg-surface p-4" role="group" accessibilityLabel={`Change to ${c().name}`}>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{`A change to "${c().name}"`}</Text>
          <If
            when={offer()}
            else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{`This answer has no ${c().edit === "table" ? "table" : c().edit === "chart" ? "chart" : "text"} to save as a version.`}</Text>}
          >
            {(o) => (
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${o().what} can become the next version of the document.`}</Text>
            )}
          </If>
          <If when={c().saved === null} else={
            <BaseButton
              onPress={() => openInPanel(c().id)}
              accessibilityLabel={`Open ${c().name}`}
              class={`h-8 flex-row items-center gap-1 self-start rounded-full bg-accent-soft px-3 ${FOCUS}`}
            >
              <Icon name="check" tone="accent" />
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-accent">{`Saved as version ${c().saved ?? ""}: open it`}</Text>
            </BaseButton>
          }>
            <View class="flex-row flex-wrap items-center gap-2">
              <Button label="Save as the next version" small disabled={offer() === null} busy={c().busy} onPress={() => void saveAsNextVersion(props.turn.id)} />
            </View>
          </If>
          <ErrorLine message={c().error} />
        </View>
      )}
    </If>
  );
}

// ---------------------------------------------------------------------------------------
// Work block

function StepMark(props: { active: boolean }) {
  return (
    <View class="w-4 items-center justify-center" style={{ height: LINE_UI }}>
      <If when={props.active} else={<Icon name="check" tone="ok" />}>
        <View class={`h-2 w-2 rounded-full bg-accent ${PULSE()}`} style={{ animationDuration: MOTION.pulse }} />
      </If>
    </View>
  );
}

function Steps(props: { turn: Turn }) {
  const t = () => props.turn;
  return (
    <View class="gap-2">
      <Each of={t().steps} key={(s) => s.id}>
        {(s, i) => {
          const row = createMotion({ enter: "fadeInUp", duration: MOTION.row });
          return (
            <View class="flex-row items-start gap-2" style={row.style}>
              <StepMark active={t().status === "working" && i() === t().steps.length - 1} />
              <View class="min-w-0 flex-1">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{stepLabel(s().tool)}</Text>
                <If when={stepDetail(s().tool, s().detail)}>
                  {(d) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{d()}</Text>}
                </If>
              </View>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

function WorkBlock(props: { turn: Turn }) {
  const t = () => props.turn;
  return (
    <View class="gap-3">
      <If when={t().ack}>{(a) => <Markdown text={a()} />}</If>
      <If when={t().steps.length > 0}>
        <If when={t().status === "working"} else={<FinishedSteps turn={t()} />}>
          <Steps turn={t()} />
        </If>
      </If>
    </View>
  );
}

/** After the terminal event the rows collapse into one quiet line that expands them again. */
function FinishedSteps(props: { turn: Turn }) {
  const t = () => props.turn;
  return (
    <View class="gap-2">
      <BaseButton
        onPress={() => toggleSteps(t().id)}
        expanded={t().stepsOpen}
        accessibilityLabel={t().stepsOpen ? "Hide steps" : "Show steps"}
        class={`min-w-0 max-w-full flex-row items-center gap-1 self-start rounded-(--radius-control) py-1 pr-2 hover:bg-surface-2 ${FOCUS}`}
      >
        <Icon name={t().stepsOpen ? "chevron-down" : "chevron-right"} tone="text-2" />
        <Text class="min-w-0 shrink text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{summarise(t().steps, t().elapsedMs)}</Text>
      </BaseButton>
      <If when={t().stepsOpen}>
        <View class="pl-1">
          <Steps turn={t()} />
        </View>
      </If>
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// Callouts, sources, footer

/** One plain sentence for why a question went unanswered; none for a turn stored before reasons. */
function reasonLine(reason: UnansweredReason | null | undefined): string | null {
  switch (reason?.kind) {
    case "no_candidates":
      return "Nothing recorded mentions this yet.";
    case "model_said_not_answerable":
      return "What's recorded doesn't answer this.";
    case "no_valid_citations":
      return "I couldn't tie an answer to anything recorded.";
    case "low_confidence":
      return "What's recorded is too uncertain to answer this.";
    default:
      return null;
  }
}

function Callouts(props: { turn: Turn }) {
  const t = () => props.turn;
  // The summary of a conflict an answer names comes from the list; it is loaded once, only when an answer needs it.
  if ((props.turn.answer?.open_conflicts.length ?? 0) > 0) ensureConflicts();
  const conflicts = () => {
    const ids = t().answer?.open_conflicts ?? [];
    return ids.map((id) => openConflicts().find((c) => c.id === id)).filter((c): c is Conflict => c !== undefined);
  };
  return (
    <>
      <If when={t().answer?.basis === "views_only"}>
        <Callout tone="neutral" icon="person" title="Based on people's impressions, not measured facts" />
      </If>
      <If when={(t().answer?.open_conflicts.length ?? 0) > 0}>
        <Callout tone="warn" icon="scale" title="People disagree about this">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
            {conflicts().length > 0
              ? (conflicts()[0]?.summary ?? "")
              : `${t().answer?.open_conflicts.length ?? 0} open disagreement(s) concern this answer.`}
          </Text>
          <BaseButton
            onPress={() => go({ screen: "conflicts", branch: null })}
            accessibilityLabel="See the disagreement"
            class={`mt-1 flex-row items-center gap-1.5 self-start rounded-(--radius-control) ${FOCUS}`}
          >
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-accent">See the disagreement</Text>
            <Icon name="chevron-right" tone="accent" />
          </BaseButton>
        </Callout>
      </If>
      <If when={t().unanswered}>
        {(u) => (
          <Callout tone="neutral" icon="help" title="I couldn't answer that from what's recorded">
            <If when={reasonLine(u().reason)}>
              {(line) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{line()}</Text>}
            </If>
            <If when={u().queued}>
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">It's been added to the questions to ask people.</Text>
              <BaseButton
                onPress={() => go({ screen: "questions", branch: null })}
                accessibilityLabel="See open questions"
                class={`mt-1 flex-row items-center gap-1 self-start rounded-(--radius-control) ${FOCUS}`}
              >
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-accent">See open questions</Text>
                <Icon name="chevron-right" tone="accent" />
              </BaseButton>
            </If>
          </Callout>
        )}
      </If>
      <If when={t().clarify}>{(q) => <Markdown text={q()} />}</If>
      <If when={t().status === "stopped"}>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">You stopped this answer.</Text>
      </If>
      <If when={t().error}>
        {(e) => (
          <Callout tone="danger" icon="alert" title={e()}>
            <BaseButton
              onPress={() => reask(t().id)}
              accessibilityLabel="Try again"
              style={{ minHeight: touchMin(32) }}
              class={`mt-1 h-8 flex-row items-center gap-2 self-start rounded-(--radius-control) border border-danger/40 px-3 hover:bg-surface ${FOCUS}`}
            >
              <Icon name="retry" tone="danger" />
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-danger">Try again</Text>
            </BaseButton>
          </Callout>
        )}
      </If>
    </>
  );
}

function SourceCard(props: { turn: number; citation: Citation }) {
  const c = () => props.citation;
  const hot = () => highlight()?.turn === props.turn && highlight()?.index === c().index;
  const editing = () => correctionFor(props.turn, c().index).open === "cards";
  return (
    <View
      class={`rounded-(--radius-card) border bg-surface ${TC()} ${
        hot() || editing() ? "border-accent bg-accent-soft" : "border-border"
      }`}
    >
      <BaseButton
        onPress={() => {
          rememberOpener(props.turn, c().index);
          showEvidence(props.turn, c().index);
        }}
        accessibilityLabel={`Source ${c().index}: ${c().statement}`}
        class={`gap-2 rounded-(--radius-card) p-3 ${TC()} hover:bg-surface-2 ${FOCUS}`}
      >
        <View class="flex-row items-center justify-between">
          <View class="h-5 min-w-5 items-center justify-center rounded-full bg-accent-soft px-1.5">
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent" style={{ fontVariant: ["tabular-nums"] }}>
              {String(c().index)}
            </Text>
          </View>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{kindOf(c())}</Text>
        </View>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text" style={{ numberOfLines: 2 }}>
          {c().statement}
        </Text>
        <Meter value={c().probability} />
      </BaseButton>
      <View class="px-1 pb-1">
        <WrongButton turn={props.turn} index={c().index} where="cards" />
      </View>
    </View>
  );
}

function Sources(props: { turn: Turn }) {
  const cites = () => props.turn.answer?.citations ?? [];
  const shown = () => cites().slice(0, 4);
  const more = () => Math.max(0, cites().length - 4);
  return (
    <If when={cites().length > 0}>
      <View class="gap-2">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Sources</Text>
        <View
          style={{
            display: "grid",
            gap: 12,
            gridTemplateColumns: windowSize().width >= LAYOUT.stackBelow ? "repeat(4, 1fr)" : "repeat(2, 1fr)",
          }}
        >
          <Each of={shown()} key={(c) => c.index}>
            {(c) => <SourceCard turn={props.turn.id} citation={c()} />}
          </Each>
        </View>
        <Each of={cites()} key={(c) => c.index}>
          {(c) => <CorrectionForm turn={props.turn.id} index={c().index} where="cards" statement={c().statement} />}
        </Each>
        <If when={more() > 0}>
          <BaseButton
            onPress={() => {
              rememberOpener(props.turn.id, null);
              showEvidence(props.turn.id, null);
            }}
            accessibilityLabel={`${more()} more sources`}
            class={`self-start rounded-(--radius-control) px-1 py-1 ${FOCUS}`}
          >
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-accent">{`+${more()} more`}</Text>
          </BaseButton>
        </If>
      </View>
    </If>
  );
}

/** The files attached to a question, as pills under it. */
function TurnFiles(props: { turn: Turn }) {
  return (
    <If when={props.turn.files.length > 0 || props.turn.filesHidden > 0}>
      <View class="flex-row flex-wrap items-center gap-2" role="group" accessibilityLabel="Attached files">
        <Each of={props.turn.files} key={(f) => f.id}>
          {(f) => <FileChipView file={f()} onOpen={() => openInPanel(f().id)} />}
        </Each>
        <If when={props.turn.filesHidden > 0}>
          <View class="h-8 flex-row items-center gap-2 rounded-full border border-dashed border-border px-3">
            <Icon name="lock" tone="text-2" />
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{hiddenFilesLine(props.turn.filesHidden)}</Text>
          </View>
        </If>
      </View>
    </If>
  );
}

/** "Read from A1 · name": the attached files the answer used, opening the evidence panel. */
function FilesRead(props: { turn: Turn }) {
  const used = () => usedFiles(props.turn);
  return (
    <If when={used().length > 0}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Read from</Text>
        <Each of={used()} key={(u, i) => `${i}:${u.name ?? "hidden"}`}>
          {(u, i) => (
            <BaseButton
              onPress={() => {
                rememberOpener(props.turn.id, null);
                showEvidence(props.turn.id, null);
              }}
              accessibilityLabel={`Attached file ${u().marker ?? `A${i() + 1}`}: ${u().name ?? hiddenFilesLine(1)}`}
              class={`h-7 flex-row items-center gap-1 rounded-full bg-surface-2 px-3 hover:bg-accent-soft ${FOCUS}`}
            >
              <Icon name="file" tone="text-2" />
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text">{`${u().marker ?? `A${i() + 1}`} · ${u().name ?? hiddenFilesLine(1)}`}</Text>
            </BaseButton>
          )}
        </Each>
      </View>
    </If>
  );
}

/** "Not helpful" reveals an optional one-line comment. */
function CommentLine(props: { turn: Turn }) {
  const f = () => props.turn.feedback;
  return (
    <>
      <If when={f().commentOpen && !f().sent}>
        <View class="flex-row items-end gap-2">
          <View class="flex-1">
            <Field
              label="Comment on this answer"
              hideLabel
              placeholder="What was missing or wrong? (optional)"
              value={f().comment}
              onChange={(v) => editComment(props.turn.id, v)}
              onSubmit={() => void sendComment(props.turn.id)}
            />
          </View>
          <Button label="Send" variant="secondary" accessibilityLabel="Send comment" onPress={() => void sendComment(props.turn.id)} />
        </View>
      </If>
      <If when={f().sent}>
        <View class="flex-row items-center gap-1">
          <Icon name="check" tone="ok" />
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Thanks, that helps.</Text>
        </View>
      </If>
      <ErrorLine message={f().error} />
    </>
  );
}

/** On a phone the model gets its own line under the confidence row, so it is never cut short. */
const narrowFooter = () => windowSize().width < 600;

/** "High confidence", with the exact figure in a tooltip. */
function Confidence(props: { value: number }) {
  return (
    <View
      focusable
      accessibilityLabel={`${confidenceWords(props.value)}, ${Math.round(props.value * 100)}%`}
      class={`rounded-(--radius-control) px-1 py-1 ${FOCUS}`}
      tooltip={
        <Tooltip placement="top" class="rounded-(--radius-control) bg-text px-2 py-1">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-bg" style={{ fontVariant: ["tabular-nums"] }}>
            {`Confidence ${props.value.toFixed(2)}`}
          </Text>
        </Tooltip>
      }
    >
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{confidenceWords(props.value)}</Text>
    </View>
  );
}

function Footer(props: { turn: Turn }) {
  const t = () => props.turn;
  const copied = signal(false);
  return (
    <If when={t().answer}>
      {(a) => (
        <View class="gap-2">
          {/* On a phone the confidence and the model have a line of their own above the actions, so neither is cut short
              and the row of 44-point actions (with More actions, spec 0228) fits a 320-point screen. */}
          <If when={narrowFooter()}>
            <View class="min-w-0 flex-row flex-wrap items-center gap-1">
              <Confidence value={a().confidence} />
              <If when={a().model}>
                {(m) => (
                  <>
                    <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">·</Text>
                    <Text class="min-w-0 shrink px-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`Answered with ${m().model}`}</Text>
                  </>
                )}
              </If>
            </View>
          </If>
          <View class="flex-row items-center gap-1">
            <If when={!narrowFooter()}>
              <Confidence value={a().confidence} />
            </If>
            <If when={!narrowFooter() ? a().model : null}>
              {(m) => (
                <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>
                  {`· Answered with ${m().model}`}
                </Text>
              )}
            </If>
            <If when={!a().model || narrowFooter()}>
              <View class="flex-1" />
            </If>
            <If when={canAsk()}>
              <IconButton
                icon="thumb-up"
                label="Helpful"
                selected={t().feedback.rating === "helpful"}
                disabled={t().serverId === null}
                onPress={() => void rateTurn(t().id, "helpful")}
              />
              <IconButton
                icon="thumb-down"
                label="Not helpful"
                selected={t().feedback.rating === "not_helpful"}
                disabled={t().serverId === null}
                onPress={() => void rateTurn(t().id, "not_helpful")}
              />
            </If>
            <IconButton
              icon={copied() ? "check" : "copy"}
              label="Copy answer"
              tone={copied() ? "ok" : "text-2"}
              onPress={() => {
                void Clipboard.writeText(a().text.includes("ko:") ? answerAsMarkdown(a().text) : a().text);
                copied.set(true);
                setTimeout(() => copied.set(false), 1500);
              }}
            />
            <If when={canAsk()}>
              <IconButton icon="retry" label="Ask again" onPress={() => reask(t().id)} disabled={running()} />
            </If>
            <If when={true}>
              <BlockMenu
                label="Answer menu"
                copyLabel="Copy answer"
                onCopy={() => void Clipboard.writeText(a().text.includes("ko:") ? answerAsMarkdown(a().text) : a().text)}
                onSave={() => openSaveAnswer(t().id)}
              />
            </If>
            <If when={canFork(t())}>
              <TurnMore turn={t()}>
                <SideChatItem turn={t()} />
              </TurnMore>
            </If>
          </View>
          <CommentLine turn={t()} />
        </View>
      )}
    </If>
  );
}

// ---------------------------------------------------------------------------------------
// Noted, capture offer, hidden turn

/** A message that stated something and asked nothing: one sentence, a quiet check. */
function NotedLine(props: { turn: Turn }) {
  const n = () => props.turn.noted;
  return (
    <If when={n()}>
      {(note) => (
        <View class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="check" tone="text-2" size={20} />
          </View>
          <View class="min-w-0 flex-1 gap-1">
            <Markdown text={note().remembered ? "I'll remember that." : note().text} />
            <If when={note().remembered}>
              <BaseButton
                onPress={() => go({ screen: "memory", branch: null })}
                accessibilityLabel="See it in Memory"
                class={`flex-row items-center gap-1 self-start rounded-(--radius-control) ${FOCUS}`}
              >
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-accent">See it in Memory</Text>
                <Icon name="chevron-right" tone="accent" />
              </BaseButton>
            </If>
          </View>
        </View>
      )}
    </If>
  );
}

/** A quiet card attached to the message that produced it. Never a modal. */
function CaptureCard(props: { turn: Turn }) {
  const t = () => props.turn;
  return (
    <If when={t().capture}>
      {(cap) => (
        <If
          when={cap().status !== "saved"}
          else={
            <View class="flex-row items-start gap-2">
              <View class="pt-0.5">
                <Icon name="check" tone="ok" size={20} />
              </View>
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">Saved. It will be checked against what's already known.</Text>
            </View>
          }
        >
          <View
            class="gap-3 rounded-(--radius-card) border border-border bg-surface p-4"
            role="group"
            accessibilityLabel="Save this to company knowledge?"
          >
            <View class="flex-row items-center gap-2">
              <Icon name="spark" tone="text-2" />
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Save this to company knowledge?</Text>
            </View>
            <View class="border-l-2 border-text-2/40 pl-3">
              <Markdown text={cap().text} size="ui" />
            </View>
            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                label="Save"
                small
                busy={cap().status === "saving"}
                onPress={() => void saveCapture(t().id)}
              />
              <LockToggle
                on={cap().confidential}
                onChange={() => toggleCaptureConfidential(t().id)}
                accessibilityLabel="Save as confidential"
              />
              <View class="flex-1" />
              <TextButton label="Dismiss" accessibilityLabel="Dismiss" onPress={() => void dismissCapture(t().id)} />
            </View>
            <If when={cap().confidential}>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-warn">Only people cleared for confidential knowledge will see this.</Text>
            </If>
            <ErrorLine message={cap().error} />
          </View>
        </If>
      )}
    </If>
  );
}

/** A turn this reader may not see: only who asked and when. */
function HiddenRow(props: { turn: Turn }) {
  const t = () => props.turn;
  return (
    <View
      class="flex-row items-center gap-3 rounded-(--radius-card) border border-dashed border-border px-4 py-3"
      role="group"
      accessibilityLabel="Hidden answer"
    >
      <Icon name="lock" tone="text-2" size={20} />
      <View class="flex-1 gap-0.5">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">You don't have access to this answer</Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
          {`Asked by ${personName(t().asker)}${t().at ? ` · ${relative(t().at ?? "")}` : ""}`}
        </Text>
      </View>
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// A turn, the thread, the empty state

function TurnView(props: { turn: Turn; first: boolean }) {
  const t = () => props.turn;
  const row = createMotion({ enter: "fadeInUp", duration: MOTION.row });
  const answered = createMotion({ initial: { opacity: 0 } });
  const byOther = () => t().asker !== null && t().asker !== me()?.person;
  // Edit (spec 0228): the person's own finished question. With a mouse it shows while the question is hovered or the
  // keyboard is on it; on a phone it is always there, under the question.
  const editable = () => canEdit(t(), me()?.person ?? null);
  const isEditing = () => editing()?.turn === t().id;
  const hovered = signal(false);
  const focused = signal(false);
  const heading = () => `${props.first ? "text-(length:--fs-h1) leading-(--lh-h1)" : "text-(length:--fs-h2) leading-(--lh-h2)"} font-semibold tracking-heading text-text`;
  return (
    <If when={!t().hidden} else={<HiddenRow turn={t()} />}>
      {/* A side chat brought back (spec 0232) is a card of its own, not a question and its answer. */}
      <If when={t().fromSide === null} else={<FromSideCard turn={t()} />}>
      <View class="gap-4" style={row.style}>
        <View class="gap-2" onMouseEnter={() => hovered.set(true)} onMouseLeave={() => hovered.set(false)}>
          <If when={byOther()}>
            <View class="flex-row items-center gap-2">
              <View class="h-6 w-6 items-center justify-center rounded-full bg-accent-soft">
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-accent">{personName(t().asker).charAt(0).toUpperCase()}</Text>
              </View>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                {`${personName(t().asker)} asked${t().at ? ` · ${relative(t().at ?? "")}` : ""}`}
              </Text>
            </View>
          </If>
          <If when={!isEditing()} else={<EditQuestion turn={t()} first={props.first} />}>
            <If
              when={editable() && !touchUi()}
              else={
                <Text class={heading()} role="header">
                  {t().question}
                </Text>
              }
            >
              <View class="flex-row items-start gap-2">
                <Text class={`min-w-0 flex-1 ${heading()}`} role="header">
                  {t().question}
                </Text>
                <EditButton turn={t()} shown={hovered() || focused()} onFocusChange={(f) => focused.set(f)} />
              </View>
            </If>
            <If when={t().standalone !== null && t().standalone !== t().question}>
              <View class="flex-row items-start gap-2">
                <View class="pt-0.5">
                  <Icon name="corner-down-right" tone="text-2" />
                </View>
                <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`Read as: ${t().standalone ?? ""}`}</Text>
              </View>
            </If>
            <If when={editable() && touchUi()}>
              <EditButton turn={t()} shown onFocusChange={(f) => focused.set(f)} />
            </If>
          </If>
        </View>
        <TurnFiles turn={t()} />
        <WorkBlock turn={t()} />
        <If when={t().answer}>
          {(a) => {
            answered.play({ duration: MOTION.row, keyframes: { opacity: [0, 1] } });
            return (
              <View class="gap-6" style={answered.style}>
                <AnswerBody turn={t().id} text={a().text} canSave />
                <SavedChips turn={t()} />
                <ChangeOffer turn={t()} />
                <Callouts turn={t()} />
                <Sources turn={t()} />
                <FilesRead turn={t()} />
                <Footer turn={t()} />
              </View>
            );
          }}
        </If>
        <If when={!t().answer}>
          <Callouts turn={t()} />
        </If>
        <NotedLine turn={t()} />
        <CaptureCard turn={t()} />
        {/* A finished turn with no answer (a statement, a clarifying question) has no action row: More actions stands alone. */}
        <If when={!t().answer && canFork(t())}>
          <View class="flex-row justify-end">
            <TurnMore turn={t()}>
              <SideChatItem turn={t()} />
            </TurnMore>
          </View>
        </If>
        <ForkStatus turn={t()} />
        <SideChips turn={t()} />
      </View>
      </If>
    </If>
  );
}

/** Whether the thread is scrolled to its end (new content then keeps it there). */
const pinned = signal(true);
let scrollToEnd: () => void = () => {};

function ThreadView() {
  let scroller: ScrollRef | undefined;
  let end: ViewRef | undefined;
  let auto = 0; // when we last scrolled ourselves: those scroll events say nothing about the person
  const toEnd = () => {
    if (!pinned()) return;
    auto = Date.now();
    end?.reveal({ vertical: "end", animated: false });
  };
  scrollToEnd = () => {
    pinned.set(true);
    auto = Date.now();
    end?.reveal({ vertical: "end", animated: true });
  };
  effect(() => {
    activeThread();
    setTimeout(toEnd, 30);
    setTimeout(toEnd, 250);
  });
  effect(() => {
    activeId();
    pinned.set(true);
  });
  return (
    <Scroll
      ref={scroller}
      class="flex-1"
      style={{ maskImage: "linear-gradient(180deg, #0000, #000 4%, #000 94%, #0000)" }}
      onScroll={({ offset, contentSize, size }) => {
        if (Date.now() - auto < 600) return;
        pinned.set(offset.y + size.height >= contentSize.height - 64);
      }}
    >
      <Column class="gap-12 pt-8">
        <LeftOutNote />
        <View
          class="gap-12"
          onLayout={() => {
            setTimeout(toEnd, 0);
          }}
        >
          <Each of={activeThread()?.turns ?? []} key={(t) => t.id}>
            {(t, i) => <TurnView turn={t()} first={i() === 0} />}
          </Each>
        </View>
        <View ref={end} class="h-40" />
      </Column>
    </Scroll>
  );
}

function Greeting() {
  const name = () => (me() ? greetingName(me()!) : "");
  // A phone breaks it where the two halves are about equal, not after "know," with the name alone below.
  const text = () => `What would you like${narrow() ? "\n" : " "}to know${name() ? `, ${name()}` : ""}?`;
  return (
    <Text class="text-center text-(length:--fs-h1) leading-(--lh-h1) font-semibold tracking-heading text-text" role="header">
      {text()}
    </Text>
  );
}

/**
 * "What should we call you?", once, under the greeting, while the name is still the start of the person's address
 * (a sign-in by emailed link with no name given). Saving names them everywhere; "Not now" sets it aside on this device.
 */
function NamePrompt() {
  const name = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);
  const save = async () => {
    if (name().trim() === "" || busy()) return;
    busy.set(true);
    error.set(null);
    try {
      await saveOwnName(name());
    } catch (e) {
      error.set(e instanceof ApiError && e.code === "scim_managed" ? "Your company's sign-in sets your name, so it can't be changed here." : "That name wasn't saved. Try again.");
    } finally {
      busy.set(false);
    }
  };
  return (
    <View
      class="w-full gap-3 rounded-(--radius-card) border border-border bg-surface p-4"
      style={{ maxWidth: LAYOUT.column }}
      role="group"
      accessibilityLabel="Your name"
    >
      <Text class="text-(length:--fs-compose) leading-(--lh-compose) font-medium text-text">What should we call you?</Text>
      <Field label="Your name" hideLabel value={name()} onChange={(v) => name.set(v)} onSubmit={() => void save()} placeholder="Your name" />
      <ErrorLine message={error()} />
      <View class="flex-row items-center justify-end gap-2">
        <TextButton label="Not now" tone="quiet" onPress={setNameAside} />
        <Button label="Save name" small busy={busy()} disabled={name().trim() === ""} onPress={() => void save()} />
      </View>
    </View>
  );
}

/**
 * How many suggestions fit under the composer. On a short phone (320 by 568) the whole empty state is taller than the
 * screen and centring it pushed the greeting up under the top-bar icons, so what does not fit is left out: the
 * greeting, the composer and the attach row are fixed, each suggestion takes about 76 points.
 */
function fitSuggestions(): number {
  if (!narrow()) return 4;
  const free = windowSize().height - chromeTop() - chromeBottom();
  return Math.max(0, Math.min(4, Math.floor((free - 250) / 76)));
}

function Suggestions() {
  const ontology = resource(() => api.ontology());
  const suggestions = computed(() => {
    const out: string[] = [];
    for (const t of ontology()?.types ?? []) {
      if (out.length >= 3) break;
      out.push(`What do we know about our ${t.name}s?`);
    }
    if (openCount() > 0) out.push("What do people disagree about?");
    return out.slice(0, fitSuggestions());
  });
  // A phone: a tidy list, each row the full width, the text at the left and wrapping inside the row. Wider: a wrapping row of pills.
  return (
    <If when={suggestions().length > 0}>
      <View
        class={touchUi() ? "w-full gap-2" : "w-full flex-row flex-wrap justify-center gap-2"}
        style={{ maxWidth: LAYOUT.column }}
        role="group"
        accessibilityLabel="Suggested questions"
      >
        <Each of={suggestions()} key={(s) => s}>
          {(s) => (
            <BaseButton
              onPress={() => {
                draft.set(s());
                ask();
              }}
              accessibilityLabel={s()}
              class={`min-w-0 flex-row items-center gap-3 border border-control bg-surface px-4 py-2 ${TC()} hover:bg-surface-2 ${FOCUS} ${
                touchUi() ? "w-full rounded-(--radius-card)" : "max-w-full rounded-full"
              }`}
              style={{ minHeight: touchUi() ? 44 : 36 }}
            >
              <Icon name="spark" tone="text-2" />
              <Text class="min-w-0 shrink text-(length:--fs-ui) leading-(--lh-ui) text-text">{s()}</Text>
            </BaseButton>
          )}
        </Each>
      </View>
    </If>
  );
}

function JumpPill() {
  return (
    <If when={activeThread() !== null && !pinned()}>
      <BaseButton
        onPress={() => scrollToEnd()}
        accessibilityLabel="Jump to latest"
        class={`mb-2 h-8 flex-row items-center gap-1 rounded-full border border-border bg-surface px-3 shadow-float dark:shadow-float-dark ${FOCUS}`}
      >
        <Icon name="chevron-down" tone="text-2" />
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text">Jump to latest</Text>
      </BaseButton>
    </If>
  );
}

/** The slim header of a server thread: its title, who it is shared with, and Share. */
function ThreadHeader() {
  const th = () => activeThread();
  const owner = () => th()?.people.find((p) => p.role === "owner");
  const others = () => (th()?.people.length ?? 1) - 1;
  const sharedLine = () => {
    const t = th();
    if (!t) return "";
    if (t.role === "owner") return others() > 0 ? `Shared with ${others()} ${others() === 1 ? "person" : "people"}` : "";
    return `${owner()?.display_name ?? "Someone"} shared this with you as ${t.role === "viewer" ? "a viewer" : "a participant"}`;
  };
  const isOwner = () => th()?.role === "owner";
  const forkCount = () => th()?.forks.length ?? 0;
  // Switching threads drops a half-finished rename or delete.
  effect(() => {
    th()?.id;
    resetHeader();
  });
  return (
    <If when={th()?.id}>
      <View class="relative min-h-12 flex-row items-center gap-3 px-4 py-2">
        <If when={headerMode() === "title" || !isOwner()}>
          <Text class={`text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text ${narrowFooter() ? "hidden" : ""}`} style={{ numberOfLines: 1, flexShrink: 1 }} role="header">
            {threadTitle(th())}
          </Text>
          <If when={sharedLine() !== ""}>
            <View class="h-6 flex-row items-center gap-1 rounded-full bg-surface-2 px-2">
              <Icon name="users" tone="text-2" />
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>{sharedLine()}</Text>
            </View>
          </If>
          <View class="flex-1" />
          <ShareControl />
          <If when={isOwner() || forkCount() > 0}>
            <ThreadMenu title={th()?.title ?? ""} owner={isOwner()} forks={forkCount()} />
          </If>
        </If>
        <If when={isOwner() && headerMode() === "rename"}>
          <RenameRow />
        </If>
        <If when={isOwner() && headerMode() === "delete"}>
          <DeleteRow />
        </If>
        {/* The list of branches hangs from the header's right end, under its menu. */}
        <View class="absolute bottom-0 right-4">
          <ForksList />
        </View>
      </View>
      <OriginLine />
      <ThreadActionError />
    </If>
  );
}

/** Where the composer would be, for a person who can read this thread but not ask in it. */
function ReadOnlyNote() {
  const owner = () => activeThread()?.people.find((p) => p.role === "owner")?.display_name ?? "the owner";
  return (
    <View
      class="w-full flex-row items-center gap-3 rounded-(--radius-composer) border border-border bg-surface-2 px-4 py-3"
      style={{ maxWidth: LAYOUT.column }}
      role="group"
      accessibilityLabel="Read only"
    >
      <Icon name="lock" tone="text-2" size={20} />
      <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
        {`You can read this conversation but not ask in it. ${owner()} shared it with you as a viewer.`}
      </Text>
    </View>
  );
}

function LoadState() {
  return (
    <View class="flex-1">
      <Column class="gap-6 pt-8">
        <If when={threadLoad() === "loading"}>
          <Skeleton rows={2} />
        </If>
        <If when={threadLoad() === "missing"}>
          <Empty icon="lock" title="This conversation isn't available">
            <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
              It may have been deleted, or it was never shared with you.
            </Text>
            <View class="mt-4">
              <Button label="New question" onPress={() => { newThread(); go({ screen: "ask", branch: null }); }} />
            </View>
          </Empty>
        </If>
        <If when={threadLoad() === "error"}>
          <ErrorLine
            message={threadLoadError()}
            onRetry={() => {
              const id = location().screen === "ask" ? (location().thread ?? null) : null;
              if (id !== null) void openThread(id);
            }}
          />
        </If>
      </Column>
    </View>
  );
}

/** The line under the empty composer: the keys that are really bound (a person may have changed them). */
function composerHint(): string {
  const send = prefs().send_on_enter ? "Enter to send · Shift+Enter for a new line" : `${keymap.label("mod+enter")} to send · Enter for a new line`;
  const jump = chordOf("composer.focus");
  return jump ? `${send} · ${chordLabel(jump)} to jump here` : send;
}

/** The conversation: the thread, its header and the composer. */
function Conversation() {
  // A new chat from here (spec 0228) is a thread with no turns yet: it opens as the empty state, under its header.
  const empty = () => (activeThread()?.turns.length ?? 0) === 0;
  const carried = () => activeThread()?.carried != null;
  return (
    <View class="flex-1">
      <If when={threadLoad() === "idle"} else={<LoadState />}>
        <ThreadHeader />
        <If when={!empty()}>
          <ThreadView />
        </If>
        {/* One composer instance: it sits in the middle of the empty state, then docks. */}
        <View
          class={
            empty()
              ? "flex-1 items-center justify-center gap-6 px-4 pb-12"
              : "absolute inset-x-0 bottom-0 items-center px-4 pb-4 pt-8"
          }
          style={empty() ? (narrow() ? { paddingTop: chromeTop(), paddingBottom: chromeBottom() } : undefined) : { pointerEvents: "box-none" }}
        >
          <If when={!empty()}>
            <BottomFade below={chromeBottom()} />
          </If>
          <If when={empty() && carried()}>
            <CarriedCard />
          </If>
          <If when={empty()}>
            <Greeting />
          </If>
          <If when={empty() && askForName()}>
            <NamePrompt />
          </If>
          <JumpPill />
          <If when={canAsk()} else={<ReadOnlyNote />}>
            <If when={pendingFiles().length > 0}>
              <View class="w-full flex-row flex-wrap gap-2" style={{ maxWidth: LAYOUT.column }} role="group" accessibilityLabel="Files for this question">
                <Each of={pendingFiles()} key={(f) => f.id}>
                  {(f) => <FileChipView file={f()} onRemove={() => removePending(f().id)} />}
                </Each>
              </View>
            </If>
            <Composer
              value={draft()}
              onChange={(v) => draft.set(v)}
              onSend={ask}
              onStop={() => void stop()}
              running={running()}
              placeholder={narrow() ? "Ask a question…" : "Ask anything about the company…"}
              accessibilityLabel="Question"
              autoFocus
            />
            <AttachBar kind="ask" where={() => "personal"} onAttach={async (c) => addPending(c)} note={attachNote()} disabled={running()} />
            {/* Spec 0230 rule 4: the person has the most answers running at once; the question stays above. */}
            <If when={askNote()}>
              {(n) => (
                <View role="alert" class="w-full flex-row items-start gap-2" style={{ maxWidth: LAYOUT.column }}>
                  <View class="pt-0.5">
                    <Icon name="alert" tone="warn" />
                  </View>
                  <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{n()}</Text>
                </View>
              )}
            </If>
            <If when={!hintSeen() && keyboardHints()}>
              <Text class="max-w-full text-center text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{composerHint()}</Text>
            </If>
          </If>
          <If when={empty() && !(carried() && narrow())}>
            <Suggestions />
          </If>
        </View>
      </If>
    </View>
  );
}

/**
 * The Ask screen. A document opened from the conversation (spec 0212) sits at its right on a desktop or a tablet in
 * landscape, a handle between them, or is a sheet over it on a phone; the address (`?doc=`) says which, so a reload, a link
 * and the back button bring it back.
 */
export function Ask() {
  // The document the address names: loaded into the panel, or the panel closed. Leaving the Ask screen changes nothing here
  // (the Vault page may be opening the same document on the same state).
  effect(() => {
    const l = location();
    if (l.screen !== "ask") return;
    const doc = l.doc ?? null;
    untracked(() => syncPanel(doc));
  });
  // The side chat the address names (spec 0232): loaded into the panel, a new one kept while it is unasked, or closed.
  effect(() => {
    const l = location();
    if (l.screen !== "ask") return;
    const thread = l.thread ?? null;
    const side = l.side ?? null;
    const doc = l.doc ?? null;
    untracked(() => syncSide(thread, side, doc));
  });
  // The documents saved from this thread's answers, for the "Saved in the Vault" chips.
  effect(() => {
    const th = activeId();
    untracked(() => void loadSavedDocs(th));
  });
  // Another thread on screen: an edit, a fork's failure, the list of branches and another branch's note are dropped.
  effect(() => {
    const id = activeId();
    untracked(() => leaveThread(id));
  });
  // Spec 0230 rule 5: the thread on screen, and every answer it gets while it is, counts as seen (Recent's dot).
  effect(() => {
    const th = activeThread();
    if (th?.id) {
      const id = th.id;
      const at = th.turns.reduce<string | null>((m, t) => (t.at && (m === null || t.at > m) ? t.at : m), null);
      untracked(() => markSeen(id, at));
    }
  });
  // The panel's width is kept for this viewer.
  effect(() => {
    const person = me()?.person ?? null;
    untracked(() => void loadPanelWidth(person));
  });
  return (
    <View class="flex-1 flex-row">
      <If
        when={besideChat()}
        else={
          <>
            <Conversation />
            <DocSheet />
            <SideSheet />
          </>
        }
      >
        <ChatBesidePanes chat={<Conversation />} />
      </If>
      <If when={!evidencePlaced()}>
        <EvidencePanel />
      </If>
    </View>
  );
}
