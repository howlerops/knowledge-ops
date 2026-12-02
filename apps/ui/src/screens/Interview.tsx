import { batch, createMotion, effect, Scroll, signal, Text, View } from "nsh";
import type { ViewRef } from "nsh";
import { api, describeError } from "../api";
import { Button } from "../ui/Button";
import { Composer } from "../ui/Composer";
import { Icon } from "../ui/Icon";
import { Card, Column } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { PageHeader } from "../ui/Page";
import { Field } from "../ui/Field";
import { go } from "../state/router";
import { MOTION } from "../ui/tokens";

interface Message {
  id: number;
  who: "interviewer" | "you";
  text: string;
  confidential: boolean;
  /** The server has accepted the reply. */
  saved: boolean;
}

// Module-level so the conversation survives navigating away and back.
const topic = signal("");
const language = signal("en");
const interviewId = signal<string | null>(null);
const messages = signal<Message[]>([]);
const draft = signal("");
const confidential = signal(false);
const busy = signal(false);
const finished = signal(false); // the interviewer has no more questions
const completed = signal(false);
const failure = signal<string | null>(null);
let nextId = 1;

function say(who: Message["who"], text: string, conf = false, saved = true): number {
  const id = nextId++;
  messages.update((l) => [...l, { id, who, text, confidential: conf, saved }]);
  return id;
}

async function start() {
  if (busy()) return;
  if (topic().trim() === "") {
    failure.set("Enter a topic.");
    return;
  }
  busy.set(true);
  failure.set(null);
  try {
    const iv = await api.createInterview(topic().trim(), language().trim() || "en");
    const turn = await api.startInterview(iv.id);
    batch(() => {
      interviewId.set(iv.id);
      messages.set([]);
      completed.set(false);
      finished.set(turn.done);
      say("interviewer", turn.interviewer);
    });
  } catch (e) {
    failure.set(describeError(e));
  } finally {
    busy.set(false);
  }
}

/** "Answer this" on an open question: opens Interviews and starts one on that topic. */
export function startOn(text: string): void {
  if (busy()) return;
  batch(() => {
    topic.set(text);
    interviewId.set(null);
    messages.set([]);
    completed.set(false);
    failure.set(null);
  });
  go({ screen: "interview", branch: null });
  void start();
}

async function reply() {
  const id = interviewId();
  const text = draft().trim();
  if (id === null || text === "" || busy() || completed()) return;
  busy.set(true);
  failure.set(null);
  const conf = confidential();
  const mine = say("you", text, conf, false);
  draft.set("");
  try {
    const turn = await api.replyInterview(id, text, language().trim() || "en", conf);
    batch(() => {
      messages.update((l) => l.map((m) => (m.id === mine ? { ...m, saved: true } : m)));
      say("interviewer", turn.interviewer);
      finished.set(turn.done);
    });
  } catch (e) {
    batch(() => {
      messages.update((l) => l.filter((m) => m.id !== mine));
      draft.set(text); // nothing is lost
      failure.set(describeError(e));
    });
  } finally {
    busy.set(false);
  }
}

async function finish() {
  const id = interviewId();
  if (id === null || busy()) return;
  busy.set(true);
  failure.set(null);
  try {
    await api.completeInterview(id);
    completed.set(true);
  } catch (e) {
    failure.set(describeError(e));
  } finally {
    busy.set(false);
  }
}

function reset() {
  batch(() => {
    interviewId.set(null);
    messages.set([]);
    completed.set(false);
    finished.set(false);
    draft.set("");
    failure.set(null);
    confidential.set(false);
  });
}

