// The pieces of spec 0228 on the Ask screen: the per-turn "More actions" menu (Branch from here, New chat from here), the
// line that says a fork is being made or failed, Edit on the person's own question, the origin line under the header, the
// one-time note about messages left out of a branch, the Carried over card of a new chat, and the list of branches the
// header's menu opens. State is in `state/forks.ts`.

import { safeArea, signal, Text, View } from "nsh";
import type { JSX } from "nsh";
import { Button as BaseButton, Menu, MenuItem, Popover, Sheet } from "nsh/base";
import { go } from "../state/router";
import { narrow, touchMin } from "../state/shell";
import { activeId, activeThread, anyWorking } from "../state/thread";
import type { Turn } from "../state/thread";
import {
  askInBranch,
  branchFrom,
  cancelEdit,
  editText,
  editing,
  forkErrors,
  forking,
  forksOpen,
  forkTitle,
  kindLabel,
  leftOut,
  leftOutLine,
  newChatFrom,
  startEdit,
  threadTitle,
} from "../state/forks";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { material } from "../ui/Glass";
import { Icon } from "../ui/Icon";
import { MOTION, PULSE, TC } from "../ui/motion";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { relative } from "./Ledger";

// ---------------------------------------------------------------------------------------
// A turn: More actions, the status line, Edit

const ITEM = "h-11 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2 disabled:opacity-50";

/** "⋯" at the end of a finished turn's action row: Branch from here, New chat from here. Viewers have it too. */
export function TurnMore(props: { turn: Turn; children?: JSX.Element }) {
  const t = () => props.turn;
  const mine = () => forking()?.turn === t().id;
  // While an answer is being written, or another fork is being made, nothing can be forked.
  const off = () => anyWorking() || forking() !== null;
  const trigger = (
    <View
      role="button"
      focusable
      accessibilityLabel="More actions"
      style={{ minWidth: touchMin(32), minHeight: touchMin(32) }}
      class={`h-8 w-8 items-center justify-center rounded-(--radius-control) ${TC()} hover:bg-surface-2 ${FOCUS} ${mine() ? "opacity-50" : ""}`}
    >
      <Icon name="dots" tone="text-2" />
    </View>
  );
  return (
    <Menu
      align="end"
      offset={8}
      trigger={trigger}
      popupClass="w-60 max-w-full rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
    >
      <MenuItem
        disabled={off()}
        accessibilityLabel="Branch from here"
        onSelect={() => branchFrom(t().id)}
        style={{ minHeight: touchMin(40) }}
        class={ITEM}
      >
        <Icon name="fork" tone="text-2" />
        <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
          {mine() && forking()?.mode === "branch" ? "Making a branch…" : "Branch from here"}
        </Text>
      </MenuItem>
      <MenuItem
        disabled={off()}
        accessibilityLabel="New chat from here"
        onSelect={() => newChatFrom(t().id)}
        style={{ minHeight: touchMin(40) }}
        class={ITEM}
      >
        <Icon name="chat" tone="text-2" />
        <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
          {mine() && forking()?.mode === "split" ? "Starting a new chat…" : "New chat from here"}
        </Text>
      </MenuItem>
      {props.children}
    </Menu>
  );
}

/** Under a turn: the fork being made from it, or why it failed. */
export function ForkStatus(props: { turn: Turn }) {
  const words = () => {
    const f = forking();
    if (f === null || f.turn !== props.turn.id) return null;
    return f.mode === "split" ? "Starting a new chat…" : "Making a branch…";
  };
  return (
    <>
      <If when={words()}>
        {(w) => (
          <View class="flex-row items-center gap-2">
            <View class={`h-2 w-2 rounded-full bg-accent ${PULSE()}`} style={{ animationDuration: MOTION.pulse }} />
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{w()}</Text>
          </View>
        )}
      </If>
      <ErrorLine message={forkErrors()[props.turn.id] ?? null} />
    </>
  );
}

