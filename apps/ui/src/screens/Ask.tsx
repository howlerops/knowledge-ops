import { Clipboard, computed, createMotion, effect, resource, Scroll, signal, Text, View, windowSize } from "nsh";
import type { ScrollRef, ViewRef } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { api } from "../api";
import type { Citation, Conflict } from "../api";
import { go } from "../state/router";
import { firstName, me } from "../state/session";
import { openConflicts } from "../state/shell";
import {
  activeId,
  activeThread,
  ask,
  confidenceWords,
  draft,
  evidence,
  highlight,
  hintSeen,
  reask,
  running,
  showEvidence,
  stepLabel,
  stop,
  summarise,
  toggleSteps,
} from "../state/thread";
import type { Turn } from "../state/thread";
import { FOCUS, IconButton } from "../ui/Button";
import { Composer } from "../ui/Composer";
import { Icon } from "../ui/Icon";
import { Callout, Column, Meter } from "../ui/Parts";
import { LAYOUT, MOTION } from "../ui/tokens";
import { EvidencePanel, kindOf, registerChip, rememberOpener } from "./Evidence";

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
      class={`mx-0.5 h-5 min-w-5 items-center justify-center rounded-full px-1.5 transition-colors duration-120 hover:bg-accent/20 ${FOCUS} ${
        hot() ? "bg-accent/20" : "bg-accent-soft"
      }`}
    >
      <Text class="text-meta font-medium text-accent" style={{ fontVariant: ["tabular-nums"] }}>
        {String(props.index)}
      </Text>
    </View>
  );
}

