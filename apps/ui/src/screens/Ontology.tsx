import { resource, Scroll, signal, Text, View } from "nsh";
import { api, describeError } from "../api";
import type { BranchDiff } from "../api";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { ErrorLine, Heading, Muted } from "../ui/Text";
import { location, setBranch } from "../state/router";

const transcript = signal("");
const slug = signal("");
const proposing = signal(false);
const proposalError = signal<string | null>(null);
const proposalNote = signal<string | null>(null);
const merging = signal(false);
const mergeError = signal<string | null>(null);
const mergeNote = signal<string | null>(null);

const isOntologyBranch = (name: string) => name.startsWith("ontology/");

function lineClass(line: string): string {
  const t = line.trimStart();
  if (t.startsWith("+")) return "text-sm text-foreground bg-muted";
  if (t.startsWith("-")) return "text-sm text-destructive";
  return "text-sm text-muted-foreground";
}

function diffLines(d: BranchDiff): { n: number; text: string }[] {
  const text = d.ontology_diff ?? "";
  return text
    .split("\n")
    .filter((l) => l.trim() !== "")
    .map((l, n) => ({ n, text: l }));
}

export function Ontology() {
  const ontology = resource(() => api.ontology());
  const branches = resource(() => api.branches());
  const diff = resource(
    () => location().branch,
    (name: string) => api.branchDiff(name),
  );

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
    <Scroll class="flex-1">
      <View class="gap-4 p-4">
        <Heading>Ontology</Heading>

        <View class="gap-1">
          <Text class="font-medium text-foreground">Current types</Text>
          <ErrorLine message={ontology.error() ? describeError(ontology.error()) : null} />
          <If when={ontology.state() === "ready" && (ontology()?.types ?? []).length === 0}>
            <Muted>No types yet.</Muted>
          </If>
          <Each of={ontology()?.types ?? []} key={(t) => t.name}>
            {(t) => (
              <Text class="text-sm text-foreground">
                {`${t().name}: ${t().description} (${t().props.map((p) => p.name).join(", ")})`}
              </Text>
            )}
          </Each>
          <Text class="mt-2 font-medium text-foreground">Relations</Text>
          <Each of={ontology()?.relations ?? []} key={(r) => `${r.name}:${r.from}:${r.to}`}>
            {(r) => <Text class="text-sm text-foreground">{`${r().from} ${r().name} ${r().to}`}</Text>}
          </Each>
        </View>

        <View class="gap-1">
          <Text class="font-medium text-foreground">Branches</Text>
          <ErrorLine message={branches.error() ? describeError(branches.error()) : null} />
          <Each of={branches() ?? []} key={(b) => b.name}>
            {(b) => (
              <View class="flex-row items-center gap-2">
                <Text class="text-sm text-foreground">{b().name}</Text>
                <If when={b().name !== "main"}>
                  <Button
                    label="Review"
                    variant="secondary"
                    accessibilityLabel={`Review ${b().name}`}
                    onPress={() => {
                      mergeNote.set(null);
                      mergeError.set(null);
                      setBranch(b().name);
                    }}
                  />
                </If>
              </View>
            )}
          </Each>
        </View>

        <If when={location().branch}>
          {(name) => (
            <View class="gap-2 rounded-(--radius) border border-border p-3">
              <Text class="font-medium text-foreground">{`Branch ${name()}`}</Text>
              <ErrorLine message={diff.error() ? describeError(diff.error()) : null} />
              <If when={diff()}>
                {(d) => (
                  <View class="gap-1">
                    <If when={isOntologyBranch(name())}>
                      <Each of={diffLines(d())} key={(l) => l.n}>
                        {(l) => <Text class={lineClass(l().text)}>{l().text}</Text>}
                      </Each>
                    </If>
                    <Muted>{`${d().entries.length} graph change(s) on this branch.`}</Muted>
                  </View>
                )}
              </If>
              <If when={isOntologyBranch(name())}>
                <View class="flex-row">
                  <Button
                    label="Merge"
                    accessibilityLabel={`Merge ${name()}`}
                    busy={merging()}
                    onPress={() => void merge(name())}
                  />
                </View>
              </If>
              <If when={mergeNote()}>{(t) => <Text class="text-sm text-foreground">{t()}</Text>}</If>
              <ErrorLine message={mergeError()} />
            </View>
          )}
        </If>

        <View class="max-w-xl gap-2">
          <Text class="font-medium text-foreground">Propose a change</Text>
          <Field label="Transcript" value={transcript()} onChange={(v) => transcript.set(v)} multiline />
          <Field label="Slug" value={slug()} onChange={(v) => slug.set(v)} />
          <View class="flex-row">
            <Button label="Propose ontology" onPress={() => void propose()} busy={proposing()} />
          </View>
          <If when={proposalNote()}>{(t) => <Text class="text-sm text-foreground">{t()}</Text>}</If>
          <ErrorLine message={proposalError()} />
        </View>
      </View>
    </Scroll>
  );
}