function Bubble(props: { message: Message }) {
  const m = () => props.message;
  const row = createMotion({ enter: "fadeInUp", duration: MOTION.row });
  return (
    <If
      when={m().who === "you"}
      else={
        <View class="gap-2" style={row.style}>
          <View class="flex-row items-center gap-1">
            <Icon name="bot" tone="text-2" />
            <Text class="text-meta font-medium text-text-2">Interviewer</Text>
          </View>
          <Text class="text-prose text-text">
            {m().text}
          </Text>
        </View>
      }
    >
      <View class="items-end gap-1" style={row.style}>
        <View class="rounded-bubble bg-surface-2 px-4 py-3" style={{ maxWidth: "80%" }}>
          <Text class="text-compose text-text">
            {m().text}
          </Text>
        </View>
        <View class="flex-row items-center gap-2">
          <If when={m().confidential}>
            <View accessibilityLabel="Confidential">
              <Icon name="lock" tone="warn" />
            </View>
          </If>
          <If when={m().saved}>
            <View class="flex-row items-center gap-1" accessibilityLabel="Saved">
              <Icon name="check" tone="ok" />
              <Text class="text-meta text-text-2">Saved</Text>
            </View>
          </If>
        </View>
      </View>
    </If>
  );
}

function StartCard() {
  return (
    <Column class="gap-6 pb-12 pt-8">
      <PageHeader
        title="Interviews"
        description="A short conversation that turns what you know into something the company can use."
      />
      <Card>
        <Field label="Topic" value={topic()} onChange={(v) => topic.set(v)} onSubmit={() => void start()} />
        <Field label="Language" value={language()} onChange={(v) => language.set(v)} />
        <ErrorLine message={failure()} />
        <View class="flex-row">
          <Button label="Start interview" icon="spark" onPress={() => void start()} busy={busy()} />
        </View>
      </Card>
    </Column>
  );
}

function Conversation() {
  let end: ViewRef | undefined;
  effect(() => {
    messages();
    completed();
    setTimeout(() => end?.reveal({ vertical: "end", animated: false }), 0);
  });
  return (
    <View class="flex-1">
      <View class="h-14 flex-row items-center gap-3 border-b border-border bg-surface px-4">
        <View class="flex-1 flex-row items-center gap-2">
          <Text class="text-ui font-semibold text-text" style={{ numberOfLines: 1 }} role="header">
            {topic()}
          </Text>
        </View>
        <If when={!completed()}>
          <Button label="Finish" variant="secondary" small onPress={() => void finish()} disabled={busy()} />
        </If>
      </View>
      <View class="flex-1">
        <Scroll class="flex-1">
          <Column class="gap-6 pt-8">
            <Each of={messages()} key={(m) => m.id}>
              {(m) => <Bubble message={m()} />}
            </Each>
            <If when={finished() && !completed()}>
              <Text class="text-ui text-text-2">The interviewer has no more questions. You can finish now.</Text>
            </If>
            <If when={completed()}>
              <Card>
                <View class="flex-row items-center gap-2">
                  <Icon name="check" tone="ok" size={20} />
                  <Text class="text-ui font-semibold text-text">Interview finished</Text>
                </View>
                <Text class="text-prose text-text">
                  Thanks. What you said is being added to what the company knows.
                </Text>
                <View class="flex-row">
                  <Button label="New interview" onPress={reset} />
                </View>
              </Card>
            </If>
            <View ref={end} class="h-40" />
          </Column>
        </Scroll>
        <If when={!completed()}>
          <View
            class="absolute inset-x-0 bottom-0 items-center gap-2 bg-linear-to-t from-bg via-bg/95 to-bg/0 px-4 pb-4 pt-8"
            style={{ pointerEvents: "box-none" }}
          >
            <ErrorLine message={failure()} />
            <Composer
              value={draft()}
              onChange={(v) => draft.set(v)}
              onSend={() => void reply()}
              placeholder="Write your reply…"
              accessibilityLabel="Your reply"
              disabled={busy()}
              lock={{ on: confidential(), onToggle: (on) => confidential.set(on) }}
            />
            <If when={confidential()}>
              <View class="flex-row items-center gap-1">
                <Icon name="lock" tone="warn" />
                <Text class="text-meta text-warn">Only people cleared for confidential knowledge will see this reply</Text>
              </View>
            </If>
          </View>
        </If>
      </View>
    </View>
  );
}

export function Interview() {
  return (
    <View class="flex-1">
      <If when={interviewId()} else={<Scroll class="flex-1"><StartCard /></Scroll>}>
        <Conversation />
      </If>
    </View>
  );
}
