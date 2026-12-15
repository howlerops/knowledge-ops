import { cleanup, signal, Text, View, windowSize } from "nsh";
import { Markdown } from "../ui/Markdown";
import { DiffView } from "nsh/base";
import { ApiError, api, describeError } from "../api";
import type { Conflict, ConflictClaim } from "../api";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Page } from "../ui/Page";
import { Callout, Empty, Meter, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { AttachBar, FileChipView, hiddenFilesLine } from "../ui/Attach";
import {
  closedConflicts,
  closedCursor,
  conflictsError,
  conflictsMoreBusy,
  conflictsStatus,
  loadMoreAtEnd,
  loadMoreConflicts,
  openConflicts,
  openCursor,
  refreshConflicts,
} from "../state/shell";
import { can } from "../state/session";
import {
  leaveRecheck,
  loadRecheck,
  recheck,
  recheckAskFull,
  recheckError,
  recheckRunning,
  recheckStarting,
  recheckWords,
  startRecheck,
} from "../state/recheck";

// A choice is two steps: pick a statement (or "both can be true"), then confirm with a note.
type Choice = { winner: string | null }; // a claim id, or null for "both can be true"

const choice = signal<Record<string, Choice>>({});
const notes = signal<Record<string, string>>({});
const errors = signal<Record<string, string>>({});
const resolving = signal<string | null>(null);
/** Cards that were resolved this session stay as one line; the server no longer lists them. */
const resolved = signal<{ id: string; summary: string; outcome: string; commit: string }[]>([]);

function setKey<T>(sig: typeof choice | typeof notes | typeof errors, id: string, value: T | null) {
  (sig as unknown as { update: (f: (m: Record<string, T>) => Record<string, T>) => void }).update((m) => {
    const next = { ...m };
    if (value === null) delete next[id];
    else next[id] = value;
    return next;
  });
}

async function resolve(c: Conflict, picked: Choice) {
  if (resolving() !== null) return;
  resolving.set(c.id);
  setKey(errors, c.id, null);
  try {
    const done = await api.resolveConflict(c.id, picked.winner, notes()[c.id] ?? "");
    const winner = c.claims.find((k) => k.id === picked.winner);
    resolved.update((l) => [
      ...l,
      {
        id: c.id,
        summary: c.summary,
        outcome: winner ? `“${winner.statement}” holds` : "Both statements can be true",
        commit: done.commit,
      },
    ]);
    setKey(choice, c.id, null);
    setKey(notes, c.id, null);
    await refreshConflicts();
  } catch (e) {
    const who = e instanceof ApiError && e.status === 403 ? "Only a lead or the owner of this area decides this. " : "";
    setKey(errors, c.id, who + describeError(e));
  } finally {
    resolving.set(null);
  }
}

/** Files attached as evidence for one side, and "Add evidence" for it. */
function SideEvidence(props: { conflict: Conflict; claim: ConflictClaim }) {
  const files = () => props.conflict.evidence?.sides?.[props.claim.id];
  return (
    <View class="gap-2" role="group" accessibilityLabel={`Evidence for: ${props.claim.statement}`}>
      <If when={(files()?.items.length ?? 0) > 0 || (files()?.hidden ?? 0) > 0}>
        <View class="gap-2">
          <Each of={files()?.items ?? []} key={(f) => f.id}>
            {(f) => <FileChipView file={f()} />}
          </Each>
          <If when={(files()?.hidden ?? 0) > 0}>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{hiddenFilesLine(files()?.hidden ?? 0)}</Text>
          </If>
        </View>
      </If>
      <AttachBar
        kind={`conflict:${props.claim.id}`}
        where={() => "personal"}
        onAttach={async (chip) => {
          await api.addConflictEvidence(props.conflict.id, chip.id, props.claim.id);
          await refreshConflicts();
        }}
        addLabel="Add evidence"
        disabled={resolving() !== null}
      />
    </View>
  );
}

function Statement(props: { conflict: Conflict; claim: ConflictClaim; picked: Choice | undefined }) {
  const c = () => props.conflict;
  const k = () => props.claim;
  const selected = () => props.picked !== undefined && props.picked.winner === k().id;
  // Side by side the two boxes are as tall as each other and the button sits at the foot of each; stacked each box is as
  // tall as its own content (a grow factor in a column of no set height left the box short of its text, or a gap in it).
  const wide = () => windowSize().width >= LAYOUT.stackBelow;
  return (
    <View
      class={`${wide() ? "flex-1" : "w-full"} min-w-0 gap-3 rounded-(--radius-control) border p-4 ${selected() ? "border-accent bg-accent-soft" : "border-border bg-surface-2"}`}
    >
      <Markdown text={k().statement} size="ui" />
      <Meter value={k().probability} />
      <SideEvidence conflict={c()} claim={k()} />
      <If when={wide()}>
        <View class="flex-1" />
      </If>
      <View class="flex-row">
        <Button
          label="This one is right"
          variant={selected() ? "primary" : "secondary"}
          small
          accessibilityLabel={`Winner: ${k().statement}`}
          disabled={resolving() !== null}
          onPress={() => setKey(choice, c().id, { winner: k().id })}
        />
      </View>
    </View>
  );
}

/**
 * The two statements as a diff: nsh's `DiffView` on their texts, the words that differ marked on each side. A
 * conflict with other than two sides has no pair to compare, and shows none.
 */
function Compare(props: { conflict: Conflict }) {
  const pair = () => (props.conflict.claims.length === 2 ? props.conflict.claims : null);
  const wide = () => windowSize().width >= LAYOUT.stackBelow;
  const height = () => {
    const p = pair();
    if (p === null) return 0;
    const per = wide() ? 34 : 56;
    const lines = Math.max(...p.map((k) => Math.ceil(k.statement.length / per)), 1);
    return wide() ? lines * 21 + 2 : lines * 2 * 21 + 2;
  };
  return (
    <If when={pair()}>
      {(p) => (
        <View class="gap-2" role="group" accessibilityLabel="Where the statements differ">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Where they differ</Text>
          <View class="overflow-hidden rounded-(--radius-control) border border-glass-border bg-surface-2 p-2">
          <DiffView
            oldValue={p()[0].statement}
            newValue={p()[1].statement}
            layout={wide() ? "split" : "unified"}
            inline="word"
            lineNumbers={false}
            softWrap
            contextLines={0}
            accessibilityLabel={`Compared: ${p()[0].statement} and ${p()[1].statement}`}
            class="overflow-hidden rounded-md"
            style={{ height: height() }}
          />
          </View>
        </View>
      )}
    </If>
  );
}

function ConflictCard(props: { conflict: Conflict }) {
  const c = () => props.conflict;
  const picked = () => choice()[c().id];
  return (
    <View class="gap-4 rounded-(--radius-card) border border-border bg-surface p-4">
      <View class="flex-row items-start gap-3">
        <View class="pt-0.5">
          <Icon name="scale" tone="warn" size={20} />
        </View>
        <Text class="flex-1 text-(length:--fs-prose) leading-(--lh-prose) font-semibold text-text">{c().summary}</Text>
      </View>
      <Compare conflict={c()} />
      <View style={{ flexDirection: windowSize().width >= LAYOUT.stackBelow ? "row" : "column", gap: 12 }}>
        <Each of={c().claims} key={(k) => k.id}>
          {(k) => <Statement conflict={c()} claim={k()} picked={picked()} />}
        </Each>
      </View>
      <If when={picked() === undefined}>
        <View class="flex-row">
          <Button
            label="Both can be true"
            variant="ghost"
            small
            accessibilityLabel={`Both can be true: ${c().summary}`}
            disabled={resolving() !== null}
            onPress={() => setKey(choice, c().id, { winner: null })}
          />
        </View>
      </If>
      <If when={picked()}>
        {(p) => (
          <View class="gap-3 border-t border-border pt-4">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
              {p().winner === null ? "Both statements can be true." : "You chose one statement as right."}
            </Text>
            <Field
              label="Note"
              placeholder="Why? A line for the record."
              value={notes()[c().id] ?? ""}
              onChange={(v) => setKey(notes, c().id, v)}
            />
            <View class="flex-row items-center gap-2">
              <Button
                label="Confirm"
                busy={resolving() === c().id}
                onPress={() => void resolve(c(), p())}
              />
              <Button label="Cancel" variant="ghost" onPress={() => setKey(choice, c().id, null)} />
            </View>
          </View>
        )}
      </If>
      <ErrorLine message={errors()[c().id] ?? null} />
    </View>
  );
}

/** What a closed conflict says about how it ended. Nobody is named: a withdrawal was nobody's decision. */
export function closedLine(c: Conflict): string {
  if (c.closed_reason) return `Closed: ${c.closed_reason}`;
  return c.status === "resolved" ? "Resolved" : "Dismissed";
}

function ClosedCard(props: { conflict: Conflict }) {
  const c = () => props.conflict;
  return (
    <View class="gap-2 rounded-(--radius-card) border border-border bg-surface px-4 py-3" role="group" accessibilityLabel={`Closed: ${c().summary}`}>
      <View class="flex-row items-start gap-3">
        <View class="pt-0.5">
          <Icon name="check" tone="ok" size={20} />
        </View>
        <View class="flex-1 gap-1">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{c().summary}</Text>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{closedLine(c())}</Text>
        </View>
      </View>
      <Each of={c().claims} key={(k) => k.id}>
        {(k) => <Text class="pl-8 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{k().statement}</Text>}
      </Each>
    </View>
  );
}

/** Closed conflicts, without the ones resolved in this session (those already show as one line). */
const closedList = () => closedConflicts().filter((c) => !resolved().some((r) => r.id === c.id));

/**
 * Admins: look again at the saved statements for contradictions. One plain action for what is new since the last
 * pass, and a second choice for every statement, which says first that it costs model calls.
 */
function Recheck() {
  const r = () => recheck();
  const running = () => recheckRunning();
  const words = () => {
    const x = r();
    return x === null ? null : recheckWords(x);
  };
  const share = () => {
    const x = r();
    return x === null || x.statements_total === 0 ? 0 : Math.min(1, x.statements_checked / x.statements_total);
  };
  return (
    <View class="gap-4 rounded-(--radius-card) border border-border bg-surface p-4" role="group" accessibilityLabel="Check saved statements again">
      <View class="gap-1">
        <Text class="text-(length:--fs-prose) leading-(--lh-prose) font-semibold text-text">Saved statements</Text>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
          Look at the saved statements again for ones that disagree. A check covers what is new since the last one, and what it did not reach.
        </Text>
      </View>
      <If when={running()}>
        <View class="gap-2" role="group" accessibilityLabel="Re-check progress">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{words()?.title ?? ""}</Text>
          <Meter value={share()} label="Statements checked" />
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{words()?.detail ?? ""}</Text>
        </View>
      </If>
      <If when={!running() && r() !== null && r()?.status !== "idle"}>
        <Callout
          tone={r()?.status === "failed" ? "danger" : r()?.status === "stopped_at_cap" ? "warn" : "neutral"}
          icon={r()?.status === "failed" || r()?.status === "stopped_at_cap" ? "alert" : "check"}
          title={words()?.title ?? ""}
        >
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{words()?.detail ?? ""}</Text>
        </Callout>
      </If>
      <If when={!running() && r()?.status === "idle"}>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{words()?.detail ?? ""}</Text>
      </If>
      <ErrorLine message={recheckError()} />
      <If when={!running()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            label="Check saved statements again"
            busy={recheckStarting()}
            onPress={() => void startRecheck(false)}
          />
          <Button
            label="Check everything again"
            variant="ghost"
            disabled={recheckStarting() || recheckAskFull()}
            onPress={() => recheckAskFull.set(true)}
          />
        </View>
      </If>
      <If when={!running() && recheckAskFull()}>
        <View class="gap-3 rounded-(--radius-control) border border-warn/40 bg-warn-soft p-3" role="group" accessibilityLabel="Check everything again: warning">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
            This looks at every saved statement again, not only the new ones. It costs model calls and can take a while.
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button label="Check everything" onPress={() => void startRecheck(true)} />
            <Button label="Cancel" variant="ghost" onPress={() => recheckAskFull.set(false)} />
          </View>
        </View>
      </If>
    </View>
  );
}

export function Conflicts() {
  void refreshConflicts();
  const admin = can("admin");
  if (admin) void loadRecheck();
  cleanup(leaveRecheck);
  const loading = () => conflictsStatus() === "loading" && openConflicts().length === 0;
  // Closed conflicts come last: while open ones are still to be loaded, "Show more" is the end of the page.
  const showClosed = () => openCursor() === null && closedList().length > 0;
  return (
    <Page
      title="Conflicts"
      description="Statements that disagree. Say which one holds, or that both can be true."
      actions={
        <Button
          label="Refresh"
          variant="secondary"
          icon="retry"
          small
          onPress={() => {
            void refreshConflicts();
            if (admin) void loadRecheck();
          }}
        />
      }
      onNearEnd={loadMoreAtEnd}
    >
      <View class="gap-4">
        <If when={admin}>
          <Recheck />
        </If>
        <ErrorLine message={conflictsError()} onRetry={() => void refreshConflicts()} />
        <Each of={resolved()} key={(r) => r.id}>
          {(r) => (
            <View class="flex-row items-start gap-3 rounded-(--radius-card) border border-border bg-surface px-4 py-3">
              <View class="pt-0.5">
                <Icon name="check" tone="ok" size={20} />
              </View>
              <View class="flex-1 gap-1">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{`Resolved: ${r().summary}`}</Text>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${r().outcome}. Recorded as ${r().commit}.`}</Text>
              </View>
            </View>
          )}
        </Each>
        <If when={loading()}>
          <Skeleton rows={2} />
        </If>
        <Each of={openConflicts()} key={(c) => c.id}>
          {(c) => <ConflictCard conflict={c()} />}
        </Each>
        <If when={openCursor() !== null}>
          <View class="flex-row">
            <Button
              label="Show more conflicts"
              variant="secondary"
              busy={conflictsMoreBusy()}
              onPress={() => void loadMoreConflicts(false)}
            />
          </View>
        </If>
        <If when={conflictsStatus() === "ready" && openConflicts().length === 0 && openCursor() === null && resolved().length === 0 && closedList().length === 0}>
          <Empty icon="check" title="No open conflicts">
            <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
              When two statements disagree they will show up here for a lead to decide.
            </Text>
          </Empty>
        </If>
        <If when={conflictsStatus() === "ready" && openConflicts().length === 0 && openCursor() === null && (resolved().length > 0 || closedList().length > 0)}>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">No open conflicts.</Text>
        </If>
        <If when={showClosed()}>
          <View class="gap-3">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Closed</Text>
            <Each of={closedList()} key={(k) => k.id}>
              {(k) => <ClosedCard conflict={k()} />}
            </Each>
            <If when={closedCursor() !== null}>
              <View class="flex-row">
                <Button
                  label="Show more closed conflicts"
                  variant="secondary"
                  busy={conflictsMoreBusy()}
                  onPress={() => void loadMoreConflicts(true)}
                />
              </View>
            </If>
          </View>
        </If>
      </View>
    </Page>
  );
}