/** The answer's paragraphs; `[n]` markers become citation chips. */
function Prose(props: { turn: number; text: string }) {
  const paragraphs = props.text
    .split(/\n{2,}/)
    .map((p) => p.trim())
    .filter((p) => p !== "");
  return (
    <View class="gap-4">
      {paragraphs.map((p) => (
        <Text class="text-prose text-text">
          {p.split(/(\[\d+\])/).map((seg) => {
            const m = /^\[(\d+)\]$/.exec(seg);
            return m ? <CitationChip turn={props.turn} index={Number(m[1])} /> : seg;
          })}
        </Text>
      ))}
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// Work block

function StepMark(props: { active: boolean }) {
  return (
    <View class="w-4 items-center justify-center" style={{ height: LINE_UI }}>
      <If when={props.active} else={<Icon name="check" tone="ok" />}>
        <View class="h-2 w-2 rounded-full bg-accent animate-pulse" style={{ animationDuration: MOTION.pulse }} />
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
              <Text class="flex-1 text-ui text-text">
                {stepLabel(s().tool)}
                <If when={s().detail}>
                  <Text class="text-text-2">{`  ${s().detail}`}</Text>
                </If>
              </Text>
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
      <If when={t().ack}>{(a) => <Text class="text-prose text-text">{a()}</Text>}</If>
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
        class={`flex-row items-center gap-1 self-start rounded-control py-1 pr-2 hover:bg-surface-2 ${FOCUS}`}
      >
        <Icon name={t().stepsOpen ? "chevron-down" : "chevron-right"} tone="text-2" />
        <Text class="text-ui text-text-2">{summarise(t().steps, t().elapsedMs)}</Text>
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

function Callouts(props: { turn: Turn }) {
  const t = () => props.turn;
  const conflicts = () => {
    const ids = t().answer?.open_conflicts ?? [];
    return ids.map((id) => openConflicts().find((c) => c.id === id)).filter((c): c is Conflict => c !== undefined);
  };
  return (
    <>
      <If when={(t().answer?.open_conflicts.length ?? 0) > 0}>
        <Callout tone="warn" icon="scale" title="People disagree about this">
          <Text class="text-ui text-text">
            {conflicts().length > 0
              ? (conflicts()[0]?.summary ?? "")
              : `${t().answer?.open_conflicts.length ?? 0} open disagreement(s) concern this answer.`}
          </Text>
          <BaseButton
            onPress={() => go({ screen: "conflicts", branch: null })}
            accessibilityLabel="See the disagreement"
            class={`mt-1 flex-row items-center gap-1 self-start rounded-control ${FOCUS}`}
          >
            <Text class="text-ui font-medium text-accent">See the disagreement</Text>
            <Icon name="chevron-right" tone="accent" />
          </BaseButton>
        </Callout>
      </If>
      <If when={t().unanswered}>
        {(u) => (
          <Callout tone="neutral" icon="help" title="I couldn't answer that from what's recorded">
            <If when={u().queued}>
              <Text class="text-ui text-text-2">It's been added to the questions to ask people.</Text>
              <BaseButton
                onPress={() => go({ screen: "questions", branch: null })}
                accessibilityLabel="See open questions"
                class={`mt-1 flex-row items-center gap-1 self-start rounded-control ${FOCUS}`}
              >
                <Text class="text-ui font-medium text-accent">See open questions</Text>
                <Icon name="chevron-right" tone="accent" />
              </BaseButton>
            </If>
          </Callout>
        )}
      </If>
      <If when={t().clarify}>{(q) => <Text class="text-prose text-text">{q()}</Text>}</If>
      <If when={t().status === "stopped"}>
        <Text class="text-ui text-text-2">You stopped this answer.</Text>
      </If>
      <If when={t().error}>
        {(e) => (
          <Callout tone="danger" icon="alert" title={e()}>
            <BaseButton
              onPress={() => reask(t().id)}
              accessibilityLabel="Try again"
              class={`mt-1 h-8 flex-row items-center gap-2 self-start rounded-control border border-danger/40 px-3 hover:bg-surface ${FOCUS}`}
            >
              <Icon name="retry" tone="danger" />
              <Text class="text-ui font-medium text-danger">Try again</Text>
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
  return (
    <BaseButton
      onPress={() => {
        rememberOpener(props.turn, c().index);
        showEvidence(props.turn, c().index);
      }}
      accessibilityLabel={`Source ${c().index}: ${c().statement}`}
      class={`gap-2 rounded-card border bg-surface p-3 transition-colors duration-120 hover:bg-surface-2 ${FOCUS} ${
        hot() ? "border-accent bg-accent-soft" : "border-border"
      }`}
    >
      <View class="flex-row items-center justify-between">
        <View class="h-5 min-w-5 items-center justify-center rounded-full bg-accent-soft px-1.5">
          <Text class="text-meta font-medium text-accent" style={{ fontVariant: ["tabular-nums"] }}>
            {String(c().index)}
          </Text>
        </View>
        <Text class="text-meta text-text-2">{kindOf(c())}</Text>
      </View>
      <Text class="text-meta text-text" style={{ numberOfLines: 2 }}>
        {c().statement}
      </Text>
      <Meter value={c().probability} />
    </BaseButton>
  );
}

function Sources(props: { turn: Turn }) {
  const cites = () => props.turn.answer?.citations ?? [];
  const shown = () => cites().slice(0, 4);
  const more = () => Math.max(0, cites().length - 4);
  return (
    <If when={cites().length > 0}>
      <View class="gap-2">
        <Text class="text-meta font-medium text-text-2">Sources</Text>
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
        <If when={more() > 0}>
          <BaseButton
            onPress={() => {
              rememberOpener(props.turn.id, null);
              showEvidence(props.turn.id, null);
            }}
            accessibilityLabel={`${more()} more sources`}
            class={`self-start rounded-control px-1 py-1 ${FOCUS}`}
          >
            <Text class="text-ui font-medium text-accent">{`+${more()} more`}</Text>
          </BaseButton>
        </If>
      </View>
    </If>
  );
}

function Footer(props: { turn: Turn }) {
  const t = () => props.turn;
  const copied = signal(false);
  return (
    <If when={t().answer}>
      {(a) => (
        <View class="flex-row items-center gap-1">
          <View
            focusable
            accessibilityLabel={`${confidenceWords(a().confidence)}, ${Math.round(a().confidence * 100)}%`}
            class={`rounded-control px-1 py-1 ${FOCUS}`}
            tooltip={
              <Tooltip placement="top" class="rounded-control bg-text px-2 py-1">
                <Text class="text-meta text-bg" style={{ fontVariant: ["tabular-nums"] }}>
                  {`Confidence ${a().confidence.toFixed(2)}`}
                </Text>
              </Tooltip>
            }
          >
            <Text class="text-meta text-text-2">{confidenceWords(a().confidence)}</Text>
          </View>
          <View class="flex-1" />
          <IconButton
            icon={copied() ? "check" : "copy"}
            label="Copy answer"
            tone={copied() ? "ok" : "text-2"}
            onPress={() => {
              void Clipboard.writeText(a().text);
              copied.set(true);
              setTimeout(() => copied.set(false), 1500);
            }}
          />
          <IconButton icon="retry" label="Ask again" onPress={() => reask(t().id)} disabled={running()} />
        </View>
      )}
    </If>
  );
}

// ---------------------------------------------------------------------------------------
// A turn, the thread, the empty state

function TurnView(props: { turn: Turn; first: boolean }) {
  const t = () => props.turn;
  const row = createMotion({ enter: "fadeInUp", duration: MOTION.row });
  const answered = createMotion({ initial: { opacity: 0 } });
  return (
    <View class="gap-4" style={row.style}>
      <Text class={`${props.first ? "text-h1" : "text-h2"} font-semibold tracking-heading text-text`} role="header">
        {t().question}
      </Text>
      <WorkBlock turn={t()} />
      <If when={t().answer}>
        {(a) => {
          answered.play({ duration: MOTION.row, keyframes: { opacity: [0, 1] } });
          return (
            <View class="gap-6" style={answered.style}>
              <Prose turn={t().id} text={a().text} />
              <Callouts turn={t()} />
              <Sources turn={t()} />
              <Footer turn={t()} />
            </View>
          );
        }}
      </If>
      <If when={!t().answer}>
        <Callouts turn={t()} />
      </If>
    </View>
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
      onScroll={({ offset, contentSize, size }) => {
        if (Date.now() - auto < 600) return;
        pinned.set(offset.y + size.height >= contentSize.height - 64);
      }}
    >
      <Column class="gap-12 pt-8">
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
  const name = () => (me() ? firstName(me()!) : "");
  return (
    <Text class="text-center text-h1 font-semibold tracking-heading text-text" role="header">
      {`What would you like to know, ${name()}?`}
    </Text>
  );
}

function Suggestions() {
  const ontology = resource(() => api.ontology());
  const suggestions = computed(() => {
    const out: string[] = [];
    for (const t of ontology()?.types ?? []) {
      if (out.length >= 3) break;
      out.push(`What do we know about our ${t.name}s?`);
    }
    if (openConflicts().length > 0) out.push("What do people disagree about?");
    return out.slice(0, 4);
  });
  return (
    <If when={suggestions().length > 0}>
      <View class="flex-row flex-wrap justify-center gap-2" style={{ maxWidth: LAYOUT.column }}>
        <Each of={suggestions()} key={(s) => s}>
          {(s) => (
            <BaseButton
              onPress={() => {
                draft.set(s());
                ask();
              }}
              accessibilityLabel={s()}
              class={`h-8 flex-row items-center gap-2 rounded-full border border-border bg-surface px-3 transition-colors duration-120 hover:bg-surface-2 ${FOCUS}`}
            >
              <Icon name="spark" tone="text-2" />
              <Text class="text-meta text-text">{s()}</Text>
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
        <Text class="text-meta text-text">Jump to latest</Text>
      </BaseButton>
    </If>
  );
}

export function Ask() {
  const empty = () => activeThread() === null;
  return (
    <View class="flex-1 flex-row">
      <View class="flex-1">
        <If when={!empty()}>
          <ThreadView />
        </If>
        {/* One composer instance: it sits in the middle of the empty state, then docks. */}
        <View
          class={
            empty()
              ? "flex-1 items-center justify-center gap-6 px-4 pb-12"
              : "absolute inset-x-0 bottom-0 items-center bg-linear-to-t from-bg via-bg/95 to-bg/0 px-4 pb-4 pt-8"
          }
          style={empty() ? undefined : { pointerEvents: "box-none" }}
        >
          <If when={empty()}>
            <Greeting />
          </If>
          <JumpPill />
          <Composer
            value={draft()}
            onChange={(v) => draft.set(v)}
            onSend={ask}
            onStop={stop}
            running={running()}
            placeholder="Ask anything about the company…"
            accessibilityLabel="Question"
            autoFocus
          />
          <If when={!hintSeen()}>
            <Text class="text-meta text-text-2">Enter to send · Shift+Enter for a new line · / to jump here</Text>
          </If>
          <If when={empty()}>
            <Suggestions />
          </If>
        </View>
      </View>
      <EvidencePanel />
    </View>
  );
}
