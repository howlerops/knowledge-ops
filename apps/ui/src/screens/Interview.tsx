import { batch, createMotion, effect, locale, Picker, Scroll, signal, Sound, Text, View } from "nsh";
import { Markdown } from "../ui/Markdown";
import type { ViewRef } from "nsh";
import { api, describeError } from "../api";
import type { FileChip, InterviewRow, InterviewState, InterviewWork } from "../api";
import { Button, TextButton } from "../ui/Button";
import { AttachBar } from "../ui/Attach";
import { Composer } from "../ui/Composer";
import { Icon } from "../ui/Icon";
import { Card, Chip, Column } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { Page } from "../ui/Page";
import { Field } from "../ui/Field";
import { Select } from "../ui/Select";
import type { SelectItem } from "../ui/Select";
import { go } from "../state/router";
import {
  AUDIO_EXTENSIONS,
  audioMime,
  interviewList,
  interviewListError,
  MAX_AUDIO_BYTES,
  refreshInterviewList,
  resumable,
} from "../state/interviews";
import { BottomFade } from "../ui/Glass";
import { chromeBottom } from "../state/shell";
import { MOTION } from "../ui/motion";
import { PULSE } from "../ui/motion";

interface Message {
  id: number;
  who: "interviewer" | "you";
  text: string;
  confidential: boolean;
  /** The server has accepted the reply. */
  saved: boolean;
  /** The reply was spoken: this is what the server heard. */
  heard?: boolean;
  /** The interviewer's message as base64 audio, when the server could speak it. */
  audio?: string;
  /** On a reply: its number among the interview's replies (1 is the first). Set once the server has stored it. */
  reply?: number;
  /** On an interviewer message: the reply it answers (0 is the opening message). */
  answers?: number;
}

// Module-level so the conversation survives navigating away and back.
const topic = signal("");
/** The languages an interview can be held in: those the speech models name (`crates/models` `normalise_language`); the server takes any BCP 47 tag. */
const LANGUAGES: SelectItem[] = [
  ["ar", "Arabic"], ["zh", "Chinese"], ["cs", "Czech"], ["da", "Danish"], ["nl", "Dutch"], ["en", "English"],
  ["fi", "Finnish"], ["fr", "French"], ["de", "German"], ["el", "Greek"], ["he", "Hebrew"], ["hi", "Hindi"],
  ["id", "Indonesian"], ["it", "Italian"], ["ja", "Japanese"], ["ko", "Korean"], ["no", "Norwegian"],
  ["pl", "Polish"], ["pt", "Portuguese"], ["ru", "Russian"], ["es", "Spanish"], ["sv", "Swedish"],
  ["th", "Thai"], ["tr", "Turkish"], ["uk", "Ukrainian"], ["vi", "Vietnamese"],
].map(([value, label]) => ({ value, label }));

/** The person's own language (the device's), if interviews are offered in it; English otherwise. */
function ownLanguage(): string {
  const primary = (locale() || "en").split(/[-_]/)[0]?.toLowerCase() ?? "en";
  return LANGUAGES.some((l) => l.value === primary) ? primary : "en";
}
const language = signal(ownLanguage());
/** The picker's items: the list, plus the language of an interview picked up again if it is not in it. */
const languageItems = () => (LANGUAGES.some((l) => l.value === language()) ? LANGUAGES : [...LANGUAGES, { value: language(), label: language() }]);
const interviewId = signal<string | null>(null);
const messages = signal<Message[]>([]);
const draft = signal("");
const confidential = signal(false);
const busy = signal(false);
const finished = signal(false); // the interviewer has no more questions
const completed = signal(false);
const failure = signal<string | null>(null);
/** The interview's queued work (spec 0062); null before there is any. */
const work = signal<InterviewWork | null>(null);
/** The person asked to finish; the interviewer is catching up, then what was said is added to the knowledge. */
const finishing = signal(false);
/** Said above the conversation of a resumed interview. */
const resumedNote = signal<string | null>(null);
const playError = signal<string | null>(null);
let nextId = 1;

