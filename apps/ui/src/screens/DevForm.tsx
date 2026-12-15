// Describing a change (specs 0220 and 0221): four starting points, each with an example; the title and the words;
// "Point at it"; what is sent; and how many builds are left this month.

import { Text, View } from "nsh";
import { Button as BaseButton, Switch } from "nsh/base";
import {
  budget,
  budgetLine,
  CARRIES,
  CARRIES_POINTED,
  chooseTemplate,
  currentRoute,
  description,
  fileError,
  fileRequest,
  filed,
  filing,
  NO_SCREENSHOT,
  pointed,
  pointedWords,
  startOver,
  startPointing,
  template,
  TEMPLATES,
  title,
} from "../state/dev";
import { touchMin } from "../state/shell";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { TC } from "../ui/motion";
import { ErrorLine } from "../ui/Text";

const meta = "text-(length:--fs-meta) leading-(--lh-meta)";
const ui = "text-(length:--fs-ui) leading-(--lh-ui)";

function Filed() {
  return (
    <If when={filed()}>
      {(f) => (
        <View class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="check" tone="ok" />
          </View>
          <Text class={`flex-1 ${ui} text-text`}>{f()}</Text>
        </View>
      )}
    </If>
  );
}

/** The four starting points (0221 rule 7). */
function Templates() {
  return (
    <View class="gap-3" role="group" accessibilityLabel="Start a request">
      <Text class={`${ui} text-text-2`}>
        Describe a change to this app. The assistant turns it into a plan you check, and nothing is built until you say so. Only you see the result until an engineer reviews it.
      </Text>
      <Text class={`${ui} font-semibold text-text`} role="header">
        What would you like to do?
      </Text>
      <Each of={TEMPLATES} key={(t) => t.kind}>
        {(t) => (
          <BaseButton
            onPress={() => chooseTemplate(t().kind)}
            accessibilityLabel={t().label}
            accessibilityDescription={t().line}
            style={{ minHeight: touchMin(56) }}
            class={`flex-row items-center gap-3 rounded-(--radius-control) border border-border bg-surface px-4 py-3 ${TC()} hover:bg-surface-2 active:bg-surface-2 ${FOCUS}`}
          >
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class={`${ui} font-medium text-text`}>{t().label}</Text>
              <Text class={`${meta} text-text-2`}>{t().line}</Text>
            </View>
            <Icon name="chevron-right" tone="text-2" size={18} />
          </BaseButton>
        )}
      </Each>
    </View>
  );
}

/** The form for the chosen starting point. */
function Form() {
  return (
    <If when={template()}>
      {(t) => (
        <View class="gap-4" role="group" accessibilityLabel="Describe a change">
          <View class="flex-row items-center gap-2">
            <Text class={`min-w-0 flex-1 ${ui} font-semibold text-text`} role="header">
              {t().label}
            </Text>
            <TextButton label="Start over" meta onPress={startOver} />
          </View>
          <Field label="Title" value={title()} onChange={(v) => title.set(v)} placeholder="A short name for the change" />
          <View class="gap-2">
            <Field label="What should change" value={description()} onChange={(v) => description.set(v)} placeholder={t().placeholder} multiline />
            <Text class={`${meta} text-text-2`}>{`For example: ${t().example}`}</Text>
          </View>
          <If
            when={pointed()}
            else={
              <View class="gap-2">
                <View class="flex-row">
                  <Button label="Point at it" variant="secondary" icon="search" onPress={startPointing} />
                </View>
                <Text class={`${meta} text-text-2`}>Show which part of the app you mean: the panel closes and you tap it.</Text>
              </View>
            }
          >
            {(p) => (
              <View class="flex-row items-center gap-2 rounded-(--radius-control) border border-border p-3" role="group" accessibilityLabel="The part you pointed at">
                <Text class={`min-w-0 flex-1 ${ui} text-text`}>{pointedWords(p())}</Text>
                <TextButton label="Remove" meta accessibilityLabel="Remove the part you pointed at" onPress={() => pointed.set(null)} />
              </View>
            )}
          </If>
          <View class="gap-2 rounded-(--radius-control) bg-surface-2 p-3" role="group" accessibilityLabel="What is sent">
            <Text class={`${meta} font-medium text-text`}>What is sent</Text>
            <Text class={`${meta} text-text-2`}>{pointed() ? CARRIES_POINTED : CARRIES}</Text>
            <Text class={`${meta} text-text-2`}>{`This page: ${currentRoute()}`}</Text>
            <View class="flex-row items-center gap-3 pt-1">
              <Switch
                checked={false}
                disabled
                accessibilityLabel="Attach a screenshot (not available)"
                class="rounded-full opacity-60"
                trackClass="h-6 w-10 justify-center rounded-full border border-border bg-surface-2 checked:bg-accent-fill"
                thumbClass="ml-0.5 h-5 w-5 rounded-full bg-text-2 checked:translate-x-4"
              />
              <Text class={`flex-1 ${meta} text-text-2`}>Attach a screenshot (not available)</Text>
            </View>
            <Text class={`${meta} text-text-2`}>{NO_SCREENSHOT}</Text>
          </View>
          <ErrorLine message={fileError()} />
          <View class="flex-row">
            <Button label="Send request" busy={filing()} onPress={() => void fileRequest()} />
          </View>
        </View>
      )}
    </If>
  );
}

/** The starting points or the form, what happened to the last one sent, and the month's builds under it. */
export function NewRequest() {
  return (
    <View class="gap-4">
      <Filed />
      <If when={template()} else={<Templates />}>
        <Form />
      </If>
      <If when={budgetLine(budget())}>
        {(line) => (
          <Text class={`${meta} ${budget()?.runs_limit === 0 ? "text-warn" : "text-text-2"}`} accessibilityLabel={line()}>
            {line()}
          </Text>
        )}
      </If>
    </View>
  );
}
