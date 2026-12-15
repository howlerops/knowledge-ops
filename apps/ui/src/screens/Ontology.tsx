import { effect, resource, signal, Text, untracked, View, windowSize } from "nsh";
import { BlockEditor } from "../ui/BlockEditor";
import { Markdown } from "../ui/Markdown";
import { Tree } from "nsh/base";
import type { TreeItem } from "nsh/base";
import { ApiError, api, describeError } from "../api";
import type { BranchDiff, Ontology as OntologyData } from "../api";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Page } from "../ui/Page";
import { Card, Chip, Empty, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { location, setBranch } from "../state/router";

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
              <Markdown text={t().description || "No description yet."} size="ui" tone="text-2" />
            </View>
            <View class="gap-1">
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">{`Properties (${t().props.length})`}</Text>
              <Each of={t().props} key={(p) => p.name}>
                {(p) => (
                  <View class="flex-row items-center gap-3 border-b border-border py-2">
                    <View class="flex-1 gap-1">
                      <Text class="font-mono text-(length:--fs-meta) leading-(--lh-meta) text-text">{p().name}</Text>
                      <If when={p().description}>
                        <Markdown text={p().description ?? ""} size="meta" tone="text-2" />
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
            <Markdown text={r().description || "No description yet."} size="ui" tone="text-2" />
          </View>
        )}
      </If>
      <If when={!type() && !relation()}>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Select a type or a relation to see what it holds.</Text>
      </If>
    </View>
  );
}

const relationKey = (r: { name: string; from: string; to: string }) => `${r.name}:${r.from}:${r.to}`;

/**
 * The types and relations as nsh's `Tree`: Types with each type's properties under it, and Relations.
 * Selecting a type, a property (its type) or a relation fills the detail beside it.
 */
function OntologyTree(props: { data: OntologyData }) {
  const open = signal<string[]>(["types", "relations"]);
  const items = (): TreeItem[] => [
    {
      id: "types",
      label: "Types",
      children: props.data.types.map((t) => ({
        id: `type:${t.name}`,
        label: t.name,
        children: t.props.length === 0 ? undefined : t.props.map((p) => ({ id: `prop:${t.name}:${p.name}`, label: p.name })),
      })),
    },
    ...(props.data.relations.length === 0
      ? []
      : [
          {
            id: "relations",
            label: "Relations",
            children: props.data.relations.map((r) => ({ id: `relation:${relationKey(r)}`, label: `${r.from} ${r.name} ${r.to}` })),
          },
        ]),
  ];
  const current = () => {
    const s = selected();
    return s === null ? null : s.kind === "type" ? `type:${s.key}` : `relation:${s.key}`;
  };
  return (
    <Tree
      items={items()}
      expanded={open()}
      selected={current()}
      onExpandedChange={({ expanded }) => open.set(expanded)}
      onSelectedChange={({ selected: id }) => {
        if (id.startsWith("type:")) selected.set({ kind: "type", key: id.slice(5) });
        else if (id.startsWith("prop:")) selected.set({ kind: "type", key: id.split(":")[1] });
        else if (id.startsWith("relation:")) selected.set({ kind: "relation", key: id.slice(9) });
        else open.update((l) => (l.includes(id) ? l.filter((x) => x !== id) : [...l, id]));
      }}
      accessibilityLabel="Ontology"
      class="rounded-(--radius-card) border border-border bg-surface"
      style={{ width: windowSize().width >= LAYOUT.stackBelow ? 260 : undefined, height: 420 }}
      listClass="p-2"
      itemClass="group h-9 rounded-(--radius-pill) hover:bg-text/10 selected:bg-accent/15 focus-visible:ring-2 focus-visible:ring-accent"
      renderItem={(entry) => {
        const folder = entry.id === "types" || entry.id === "relations";
        return (
          <View class="h-9 flex-row items-center gap-2 pr-3" style={{ paddingLeft: 8 + entry.depth * 16 }}>
            <View class="w-4 items-center">
              <If when={entry.folder}>
                <View class="transition-transform group-aria-expanded:rotate-90">
                  <Icon name="chevron-right" tone="text-2" size={16} />
                </View>
              </If>
            </View>
            <Text
              class={`flex-1 text-(length:--fs-ui) leading-(--lh-ui) ${folder ? "font-semibold text-text-2" : "text-text group-selected:font-semibold group-selected:text-accent"} ${entry.id.startsWith("prop:") ? "font-mono text-(length:--fs-meta) text-text-2" : ""}`}
              style={{ numberOfLines: 1 }}
            >
              {entry.label}
            </Text>
          </View>
        );
      }}
    />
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
            <BlockEditor label="Transcript" value={transcript()} onChange={(v) => transcript.set(v)} />
            <Field label="Slug" value={slug()} onChange={(v) => slug.set(v)} />
            <View class="flex-row">
              <Button label="Propose ontology" onPress={() => void propose()} busy={proposing()} />
            </View>
            <If when={proposalNote()}>{(t) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>}</If>
            <ErrorLine message={proposalError()} />
          </Card>
        </If>
        <If when={!showPropose() && proposalNote()}>{(t) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>}</If>

        <ErrorLine message={ontology.error() ? describeError(ontology.error()) : null} onRetry={() => void ontology.refetch()} />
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
            <OntologyTree data={ontology()!} />
            <If when={ontology()}>{(o) => <TypeDetail data={o()} />}</If>
          </View>
        </If>
      </View>
    </Page>
  );
}