function say(who: Message["who"], text: string, conf = false, saved = true, extra: Partial<Message> = {}): number {
  const id = nextId++;
  messages.update((l) => [...l, { id, who, text, confidential: conf, saved, ...extra }]);
  return id;
}

const settled = (w: InterviewWork) => w.state === "done" || w.state === "failed";
const working = () => {
  const w = work();
  return w !== null && !settled(w);
};

/** Stops following the interview that was open and clears what was known about its work. */
function forget() {
  followId++;
  batch(() => {
    work.set(null);
    finishing.set(false);
  });
}

/** The conversation as the server has it: used when an interview is picked up again. */
function load(iv: InterviewState) {
  let answers = 0;
  let replies = 0;
  const list: Message[] = iv.transcript.map((line) =>
    line.speaker === "interviewer"
      ? { id: nextId++, who: "interviewer", text: line.text ?? "", confidential: false, saved: true, answers: answers++ }
      : { id: nextId++, who: "you", text: line.text ?? "", confidential: false, saved: true, reply: ++replies },
  );
  batch(() => {
    messages.set(list);
    take(iv);
  });
}

/**
 * Takes in what the server says: the work, whether the interview is over, and any interviewer
 * message not shown yet, put right after the reply it answers (two quick replies are answered in order).
 */
function take(iv: InterviewState) {
  batch(() => {
    work.set(iv.work);
    finishing.set(iv.finishing);
    finished.set(iv.done);
    const said = iv.transcript.filter((l) => l.speaker === "interviewer");
    messages.update((list) => {
      let out = list;
      said.forEach((line, j) => {
        if (out.some((m) => m.who === "interviewer" && m.answers === j)) return;
        const msg: Message = { id: nextId++, who: "interviewer", text: line.text ?? "", confidential: false, saved: true, answers: j };
        const after = j === 0 ? -1 : out.findIndex((m) => m.reply === j);
        out = j === 0 ? [msg, ...out] : after < 0 ? [...out, msg] : [...out.slice(0, after + 1), msg, ...out.slice(after + 1)];
      });
      return out;
    });
    if (iv.status === "completed" && iv.work.state === "done") {
      completed.set(true);
      finishing.set(false);
    }
  });
}

/** Which interview the polling loop is for; a new number stops the old loop. */
let followId = 0;

const pause = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/**
 * Looks at the interview until its work is done or failed. Each request asks the server to hold it
 * (up to 20 s) until something changes, so this is not a tight loop; a server that answers at once
 * is looked at once a second.
 */
async function follow(id: string) {
  const mine = ++followId;
  let errors = 0;
  while (mine === followId && interviewId() === id) {
    const asked = Date.now();
    try {
      const iv = await api.getInterview(id, 20);
      if (mine !== followId) return;
      errors = 0;
      take(iv);
      if (settled(iv.work)) return;
      if (Date.now() - asked < 500) await pause(1000);
    } catch (e) {
      if (mine !== followId) return;
      errors += 1;
      if (errors >= 5) {
        failure.set(describeError(e));
        return;
      }
      await pause(2000);
    }
  }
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
      resumedNote.set(null);
      messages.set([]);
      completed.set(false);
      finished.set(turn.done);
      forget();
      say("interviewer", turn.interviewer, false, true, { answers: 0 });
    });
  } catch (e) {
    failure.set(describeError(e));
  } finally {
    busy.set(false);
  }
}

