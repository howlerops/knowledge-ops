// One change request in the dev panel (specs 0220 to 0222): its status in the contract's plain words, the five steps,
// the assistant's questions and plan, trying the build, before and after pictures, asking for a change, handing it to
// an engineer, and what happened. A shaper never sees a branch, a pull request or a run link; an engineer gets
// "Open on GitHub" and the lane control.

import { effect, Image, openUrl, Text, untracked, View, windowSize } from "nsh";
import type { DevPlan, DevRequest } from "../api";
import { api } from "../api";
import {
  actionError,
  activeCanary,
  answerQuestions,
  approve,
  askForChange,
  backToNormal,
  canaryBusy,
  cancelRequest,
  editRequest,
  eventWords,
  highlighted,
  histories,
  isEngineer,
  lines,
  loadHistory,
  looksGood,
  OUTSIDE_SCREENS,
  retryShape,
  setLane,
  shortDate,
  statusWords,
  STEP_WORDS,
  STEPS,
  timeline,
  tryBuild,
  when,
} from "../state/dev";
import { signal } from "nsh";
import { Button, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Chip } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";

const meta = "text-(length:--fs-meta) leading-(--lh-meta)";
const ui = "text-(length:--fs-ui) leading-(--lh-ui)";
const safeLink = (u: string | null | undefined): string | null => (u && /^https:\/\/[^\s]+$/.test(u) ? u : null);
const RUNNING = new Set(["dispatched", "merged", "closed", "cancelled"]);
const CANCELLABLE = new Set(["queued", "dispatched", "shaping", "planned"]);
const SURE: Record<string, string> = { high: "Sure", medium: "Fairly sure", low: "Not sure", not_checked: "Not checked" };

/** The five steps as dots on a line, each saying its state to a screen reader ("Building, current"). */
function Timeline(props: { status: string }) {
  return (
    <If when={timeline(props.status)}>
      {(steps) => (
        <View class="flex-row items-start" role="list" accessibilityLabel="Progress">
          <Each of={STEPS.map((name, i) => ({ name, i }))} key={(s) => s.name}>
            {(s) => {
              const st = () => steps()[s().i];
              return (
                <View class="min-w-0 flex-1 items-center gap-1" role="text" accessibilityLabel={`${s().name}, ${STEP_WORDS[st()]}`}>
                  <View class="h-5 w-full flex-row items-center">
                    <View class={`h-0.5 flex-1 ${s().i === 0 ? "" : st() === "todo" ? "bg-border" : "bg-accent"}`} />
                    <If
                      when={st() === "done"}
                      else={
                        <If
                          when={st() === "problem"}
                          else={
                            <View
                              class={`h-3.5 w-3.5 rounded-full border-2 ${st() === "current" ? "border-accent bg-accent-soft" : "border-border bg-surface"}`}
                            />
                          }
                        >
                          <Icon name="alert" tone="warn" size={18} />
                        </If>
                      }
                    >
                      <View class="h-4 w-4 items-center justify-center rounded-full bg-accent-fill">
                        <Icon name="check" tone="on-accent" size={12} />
                      </View>
                    </If>
                    <View class={`h-0.5 flex-1 ${s().i === STEPS.length - 1 ? "" : steps()[s().i + 1] === "todo" ? "bg-border" : "bg-accent"}`} />
                  </View>
                  <Text
                    class={`${meta} text-center ${st() === "current" ? "font-medium text-text" : st() === "problem" ? "font-medium text-warn" : "text-text-2"}`}
                    style={{ numberOfLines: 2 }}
                  >
                    {s().name}
                  </Text>
                </View>
              );
            }}
          </Each>
        </View>
      )}
    </If>
  );
}