/**
 * "Edit" on the person's own question. On a phone it is always there under the question; with a mouse it shows while the
 * pointer is over the question or the keyboard is on it (it keeps its place, so nothing moves when it appears).
 */
export function EditButton(props: { turn: Turn; shown: boolean; onFocusChange: (focused: boolean) => void }) {
  return (
    <View
      role="button"
      focusable
      accessibilityLabel="Edit question"
      onPress={() => startEdit(props.turn.id)}
      onFocus={() => props.onFocusChange(true)}
      onBlur={() => props.onFocusChange(false)}
      style={{ minHeight: touchMin(), opacity: props.shown ? 1 : 0 }}
      class={`h-(--control-h-sm) flex-none flex-row items-center gap-1 self-start rounded-(--radius-pill) px-2 ${TC()} hover:bg-surface-2 ${FOCUS}`}
    >
      <Icon name="pen" tone="text-2" />
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Edit</Text>
    </View>
  );
}

/** The question as a text field: Cancel, and Ask in a branch (the conversation itself is not changed). */
export function EditQuestion(props: { turn: Turn; first: boolean }) {
  const text = () => editing()?.text ?? "";
  const busy = () => forking()?.turn === props.turn.id;
  return (
    <View class="gap-2" role="group" accessibilityLabel="Edit your question">
      <Field label="Edited question" hideLabel multiline compact value={text()} onChange={editText} />
      <View class="flex-row flex-wrap items-center justify-end gap-2">
        <TextButton label="Cancel" accessibilityLabel="Cancel editing" onPress={cancelEdit} />
        <Button
          label="Ask in a branch"
          small
          icon="fork"
          busy={busy()}
          disabled={text().trim() === "" || anyWorking()}
          onPress={() => void askInBranch()}
        />
      </View>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        {props.first ? "It's asked in a new conversation. This one stays as it is." : "It's asked in a new branch. This conversation stays as it is."}
      </Text>
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// The thread: where it came from, what was left out, what it carries

/** Under the header's title: "Branched from ‹parent›" or "New chat from ‹parent›", the title opening the parent. */
export function OriginLine() {
  const origin = () => {
    const o = activeThread()?.origin ?? null;
    return o !== null && (o.kind === "branch" || o.kind === "split") ? o : null;
  };
  return (
    <If when={origin()}>
      {(o) => (
        <View class="min-w-0 flex-row flex-wrap items-center gap-1 px-4 pb-2" role="group" accessibilityLabel="Where this conversation came from">
          <Icon name="fork" tone="text-2" />
          <If
            when={o().parent_title}
            else={
              <Text class="min-w-0 shrink text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                {o().kind === "branch" ? "Branched from a conversation you can't open" : "New chat from a conversation you can't open"}
              </Text>
            }
          >
            {(title) => (
              <>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{o().kind === "branch" ? "Branched from" : "New chat from"}</Text>
                <BaseButton
                  onPress={() => go({ screen: "ask", branch: null, thread: o().parent })}
                  accessibilityLabel={`Open ${title()}`}
                  style={{ minHeight: touchMin() }}
                  class={`min-w-0 shrink flex-row items-center rounded-(--radius-control) px-1 ${TC()} hover:bg-surface-2 ${FOCUS}`}
                >
                  <Text class="min-w-0 shrink text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent" style={{ numberOfLines: 1 }}>
                    {title()}
                  </Text>
                </BaseButton>
              </>
            )}
          </If>
        </View>
      )}
    </If>
  );
}

/** At the top of a branch, once: the earlier messages that could not be copied because the person cannot see them. */
export function LeftOutNote() {
  const n = () => {
    const l = leftOut();
    return l !== null && l.thread === activeId() ? l.n : 0;
  };
  return (
    <If when={n() > 0}>
      <View
        class="flex-row items-start gap-3 rounded-(--radius-card) border border-dashed border-border px-4 py-3"
        role="group"
        accessibilityLabel="Left out of this branch"
      >
        <View class="pt-0.5">
          <Icon name="lock" tone="text-2" />
        </View>
        <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{leftOutLine(n())}</Text>
      </View>
    </If>
  );
}

/** A new chat from here, before its first question: the summary it starts from, three lines with Show more. */
export function CarriedCard() {
  const open = signal(false);
  const parent = () => activeThread()?.origin?.parent_title ?? null;
  return (
    <If when={activeThread()?.carried}>
      {(text) => (
        <View
          class="w-full gap-2 rounded-(--radius-card) border border-border bg-surface p-4"
          style={{ maxWidth: LAYOUT.column }}
          role="group"
          accessibilityLabel="Carried over"
        >
          <View class="flex-row items-center gap-2">
            <Icon name="fork" tone="text-2" />
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Carried over</Text>
          </View>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
            {parent() !== null ? `Starts from a summary of ${parent()}` : "Starts from a summary of a conversation you can't open"}
          </Text>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text" style={open() ? {} : { numberOfLines: 3 }}>
            {text()}
          </Text>
          <If when={text().length > 160}>
            <TextButton
              label={open() ? "Show less" : "Show more"}
              accessibilityLabel={open() ? "Show less of the summary" : "Show more of the summary"}
              meta
              onPress={() => open.update((o) => !o)}
            />
          </If>
        </View>
      )}
    </If>
  );
}

// ---------------------------------------------------------------------------------------
// Branches of this thread

function ForkRows() {
  const parentTitle = () => threadTitle(activeThread());
  const forks = () => [...(activeThread()?.forks ?? [])].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
  const openFork = (id: string) => {
    forksOpen.set(false);
    go({ screen: "ask", branch: null, thread: id });
  };
  return (
    <View class="gap-1 p-2" role="group" accessibilityLabel="Branches">
      <Text class="px-3 pb-1 pt-1 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Branches</Text>
      <Each of={forks()} key={(f) => f.id}>
        {(f) => {
          const title = () => forkTitle(f().title, f().kind, parentTitle());
          return (
            <BaseButton
              onPress={() => openFork(f().id)}
              accessibilityLabel={`Open ${title()}`}
              accessibilityDescription={kindLabel(f().kind)}
              style={{ minHeight: touchMin(40) }}
              class={`h-11 flex-row items-center gap-3 rounded-(--radius-control) px-3 ${TC()} hover:bg-surface-2 ${FOCUS}`}
            >
              <Icon name={f().kind === "branch" ? "fork" : "chat"} tone="text-2" />
              <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
                {title()}
              </Text>
              <Text class="flex-none text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{relative(f().updated_at)}</Text>
            </BaseButton>
          );
        }}
      </Each>
    </View>
  );
}

/**
 * The branches and new chats made from the open thread: a popover under the header's menu on a wide window, a sheet on a
 * phone. "Branches (N)" in the header's menu opens it; the popover is anchored to a point at the header's right end.
 */
export function ForksList() {
  const set = (e: { open: boolean }) => forksOpen.set(e.open);
  return (
    <>
      <If when={!narrow()}>
        <Popover
          open={forksOpen()}
          onOpenChange={set}
          placement="bottom"
          align="end"
          offset={8}
          trigger={<View style={{ width: 1, height: 1 }} />}
          popupClass="w-80 max-w-full rounded-(--radius-card) border border-border bg-surface shadow-float dark:shadow-float-dark"
        >
          <ForkRows />
        </Popover>
      </If>
      <If when={narrow()}>
        <Sheet
          open={forksOpen()}
          side="bottom"
          onOpenChange={set}
          accessibilityLabel="Branches"
          popupClass={`max-h-[85%] w-full rounded-t-(--radius-card) pb-4 ${material("strong")}`}
          backdropClass="bg-text/30"
        >
          <View class="px-1 pt-2">
            <View class="items-center pb-1 pt-1">
              <View class="h-1 w-9 rounded-full bg-text/25" />
            </View>
            <ForkRows />
            <View style={{ height: Math.round(safeArea().bottom) }} />
          </View>
        </Sheet>
      </If>
    </>
  );
}