/** Picks an interview up again: a scheduled one is started, an active one is read back from the server and carries on. */
async function resume(row: InterviewRow) {
  if (busy()) return;
  busy.set(true);
  failure.set(null);
  try {
    if (row.status === "scheduled") {
      const turn = await api.startInterview(row.id);
      batch(() => {
        topic.set(row.topic);
        language.set(row.language);
        interviewId.set(row.id);
        resumedNote.set(null);
        messages.set([]);
        completed.set(false);
        finished.set(turn.done);
        forget();
        say("interviewer", turn.interviewer, false, true, { answers: 0 });
      });
    } else {
      const iv = await api.getInterview(row.id);
      const n = iv.replies;
      batch(() => {
        topic.set(row.topic);
        language.set(row.language);
        interviewId.set(row.id);
        resumedNote.set(
          `Picked up again. ${n === 0 ? "You have not replied yet." : `Your ${n} earlier ${n === 1 ? "reply is" : "replies are"} saved.`} ${
            n === 0 ? "The interviewer's last message is below." : "The conversation so far is below."
          }`,
        );
        messages.set([]);
        completed.set(false);
        finished.set(false);
        forget();
        load(iv);
      });
      if (!settled(iv.work)) void follow(row.id);
    }
  } catch (e) {
    failure.set(describeError(e));
  } finally {
    busy.set(false);
  }
}

/** Sends a recorded answer chosen from the device's files. This app cannot record by itself. */
async function sendRecording() {
  const id = interviewId();
  if (id === null || busy() || completed()) return;
  failure.set(null);
  let picked;
  try {
    picked = await Picker.pickFiles({
      multiple: false,
      filters: [{ name: "Audio", extensions: AUDIO_EXTENSIONS }],
      maxSize: MAX_AUDIO_BYTES,
    });
  } catch (e) {
    failure.set(describeError(e));
    return;
  }
  const f = picked[0];
  if (f === undefined) return; // cancelled
  if (f.status === "tooLarge" || f.file === null) {
    failure.set("That recording is larger than 25 MB. Cut it into shorter parts and send them one at a time.");
    return;
  }
  const mime = audioMime(f.type, f.name);
  if (mime === null) {
    failure.set("That file is not a recording the server accepts. Use mp3, m4a, wav, webm, ogg or flac.");
    return;
  }
  busy.set(true);
  const conf = confidential();
  try {
    const turn = await api.voiceInterview(id, f.file, mime, conf);
    batch(() => {
      const replies = turn.replies;
      say("you", turn.transcript.text, conf, true, { heard: true, reply: replies });
      // The same state as after a text reply: the interviewer's answer is there, or the work is followed.
      take({ ...turn, transcript: turn.conversation, interviewer: turn.interviewer });
      if (turn.audio) {
        const spoken = turn.audio;
        messages.update((l) => l.map((m) => (m.who === "interviewer" && m.answers === replies ? { ...m, audio: spoken } : m)));
      }
    });
    if (!settled(turn.work)) void follow(id);
  } catch (e) {
    failure.set(describeError(e));
  } finally {
    busy.set(false);
  }
}

/** A file shared with the interview: it is attached on the server and noted in the conversation. */
async function shareFile(chip: FileChip): Promise<void> {
  const id = interviewId();
  if (id === null) return;
  await api.attachToInterview(id, chip.id);
  say("you", `Shared a file: ${chip.name}`, false, true);
}

/** Plays the interviewer's spoken message (base64 audio from the server). */
async function play(b64: string) {
  playError.set(null);
  try {
    const raw = atob(b64);
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
    const sound = await Sound.load(bytes);
    sound.play();
  } catch (e) {
    playError.set(`This message could not be played here (${describeError(e)}). Read it above instead.`);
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
    resumedNote.set(null);
    forget();
  });
  go({ screen: "interview", branch: null });
  void start();
}

async function reply() {
  const id = interviewId();
  const text = draft().trim();
  if (id === null || text === "" || busy() || completed() || finishing()) return;
  busy.set(true);
  failure.set(null);
  const conf = confidential();
  const mine = say("you", text, conf, false);
  draft.set("");
  try {
    // The server stores the words and queues the interviewer's answer: the reply is saved when this returns.
    const iv = await api.replyInterview(id, text, language().trim() || "en", conf);
    batch(() => {
      messages.update((l) => l.map((m) => (m.id === mine ? { ...m, saved: true, reply: iv.replies } : m)));
      take(iv);
    });
    if (!settled(iv.work)) void follow(id);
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
    const iv = await api.completeInterview(id);
    batch(() => {
      take(iv);
      if (!(iv.status === "completed" && iv.work.state === "done")) finishing.set(true);
    });
    if (!settled(iv.work)) void follow(id);
  } catch (e) {
    failure.set(describeError(e));
  } finally {
    busy.set(false);
  }
}

