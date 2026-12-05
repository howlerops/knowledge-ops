import { effect, resource, signal, Text, untracked, View, windowSize } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { ApiError, api, describeError } from "../api";
import type { BranchDiff, Ontology as OntologyData } from "../api";
import { Button, FOCUS } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Page } from "../ui/Page";
import { Card, Chip, Empty, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { location, setBranch } from "../state/router";
import { TC } from "../ui/motion";

const transcript = signal("");
const slug = signal("");
const proposing = signal(false);
const showPropose = signal(false);
const proposalError = signal<string | null>(null);
const proposalNote = signal<string | null>(null);
const merging = signal(false);
const mergeError = signal<string | null>(null);
const mergeNote = signal<string | null>(null);
/** What is selected in the list: a type or a relation, by name. */
const selected = signal<{ kind: "type" | "relation"; key: string } | null>(null);

const isOntologyBranch = (name: string) => name.startsWith("ontology/");

type DiffKind = "added" | "removed" | "changed" | "plain";

function lineKind(line: string): DiffKind {
  const t = line.trimStart();
  if (t.startsWith("+")) return "added";
  if (t.startsWith("-")) return "removed";
  if (t.startsWith("~")) return "changed";
  return "plain";
}

const LINE_BOX: Record<DiffKind, string> = {
  added: "bg-ok/10",
  removed: "bg-danger-soft",
  changed: "bg-warn-soft",
  plain: "",
};
const LINE_TEXT: Record<DiffKind, string> = {
  added: "text-ok",
  removed: "text-danger",
  changed: "text-warn",
  plain: "text-text-2",
};

function diffLines(d: BranchDiff): { n: number; text: string; indent: number }[] {
  const text = d.ontology_diff ?? "";
  return text
    .split("\n")
    .filter((l) => l.trim() !== "")
    .map((l, n) => ({ n, text: l.trim(), indent: l.length - l.trimStart().length }));
}

function TypeDetail(props: { data: OntologyData }) {
  const sel = () => selected();
  const type = () => (sel()?.kind === "type" ? props.data.types.find((t) => t.name === sel()?.key) : undefined);
  const relation = () =>
    sel()?.kind === "relation" ? props.data.relations.find((r) => `${r.name}:${r.from}:${r.to}` === sel()?.key) : undefined;
  return (
    <View class="min-w-0 flex-1 gap-4 rounded-(--radius-card) border border-border bg-surface p-4">
      <If when={type()}>
        {(t) => (
          <>
            <View class="gap-1">
              <Text class="text-(length:--fs-h2) leading-(--lh-h2) font-semibold tracking-heading text-text">{t().name}</Text>
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{t().description || "No description yet."}</Text>
            </View>
            <View class="gap-1">
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">{`Properties (${t().props.length})`}</Text>
              <Each of={t().props} key={(p) => p.name}>
                {(p) => (
                  <View class="flex-row items-center gap-3 border-b border-border py-2">
                    <View class="flex-1 gap-1">
                      <Text class="font-mono text-(length:--fs-meta) leading-(--lh-meta) text-text">{p().name}</Text>
                      <If when={p().description}>
                        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{p().description}</Text>
                      </If>
                    </View>
                    <If when={p().kind}>{(k) => <Chip label={k()} />}</If>
                    <If when={p().required}>
                      <Chip label="required" tone="accent" />
                    </If>
                  </View>
                )}
              </Each>
              <If when={t().props.length === 0}>
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">No properties yet.</Text>
              </If>
            </View>
          </>
        )}
      </If>
      <If when={relation()}>
        {(r) => (
          <View class="gap-3">
            <Text class="text-(length:--fs-h2) leading-(--lh-h2) font-semibold tracking-heading text-text">{r().name}</Text>
            <View class="flex-row flex-wrap items-center gap-2">
              <Chip label={r().from} />
              <Icon name="chevron-right" tone="text-2" />
              <Chip label={r().to} />
            </View>
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{r().description || "No description yet."}</Text>
          </View>
        )}
      </If>
      <If when={!type() && !relation()}>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Select a type or a relation to see what it holds.</Text>
      </If>
    </View>
  );
}

function ListRow(props: { label: string; meta?: string; active: boolean; onPress: () => void }) {
  return (
    <BaseButton
      onPress={props.onPress}
      selected={props.active}
      accessibilityLabel={props.label}
      class={`h-9 flex-row items-center gap-2 rounded-(--radius-control) px-3 ${TC()} hover:bg-surface-2 ${FOCUS} ${
        props.active ? "bg-accent-soft" : ""
      }`}
    >
      <Text class={`flex-1 text-(length:--fs-ui) leading-(--lh-ui) ${props.active ? "font-medium text-accent" : "text-text"}`} style={{ numberOfLines: 1 }}>
        {props.label}
      </Text>
      <If when={props.meta}>{(m) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{m()}</Text>}</If>
    </BaseButton>
  );
}

export function Ontology() {
  const ontology = resource(() => api.ontology());
  const branches = resource(() => api.branches());
  const diff = resource(
    () => location().branch,
    (name: string) => api.branchDiff(name),
  );
  const proposals = () => (branches() ?? []).filter((b) => isOntologyBranch(b.name));
  const branchForbidden = () => {
    const e = branches.error();
    return e instanceof ApiError && e.status === 403;
  };

  // Select the first type once the ontology is there.
  effect(() => {
    const d = ontology();
    if (d && untracked(selected) === null && d.types.length > 0) selected.set({ kind: "type", key: d.types[0].name });
  });

  async function merge(name: string) {
    if (merging()) return;
    merging.set(true);
    mergeError.set(null);
    mergeNote.set(null);
    try {
      const r = await api.mergeBranch(name);
      mergeNote.set(`Merged ${name}: ${r.outcome}${r.commit ? ` (commit ${r.commit})` : ""}.`);
      await Promise.all([ontology.refetch(), branches.refetch()]);
    } catch (e) {
      mergeError.set(describeError(e));
    } finally {
      merging.set(false);
    }
  }

  async function propose() {
    if (proposing()) return;
    if (transcript().trim() === "" || slug().trim() === "") {
      proposalError.set("Enter a transcript and a slug.");
      return;
    }
    proposing.set(true);
    proposalError.set(null);
    proposalNote.set(null);
    try {
      const p = await api.proposeOntology(transcript(), slug().trim());
      proposalNote.set(`Proposed branch ${p.branch}. ${p.rationale}`);
      await branches.refetch();
      mergeNote.set(null);
      setBranch(p.branch);
    } catch (e) {
      proposalError.set(describeError(e));
    } finally {
      proposing.set(false);
    }
  }

  return (
    <Page
      title="Ontology"
      description="The kinds of things the company keeps track of, and how they connect."
      actions={
        <Button
          label="Propose a change"
          variant="secondary"
          small
          icon="plus"
          onPress={() => showPropose.update((v) => !v)}
        />
      }
    >
      <View class="gap-6">
        <If when={proposals().length > 0}>
          <Card class="border-warn/40 bg-warn-soft">
            <View class="flex-row items-start gap-3">
              <View class="pt-0.5">
                <Icon name="branch" tone="warn" size={20} />
              </View>
              <View class="flex-1 gap-1">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-warn">A proposed change is waiting for review</Text>
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Look at what would change, then merge it or leave it for later.</Text>
              </View>
            </View>
            <Each of={proposals()} key={(b) => b.name}>
              {(b) => (
                <View class="flex-row items-center gap-3">
                  <Text class="flex-1 font-mono text-(length:--fs-meta) leading-(--lh-meta) text-text">{b().name}</Text>
                  <Button
                    label="Review"
                    variant="secondary"
                    small
                    accessibilityLabel={`Review ${b().name}`}
                    onPress={() => {
                      mergeNote.set(null);
                      mergeError.set(null);
                      setBranch(b().name);
                    }}
                  />
                </View>
              )}
            </Each>
          </Card>
        </If>
        <If when={branchForbidden()}>
          <View class="flex-row items-center gap-2">
            <Icon name="lock" tone="text-2" />
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
              Proposed changes are visible to people who can merge them: leads and owners.
            </Text>
          </View>
        </If>

        <If when={location().branch}>
          {(name) => (
            <Card>
              <View class="gap-1">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{`Branch ${name()}`}</Text>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">What this proposal would change in the ontology.</Text>
              </View>
              <ErrorLine message={diff.error() ? describeError(diff.error()) : null} />
              <If when={diff.state() === "pending"}>
                <Skeleton rows={1} />
              </If>
              <If when={diff()}>
                {(d) => (
                  <View class="gap-3">
                    <If when={isOntologyBranch(name())}>
                      <View class="overflow-hidden rounded-(--radius-control) border border-border">
                        <Each of={diffLines(d())} key={(l) => l.n}>
                          {(l) => (
                            <View class={`px-3 py-1 ${LINE_BOX[lineKind(l().text)]}`}>
                              <Text
                                class={`font-mono text-(length:--fs-meta) leading-(--lh-meta) ${LINE_TEXT[lineKind(l().text)]}`}
                                style={{ paddingLeft: l().indent * 4 }}
                              >
                                {l().text}
                              </Text>
                            </View>
                          )}
                        </Each>
                      </View>
                    </If>
                    <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${d().entries.length} graph change(s) on this branch.`}</Text>
                  </View>
                )}
              </If>
              <If when={isOntologyBranch(name())}>
                <View class="flex-row flex-wrap items-center gap-3">
                  <Button
                    label="Merge"
                    icon="check"
                    accessibilityLabel={`Merge ${name()}`}
                    busy={merging()}
                    onPress={() => void merge(name())}
                  />
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Only leads and owners can merge.</Text>
                </View>
              </If>
              <If when={mergeNote()}>
                {(t) => (
                  <View class="flex-row items-center gap-2">
                    <Icon name="check" tone="ok" />
                    <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>
                  </View>
                )}
              </If>
              <ErrorLine message={mergeError()} />
            </Card>
          )}
        </If>

        <If when={showPropose()}>
          <Card>
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Propose a change</Text>
            <Field label="Transcript" value={transcript()} onChange={(v) => transcript.set(v)} multiline />
            <Field label="Slug" value={slug()} onChange={(v) => slug.set(v)} />
            <View class="flex-row">
              <Button label="Propose ontology" onPress={() => void propose()} busy={proposing()} />
            </View>
            <If when={proposalNote()}>{(t) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>}</If>
            <ErrorLine message={proposalError()} />
          </Card>
        </If>
        <If when={!showPropose() && proposalNote()}>{(t) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>}</If>

        <ErrorLine message={ontology.error() ? describeError(ontology.error()) : null} />
        <If when={ontology.state() === "pending" || ontology.state() === "unresolved"}>
          <Skeleton rows={2} />
        </If>
        <If when={ontology.state() === "ready" && (ontology()?.types ?? []).length === 0}>
          <Empty icon="branch" title="No types yet">
            <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
              Once an ontology is proposed and merged, its types and relations are listed here.
            </Text>
          </Empty>
        </If>
        <If when={(ontology()?.types ?? []).length > 0}>
          <View style={{ flexDirection: windowSize().width >= LAYOUT.stackBelow ? "row" : "column", gap: 16 }}>
            <View
              class="gap-4 rounded-(--radius-card) border border-border bg-surface p-2"
              style={{ width: windowSize().width >= LAYOUT.stackBelow ? 240 : undefined }}
            >
              <View class="gap-1">
                <Text class="px-3 py-1 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Types</Text>
                <Each of={ontology()?.types ?? []} key={(t) => t.name}>
                  {(t) => (
                    <ListRow
                      label={t().name}
                      meta={String(t().props.length)}
                      active={selected()?.kind === "type" && selected()?.key === t().name}
                      onPress={() => selected.set({ kind: "type", key: t().name })}
                    />
                  )}
                </Each>
              </View>
              <If when={(ontology()?.relations ?? []).length > 0}>
                <View class="gap-1">
                  <Text class="px-3 py-1 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Relations</Text>
                  <Each of={ontology()?.relations ?? []} key={(r) => `${r.name}:${r.from}:${r.to}`}>
                    {(r) => (
                      <ListRow
                        label={`${r().from} ${r().name} ${r().to}`}
                        active={selected()?.kind === "relation" && selected()?.key === `${r().name}:${r().from}:${r().to}`}
                        onPress={() => selected.set({ kind: "relation", key: `${r().name}:${r().from}:${r().to}` })}
                      />
                    )}
                  </Each>
                </View>
              </If>
            </View>
            <If when={ontology()}>{(o) => <TypeDetail data={o()} />}</If>
          </View>
        </If>
      </View>
    </Page>
  );
}