/** A labelled list of plain lines ("What will change"). */
function LineList(props: { label: string; items: string[] }) {
  return (
    <If when={props.items.length > 0}>
      <View class="gap-1" role="group" accessibilityLabel={props.label}>
        <Text class={`${meta} font-medium text-text`}>{props.label}</Text>
        <Each of={props.items} key={(l) => l}>
          {(l) => (
            <View class="flex-row gap-2">
              <Text class={`${ui} text-text-2`}>•</Text>
              <Text class={`${ui} min-w-0 flex-1 text-text`}>{l()}</Text>
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

/** The assistant's plan, or the plan made from the person's own words when no assistant read it. */
function PlanView(props: { plan: DevPlan }) {
  const checked = () => props.plan.confidence !== "not_checked";
  return (
    <View class="gap-3 rounded-(--radius-control) bg-surface-2 p-3" role="group" accessibilityLabel="The plan">
      <Text class={`${ui} font-medium text-text`}>{props.plan.summary}</Text>
      <LineList label="What will change" items={props.plan.will_change} />
      <LineList label="What will not change" items={props.plan.will_not_change} />
      <If when={props.plan.screens.length > 0}>
        <View class="gap-1">
          <Text class={`${meta} font-medium text-text`}>Where</Text>
          <Text class={`${ui} text-text`}>{props.plan.screens.join(", ")}</Text>
        </View>
      </If>
      <If
        when={checked()}
        else={<Text class={`${meta} text-text-2`}>{props.plan.confidence_why || "No assistant checked this request. The plan is made from your own words."}</Text>}
      >
        <View class="gap-1">
          <Text class={`${meta} text-text`}>
            <Text class="font-medium">How sure: </Text>
            {SURE[props.plan.confidence] ?? "Not checked"}
          </Text>
          <If when={props.plan.confidence_why}>
            <Text class={`${meta} text-text-2`}>{props.plan.confidence_why}</Text>
          </If>
          <If when={props.plan.confidence === "medium" || props.plan.confidence === "low"}>
            <Text class={`${meta} text-warn`}>The assistant is not sure. Answering more or adding detail usually helps.</Text>
          </If>
        </View>
      </If>
    </View>
  );
}

/** One picture of the request's newest try, fetched with the session; a picture that fails says so. */
function Picture(props: { id: string; which: "before" | "after"; has: boolean; iteration: number }) {
  const src = signal<string | null>(null);
  const failed = signal(false);
  effect(() => {
    const key = `${props.id}:${props.which}:${props.iteration}:${props.has}`;
    untracked(() => {
      src.set(null);
      failed.set(!props.has);
      if (!props.has) return;
      api
        .devScreenshot(props.id, props.which)
        .then((u) => {
          if (key === `${props.id}:${props.which}:${props.iteration}:${props.has}`) src.set(u);
        })
        .catch(() => failed.set(true));
    });
  });
  const label = () => (props.which === "before" ? "Before the change" : "After the change");
  return (
    <View class="min-w-0 flex-1 gap-1">
      <Text class={`${meta} font-medium text-text-2`}>{props.which === "before" ? "Before" : "After"}</Text>
      <If
        when={!failed()}
        else={
          <View class="h-24 items-center justify-center rounded-(--radius-control) border border-border bg-surface-2 p-3">
            <Text class={`${meta} text-center text-text-2`}>This picture is not available.</Text>
          </View>
        }
      >
        <If when={src()} else={<View class="h-40 rounded-(--radius-control) bg-surface-2" />}>
          {(u) => (
            <Image
              src={u()}
              accessibilityLabel={label()}
              class="h-48 w-full rounded-(--radius-control) border border-border bg-surface-2 object-contain"
              onError={() => failed.set(true)}
            />
          )}
        </If>
      </If>
    </View>
  );
}

export function RequestCard(props: { r: DevRequest }) {
  const r = () => props.r;
  const mine = () => r().mine !== false;
  const engineer = isEngineer;
  const st = () => statusWords(r());
  const iteration = () => r().iteration ?? 1;
  const lane = () => r().lane ?? "ui";
  const plan = () => (r().status === "planned" ? (r().shape?.plan ?? null) : null);
  const blocked = () => (plan()?.outside_ui ?? false) && lane() === "ui";
  const triable = () => (r().status === "opened" || r().status === "check_failed") && !r().handoff;
  const canAskChange = () => mine() && (triable() || ((r().status === "refused" || r().status === "failed") && !r().handoff));

  const busy = signal<string | null>(null);
  const message = signal<string | null>(null);
  const error = signal<string | null>(null);
  const answers = signal<Record<string, string>>({});
  const editingPlan = signal(false);
  const summary = signal("");
  const willChange = signal("");
  const willNot = signal("");
  const screens = signal("");
  const editingRequest = signal(false);
  const editTitle = signal("");
  const editWords = signal("");
  const asking = signal(false);
  const changeText = signal("");
  const historyOpen = signal(false);

  const run = async (what: string, fn: () => Promise<string | void>) => {
    busy.set(what);
    error.set(null);
    message.set(null);
    try {
      const said = await fn();
      if (typeof said === "string") message.set(said);
      return true;
    } catch (e) {
      error.set(actionError(e));
      return false;
    } finally {
      busy.set(null);
    }
  };

  const sendAnswers = () => {
    const qs = r().shape?.questions ?? [];
    const empty = qs.findIndex((q) => (answers()[q.id] ?? "").trim() === "");
    if (empty >= 0) {
      error.set(qs.length === 1 ? "Answer the question before sending." : `Answer question ${empty + 1} before sending.`);
      return;
    }
    void run("answers", () => answerQuestions(r().id, qs.map((q) => ({ id: q.id, answer: (answers()[q.id] ?? "").trim() }))));
  };

  const startEditPlan = () => {
    const p = plan();
    if (!p) return;
    summary.set(p.summary);
    willChange.set(p.will_change.join("\n"));
    willNot.set(p.will_not_change.join("\n"));
    screens.set(p.screens.join("\n"));
    editingPlan.set(true);
    error.set(null);
  };
  const saveAndBuild = () => {
    const change = lines(willChange(), 6);
    if (summary().trim() === "" || change.length === 0) {
      error.set("Say in a line what the change is, and at least one thing that will change.");
      return;
    }
    void run("build", async () => {
      const said = await approve(r().id, {
        summary: summary().trim(),
        will_change: change,
        will_not_change: lines(willNot(), 6),
        screens: lines(screens(), 4),
      });
      editingPlan.set(false);
      return said;
    });
  };

  const startEditRequest = () => {
    editTitle.set(r().title);
    editWords.set(r().description);
    editingRequest.set(true);
    error.set(null);
  };
  const saveRequest = () => {
    if (editTitle().trim() === "" || editWords().trim() === "") {
      error.set("Give the change a title and say what you want.");
      return;
    }
    void run("edit", async () => {
      await editRequest(r().id, editTitle().trim(), editWords().trim());
      editingRequest.set(false);
    });
  };

  const sendChange = () => {
    const m = changeText().trim();
    if (m === "") {
      error.set("Say what should be different.");
      return;
    }
    void run("revise", async () => {
      const said = await askForChange(r().id, m);
      asking.set(false);
      changeText.set("");
      return said;
    });
  };

  const toggleHistory = () => {
    const open = !historyOpen();
    historyOpen.set(open);
    if (open) void loadHistory(r().id);
  };

  const pictures = () => {
    const s = r().screenshots;
    return s && s.iteration === iteration() && (s.before || s.after) ? s : null;
  };
  const stacked = () => windowSize().width < 600;

  return (
    <View
      class={`gap-3 rounded-(--radius-card) border bg-surface p-3 ${highlighted() === r().id ? "border-accent" : "border-border"}`}
      role="group"
      accessibilityLabel={`Request: ${r().title}`}
    >
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class={`min-w-32 flex-1 ${ui} font-semibold text-text`}>{r().title}</Text>
        <If when={iteration() > 1}>
          <Chip label={`Try ${iteration()}`} />
        </If>
        <Chip label={st().label} tone={st().tone} />
      </View>
      <If when={mine() ? null : (r().requested_by ?? null)}>
        {(by) => <Text class={`${meta} text-text-2`}>{`From ${by().name} (${by().tenant_slug})`}</Text>}
      </If>
      <Text class={`${meta} text-text-2`}>{`${shortDate(r().created_at)}${r().route ? ` · ${r().route}` : ""}`}</Text>
      <Text class={`${meta} text-text-2`} style={{ numberOfLines: 3 }}>
        {r().description}
      </Text>
      <Timeline status={r().status} />
      <If when={r().reason}>{(why) => <Text class={`${meta} text-warn`}>{why()}</Text>}</If>
      <If when={r().status === "queued" && r().waiting === "not_configured"}>
        <Text class={`${meta} text-text-2`}>Nothing is built until the app's owner finishes setting up building. Your request waits here until then.</Text>
      </If>

      {/* The assistant at work: thinking, questions, or a plain failure (0221 rule 9). */}
      <If when={r().status === "shaping"}>
        <If when={r().shape?.state === "thinking" || !r().shape}>
          <View class="flex-row items-center gap-2">
            <Icon name="spark" tone="text-2" />
            <Text class={`${ui} flex-1 text-text-2`}>The assistant is reading your request.</Text>
          </View>
        </If>
        <If when={r().shape?.state === "questions"}>
          <View class="gap-3" role="group" accessibilityLabel="Questions">
            <Text class={`${ui} text-text`}>The assistant has a question or two before it plans the change.</Text>
            <Each of={r().shape?.questions ?? []} key={(q) => q.id}>
              {(q) =>
                mine() ? (
                  <Field label={q().text} value={answers()[q().id] ?? ""} onChange={(v) => answers.set({ ...answers(), [q().id]: v })} multiline compact />
                ) : (
                  <Text class={`${ui} text-text`}>{q().text}</Text>
                )
              }
            </Each>
            <If when={mine()}>
              <View class="flex-row">
                <Button label="Send answers" busy={busy() === "answers"} onPress={sendAnswers} accessibilityLabel={`Send answers: ${r().title}`} />
              </View>
            </If>
          </View>
        </If>
        <If when={r().shape?.state === "failed"}>
          <Text class={`${ui} text-warn`}>{r().shape?.error ?? "The assistant could not make a plan."}</Text>
          <If when={mine()}>
            <View class="flex-row">
              <Button label="Try again" variant="secondary" icon="retry" busy={busy() === "shape"} accessibilityLabel={`Try again: ${r().title}`} onPress={() => void run("shape", () => retryShape(r().id))} />
            </View>
          </If>
        </If>
      </If>

      {/* The plan, and what the person can do with it (0221 rule 9). */}
      <If when={plan()}>
        {(p) => (
          <View class="gap-3">
            <If
              when={editingPlan()}
              else={<PlanView plan={p()} />}
            >
              <View class="gap-3" role="group" accessibilityLabel="Edit the plan">
                <Field label="In a line" value={summary()} onChange={(v) => summary.set(v)} />
                <Field label="What will change (one a line)" value={willChange()} onChange={(v) => willChange.set(v)} multiline compact />
                <Field label="What will not change (one a line)" value={willNot()} onChange={(v) => willNot.set(v)} multiline compact />
                <Field label="Where (one screen a line)" value={screens()} onChange={(v) => screens.set(v)} multiline compact />
              </View>
            </If>
            <If when={blocked()}>
              <Text class={`${ui} text-warn`}>{OUTSIDE_SCREENS}</Text>
            </If>
            <If when={mine()}>
              <If
                when={editingPlan()}
                else={
                  <If
                    when={editingRequest()}
                    else={
                      <View class="flex-row flex-wrap items-center gap-2">
                        <If when={!blocked()}>
                          <Button label="Build it" busy={busy() === "build"} accessibilityLabel={`Build it: ${r().title}`} onPress={() => void run("build", () => approve(r().id))} />
                        </If>
                        <If when={!blocked()}>
                          <Button label="Edit the plan" variant="secondary" accessibilityLabel={`Edit the plan: ${r().title}`} onPress={startEditPlan} />
                        </If>
                        <Button label="Change my request" variant="secondary" accessibilityLabel={`Change my request: ${r().title}`} onPress={startEditRequest} />
                      </View>
                    }
                  >
                    <View class="gap-3" role="group" accessibilityLabel="Change my request">
                      <Field label="Title" value={editTitle()} onChange={(v) => editTitle.set(v)} />
                      <Field label="What should change" value={editWords()} onChange={(v) => editWords.set(v)} multiline />
                      <View class="flex-row flex-wrap gap-2">
                        <Button label="Save and check again" busy={busy() === "edit"} onPress={saveRequest} />
                        <Button label="Keep it as it was" variant="secondary" onPress={() => editingRequest.set(false)} />
                      </View>
                    </View>
                  </If>
                }
              >
                <View class="flex-row flex-wrap gap-2">
                  <Button label="Save and build it" busy={busy() === "build"} onPress={saveAndBuild} />
                  <Button label="Keep the plan as it was" variant="secondary" onPress={() => editingPlan.set(false)} />
                </View>
              </If>
            </If>
          </View>
        )}
      </If>

      {/* A build to try, pictures, and the next step (0222 rules 18 to 20). */}
      <If when={(r().status === "opened" || r().status === "check_failed") && r().handoff === "asked"}>
        <Text class={`${ui} text-text`}>Handing to an engineer. An engineer reviews it before it reaches everyone.</Text>
      </If>
      <If when={r().status === "in_review"}>
        <Text class={`${ui} text-text-2`}>An engineer is reviewing it. It reaches everyone once it is shipped.</Text>
      </If>
      <If when={r().status === "merged"}>
        <Text class={`${ui} text-text-2`}>It is now in the app for everyone.</Text>
      </If>
      <If when={r().status === "closed"}>
        <Text class={`${ui} text-text-2`}>It was closed without shipping.</Text>
      </If>
      <If when={pictures()}>
        {(s) => (
          <View class={stacked() ? "gap-3" : "flex-row gap-3"} role="group" accessibilityLabel="Before and after">
            <Picture id={r().id} which="before" has={s().before} iteration={s().iteration} />
            <Picture id={r().id} which="after" has={s().after} iteration={s().iteration} />
          </View>
        )}
      </If>
      <If when={triable() && mine()}>
        <Text class={`${meta} text-text-2`}>Try it on your own screen first. Only you see it. If it looks good, an engineer reviews it before it reaches everyone.</Text>
      </If>
      <If when={asking()}>
        <View class="gap-3" role="group" accessibilityLabel="Ask for a change">
          <Field label="What should be different?" value={changeText()} onChange={(v) => changeText.set(v)} multiline compact />
          <View class="flex-row flex-wrap gap-2">
            <Button label="Send" busy={busy() === "revise"} accessibilityLabel={`Send the change: ${r().title}`} onPress={sendChange} />
            <Button label="Not now" variant="secondary" onPress={() => asking.set(false)} />
          </View>
        </View>
      </If>

      <View class="flex-row flex-wrap items-center gap-2">
        <If when={mine() && triable() && r().canary_id}>
          {(id) => (
            <If
              when={activeCanary() === id()}
              else={<Button label="Try it" small busy={canaryBusy() === id()} accessibilityLabel={`Try it: ${r().title}`} onPress={() => void tryBuild(id() as string)} />}
            >
              <Button label="Back to normal" small variant="secondary" busy={canaryBusy() === "normal"} accessibilityLabel={`Back to normal: ${r().title}`} onPress={() => void backToNormal()} />
            </If>
          )}
        </If>
        <If when={mine() && triable()}>
          <Button label="Looks good" small variant="secondary" busy={busy() === "good"} accessibilityLabel={`Looks good: ${r().title}`} onPress={() => void run("good", () => looksGood(r().id))} />
        </If>
        <If when={canAskChange() && !asking()}>
          <Button label="Ask for a change" small variant="secondary" accessibilityLabel={`Ask for a change: ${r().title}`} onPress={() => { asking.set(true); error.set(null); }} />
        </If>
        <If when={engineer() && safeLink(r().pull_request_url)}>
          {(u) => (
            <Button label="Open on GitHub" small variant="secondary" icon="share" accessibilityLabel={`Open ${r().title} on GitHub`} onPress={() => void openUrl(u() as string).catch(() => undefined)} />
          )}
        </If>
        <If when={engineer() && !safeLink(r().pull_request_url) && safeLink(r().run_url)}>
          {(u) => (
            <Button label="See the build on GitHub" small variant="secondary" icon="share" accessibilityLabel={`See the build of ${r().title} on GitHub`} onPress={() => void openUrl(u() as string).catch(() => undefined)} />
          )}
        </If>
        <If when={mine() && CANCELLABLE.has(r().status) && !editingPlan() && !editingRequest()}>
          <TextButton label="Cancel request" meta accessibilityLabel={`Cancel request: ${r().title}`} onPress={() => void cancelRequest(r().id)} />
        </If>
      </View>

      {/* The lane: engineers only, on a request that is not running (0220 rule 13). */}
      <If when={engineer() && !RUNNING.has(r().status)}>
        <View class="gap-2 rounded-(--radius-control) bg-surface-2 p-3" role="group" accessibilityLabel={`What may change: ${r().title}`}>
          <Text class={`${meta} text-text`}>{lane() === "wide" ? "Changes beyond the app's screens are allowed." : "Only the app's screens may change."}</Text>
          <View class="flex-row">
            <Button
              label={lane() === "wide" ? "Keep to the app's screens" : "Allow changes beyond the screens"}
              small
              variant="secondary"
              busy={busy() === "lane"}
              onPress={() => void run("lane", () => setLane(r().id, lane() === "wide" ? "ui" : "wide"))}
            />
          </View>
        </View>
      </If>

      <If when={message()}>
        {(m) => (
          <View class="flex-row items-start gap-2">
            <View class="pt-0.5">
              <Icon name="check" tone="ok" />
            </View>
            <Text class={`flex-1 ${ui} text-text`}>{m()}</Text>
          </View>
        )}
      </If>
      <ErrorLine message={error()} />

      <TextButton
        label={historyOpen() ? "Hide what happened" : "What happened"}
        meta
        icon="history"
        accessibilityLabel={`${historyOpen() ? "Hide what happened" : "What happened"}: ${r().title}`}
        onPress={toggleHistory}
      />
      <If when={historyOpen()}>
        <View class="gap-1" role="list" accessibilityLabel={`What happened: ${r().title}`}>
          <If when={(histories()[r().id] ?? []).length === 0}>
            <Text class={`${meta} text-text-2`}>Nothing to show yet.</Text>
          </If>
          <Each of={(histories()[r().id] ?? []).map((e, i) => ({ e, i }))} key={(x) => `${x.i}`}>
            {(x) => (
              <View class="flex-row gap-2">
                <Text class={`${meta} w-28 text-text-2`}>{when(x().e.at)}</Text>
                <Text class={`${meta} min-w-0 flex-1 text-text`}>{eventWords(x().e, mine())}</Text>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}