/** "Try again" after the interview's work failed: the stored replies are worked again. */
async function retry() {
  const id = interviewId();
  if (id === null || busy()) return;
  busy.set(true);
  failure.set(null);
  try {
    const iv = await api.retryInterview(id);
    take(iv);
    if (!settled(iv.work)) void follow(id);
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
    resumedNote.set(null);
    playError.set(null);
    forget();
  });
  void refreshInterviewList();
}

/** While the interviewer's answer (or the finish) is being worked on the server. */
function Working() {
  const label = () => {
    const w = work();
    if (finishing()) return "Finishing up: the interviewer is catching up, then what you said is added to what the company knows.";
    return w !== null && w.pending > 1 ? `The interviewer is reading your ${w.pending} replies…` : "The interviewer is reading your reply…";
  };
  return (
    <If when={working() && !completed()}>
      <View class="flex-row items-center gap-2" accessibilityLabel="Working">
        <View class={`h-2 w-2 rounded-full bg-accent ${PULSE()}`} />
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{label()}</Text>
      </View>
    </If>
  );
}

/** The work failed: what was said is saved, and one press queues it again. */
function Failed() {
  return (
    <If when={work()?.state === "failed" && !completed()}>
      <Card>
        <View class="flex-row items-center gap-2">
          <Icon name="alert" tone="warn" size={20} />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">The interviewer could not continue</Text>
        </View>
        <Text class="text-(length:--fs-prose) leading-(--lh-prose) text-text">{work()?.error ?? "The work could not be finished. Your replies are saved."}</Text>
        <View class="flex-row">
          <Button label="Try again" onPress={() => void retry()} busy={busy()} />
        </View>
      </Card>
    </If>
  );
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
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Interviewer</Text>
          </View>
          <Markdown text={m().text} />
          <If when={m().audio}>
            {(a) => (
              <View class="flex-row">
                <TextButton label="Play" icon="spark" accessibilityLabel="Play the interviewer's message" onPress={() => void play(a())} />
              </View>
            )}
          </If>
        </View>
      }
    >
      <View class="items-end gap-1" style={row.style}>
        <View class="rounded-(--radius-bubble) bg-surface-2 px-4 py-3" style={{ maxWidth: "80%" }}>
          <Text class="text-(length:--fs-compose) leading-(--lh-compose) text-text">
            {m().text}
          </Text>
        </View>
        <View class="flex-row items-center gap-2">
          <If when={m().heard}>
            <Chip label="Heard from your recording" />
          </If>
          <If when={m().confidential}>
            <View accessibilityLabel="Confidential">
              <Icon name="lock" tone="warn" />
            </View>
          </If>
          <If when={m().saved}>
            <View class="flex-row items-center gap-1" accessibilityLabel="Saved">
              <Icon name="check" tone="ok" />
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Saved</Text>
            </View>
          </If>
        </View>
      </View>
    </If>
  );
}

function ResumeRow(props: { row: InterviewRow }) {
  const r = () => props.row;
  const detail = () =>
    r().status === "scheduled"
      ? "Not started yet"
      : `${r().replies ?? 0} ${(r().replies ?? 0) === 1 ? "reply" : "replies"} so far`;
  return (
    <View class="flex-row items-center gap-3 border-t border-border pt-3" role="group" accessibilityLabel={`Interview: ${r().topic}`}>
      <View class="flex-1 gap-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text" style={{ numberOfLines: 1 }}>
          {r().topic}
        </Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{detail()}</Text>
      </View>
      <Button
        label={r().status === "scheduled" ? "Start" : "Resume"}
        accessibilityLabel={`${r().status === "scheduled" ? "Start" : "Resume"} ${r().topic}`}
        variant="secondary"
        small
        disabled={busy()}
        onPress={() => void resume(r())}
      />
    </View>
  );
}

