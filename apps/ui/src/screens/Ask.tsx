import { Scroll, signal, Text, View } from "nsh";
import { api, describeError } from "../api";
import type { Answered, AskEvent } from "../api";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { ErrorLine, Heading, Muted } from "../ui/Text";
import { go } from "../state/router";

// Screen state lives at module level so it survives navigating away and back.
const question = signal("");
const asked = signal<string | null>(null);
const asking = signal(false);
const ack = signal<string | null>(null);
const tools = signal<{ id: number; tool: string; detail: string }[]>([]);
const answer = signal<Answered | null>(null);
const clarify = signal<string | null>(null);
const unanswered = signal<string | null>(null);
const failure = signal<string | null>(null);
let run = 0;

function apply(e: AskEvent, mine: number): boolean {
  if (mine !== run) return false;
  switch (e.event) {
    case "ack":
      ack.set(e.data.text);
      return false;
    case "tool":
      tools.update((l) => [...l, { id: l.length, tool: e.data.tool, detail: e.data.detail }]);
      return false;
    case "clarify":
      clarify.set(e.data.question);
      return true;
    case "answer":
      answer.set(e.data);
      return true;
    case "unanswered":
      unanswered.set(e.data.text);
      return true;
    case "error":
      failure.set(`${e.data.error} (${e.data.code})`);
      return true;
  }
  return false;
}

async function ask() {
  const q = question().trim();
  if (q === "" || asking()) return;
  const mine = ++run;
  asked.set(q);
  ack.set(null);
  tools.set([]);
  answer.set(null);
  clarify.set(null);
  unanswered.set(null);
  failure.set(null);
  asking.set(true);
  let terminal = false;
  try {
    await api.ask(q, (e) => {
      if (apply(e, mine)) terminal = true;
    });
    if (mine === run && !terminal) failure.set("The stream ended before an answer arrived.");
  } catch (e) {
    // Keep everything that arrived; add the error below it.
    if (mine === run) failure.set(describeError(e));
  } finally {
    if (mine === run) asking.set(false);
  }
}

const percent = (p: number) => `${Math.round(p * 100)}%`;

export function Ask() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Heading>Ask</Heading>
      <Field label="Question" value={question()} onChange={(v) => question.set(v)} onSubmit={() => void ask()} />
      <View class="flex-row">
        <Button label="Ask" accessibilityLabel="Ask the question" onPress={() => void ask()} busy={asking()} />
      </View>
      <Scroll class="flex-1">
        <View class="gap-2">
          <If when={asked()}>{(q) => <Muted>{`You asked: ${q()}`}</Muted>}</If>
          <If when={ack()}>{(t) => <Text class="text-sm text-muted-foreground">{t()}</Text>}</If>
          <Each of={tools()} key={(t) => t.id}>
            {(t) => (
              <Text class="text-sm text-muted-foreground">{`tool ${t().tool}: ${t().detail}`}</Text>
            )}
          </Each>
          <If when={clarify()}>
            {(q) => <Text class="text-foreground">{`I need to know more: ${q()}`}</Text>}
          </If>
          <If when={unanswered()}>
            {(t) => (
              <Text class="text-foreground">{`No answer yet. ${t()} The question has been queued for an interview.`}</Text>
            )}
          </If>
          <If when={answer()}>
            {(a) => (
              <View class="gap-2">
                <Text class="text-foreground">{a().text}</Text>
                <Muted>{`Confidence ${percent(a().confidence)}`}</Muted>
                <If when={a().open_conflicts.length > 0}>
                  <View class="gap-1 rounded-(--radius) border border-destructive p-2">
                    <Text class="text-sm text-destructive">
                      {`Disagreement: ${a().open_conflicts.length} open conflict(s) concern this answer. Sources do not agree.`}
                    </Text>
                    <View class="flex-row">
                      <Button
                        label="See conflicts"
                        variant="secondary"
                        onPress={() => go({ screen: "conflicts", branch: null })}
                      />
                    </View>
                  </View>
                </If>
                <Each of={a().citations} key={(c) => c.index}>
                  {(c) => (
                    <Text class="text-sm text-foreground">
                      {`[${c().index}] ${c().statement} (${percent(c().probability)}, ${c().kind})`}
                    </Text>
                  )}
                </Each>
              </View>
            )}
          </If>
          <ErrorLine message={failure()} />
        </View>
      </Scroll>
    </View>
  );
}
