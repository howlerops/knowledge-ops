import { batch, List, signal, Text, View } from "nsh";
import { Switch as BaseSwitch } from "nsh/base";
import { api, describeError } from "../api";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { ErrorLine, Heading, Muted } from "../ui/Text";

interface Message {
  id: number;
  who: "interviewer" | "you";
  text: string;
  confidential: boolean;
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
const completed = signal<string | null>(null);
const failure = signal<string | null>(null);

function say(who: Message["who"], text: string, conf = false) {
  messages.update((l) => [...l, { id: l.length, who, text, confidential: conf }]);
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
      completed.set(null);
      finished.set(turn.done);
      say("interviewer", turn.interviewer);
    });
  } catch (e) {
    failure.set(describeError(e));
  } finally {
    busy.set(false);
  }
}

async function reply() {
  const id = interviewId();
  const text = draft().trim();
  if (id === null || text === "" || busy()) return;
  busy.set(true);
  failure.set(null);
  try {
    const conf = confidential();
    const turn = await api.replyInterview(id, text, language().trim() || "en", conf);
    batch(() => {
      say("you", text, conf);
      say("interviewer", turn.interviewer);
      draft.set("");
      finished.set(turn.done);
    });
  } catch (e) {
    failure.set(describeError(e)); // the draft stays so nothing is lost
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
    const done = await api.completeInterview(id);
    completed.set(`Interview completed (${done.replies} replies).`);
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
    completed.set(null);
    finished.set(false);
    draft.set("");
    failure.set(null);
  });
}

export function Interview() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Heading>Interview</Heading>
      <If
        when={interviewId()}
        else={
          <View class="max-w-md gap-3">
            <Field label="Topic" value={topic()} onChange={(v) => topic.set(v)} onSubmit={() => void start()} />
            <Field label="Language" value={language()} onChange={(v) => language.set(v)} />
            <View class="flex-row">
              <Button label="Start interview" onPress={() => void start()} busy={busy()} />
            </View>
          </View>
        }
      >
        <View class="flex-1 gap-3">
          <List each={messages()} keyExtractor={(m) => String(m.id)} estimatedItemSize={44} class="flex-1">
            {(m) => (
              <View class="py-1">
                <Text class="text-xs text-muted-foreground">
                  {m().who === "you" ? (m().confidential ? "You (confidential)" : "You") : "Interviewer"}
                </Text>
                <Text class="text-foreground">{m().text}</Text>
              </View>
            )}
          </List>
          <If when={completed()}>
            {(t) => (
              <View class="gap-2">
                <Text class="text-foreground">{t()}</Text>
                <View class="flex-row">
                  <Button label="New interview" onPress={reset} />
                </View>
              </View>
            )}
          </If>
          <If when={!completed()}>
            <View class="gap-2">
              <If when={finished()}>
                <Muted>The interviewer has no more questions. You can finish now.</Muted>
              </If>
              <Field label="Your reply" value={draft()} onChange={(v) => draft.set(v)} onSubmit={() => void reply()} />
              <View class="flex-row items-center gap-2">
                <BaseSwitch
                  accessibilityLabel="Confidential"
                  checked={confidential()}
                  onChange={({ checked }) => confidential.set(checked)}
                  trackClass="h-5 w-9 rounded-full bg-muted"
                  thumbClass="h-4 w-4 rounded-full bg-foreground"
                  checkedStyle={{ backgroundColor: "#16a34a" }}
                />
                <Text class="text-sm text-foreground">Confidential</Text>
                <Button label="Send" onPress={() => void reply()} busy={busy()} />
                <Button label="Finish" variant="secondary" onPress={() => void finish()} disabled={busy()} />
              </View>
            </View>
          </If>
          <ErrorLine message={failure()} />
        </View>
      </If>
      <If when={!interviewId()}>
        <ErrorLine message={failure()} />
      </If>
    </View>
  );
}