function YourInterviews() {
  void refreshInterviewList();
  return (
    <If when={resumable().length > 0 || interviewListError() !== null}>
      <Card>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          Your interviews
        </Text>
        <ErrorLine message={interviewListError()} onRetry={() => void refreshInterviewList()} />
        <Each of={resumable()} key={(r) => r.id}>
          {(r) => <ResumeRow row={r()} />}
        </Each>
      </Card>
    </If>
  );
}

function StartCard() {
  return (
    <Page title="Interviews" description="A short conversation that turns what you know into something the company can use.">
      <Card>
        <Field
          label="Topic"
          value={topic()}
          onChange={(v) => topic.set(v)}
          onSubmit={() => void start()}
          placeholder="For example: onboarding a supplier"
        />
        <Select label="Language" items={languageItems()} value={language()} onChange={(v) => language.set(v)} />
        <ErrorLine message={failure()} />
        <View class="flex-row">
          <Button label="Start interview" icon="spark" onPress={() => void start()} busy={busy()} />
        </View>
      </Card>
      <YourInterviews />
    </Page>
  );
}

function Conversation() {
  let end: ViewRef | undefined;
  effect(() => {
    messages();
    completed();
    work();
    setTimeout(() => end?.reveal({ vertical: "end", animated: false }), 0);
  });
  return (
    <View class="flex-1">
      <View class="h-14 flex-row items-center gap-3 border-b border-border bg-surface px-4">
        <View class="flex-1 flex-row items-center gap-2">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" style={{ numberOfLines: 1 }} role="header">
            {topic()}
          </Text>
        </View>
        <If when={!completed() && !finishing()}>
          <Button label="Finish" variant="secondary" small onPress={() => void finish()} disabled={busy()} />
        </If>
      </View>
      <View class="flex-1">
        <Scroll class="flex-1">
          <Column class="gap-6 pt-8">
            <If when={resumedNote()}>
              {(n) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{n()}</Text>}
            </If>
            <Each of={messages()} key={(m) => m.id}>
              {(m) => <Bubble message={m()} />}
            </Each>
            <Working />
            <Failed />
            <If when={finished() && !completed() && !finishing() && !working()}>
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">The interviewer has no more questions. You can finish now.</Text>
            </If>
            <If when={completed()}>
              <Card>
                <View class="flex-row items-center gap-2">
                  <Icon name="check" tone="ok" size={20} />
                  <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Interview finished</Text>
                </View>
                <Text class="text-(length:--fs-prose) leading-(--lh-prose) text-text">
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
        <If when={!completed() && !finishing()}>
          <View
            class="absolute inset-x-0 bottom-0 items-center gap-2 px-4 pb-4 pt-8"
            style={{ pointerEvents: "box-none" }}
          >
            <BottomFade below={chromeBottom()} />
            <ErrorLine message={failure()} />
            <ErrorLine message={playError()} />
            <View class="flex-row">
              <Button
                label="Answer with a recording"
                variant="secondary"
                small
                icon="plus"
                disabled={busy()}
                onPress={() => void sendRecording()}
              />
            </View>
            <AttachBar kind="interview" where={() => `interview:${interviewId() ?? ""}`} onAttach={shareFile} disabled={busy()} />
            <Composer
              value={draft()}
              onChange={(v) => draft.set(v)}
              onSend={() => void reply()}
              placeholder="Write your reply…"
              accessibilityLabel="Your reply"
              disabled={busy()}
              voice
              lock={{ on: confidential(), onToggle: (on) => confidential.set(on) }}
            />
            <If when={confidential()}>
              <View class="flex-row items-center gap-1">
                <Icon name="lock" tone="warn" />
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-warn">Only people cleared for confidential knowledge will see this reply</Text>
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
      <If when={interviewId()} else={<StartCard />}>
        <Conversation />
      </If>
    </View>
  );
}
