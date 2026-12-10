import { Text, View } from "nsh";
import { Checkbox, Radio, RadioGroup } from "nsh/base";
import type { ModelPreset } from "../api";
import { go } from "../state/router";
import { can } from "../state/session";
import {
  agreement,
  apiKey,
  baseEditable,
  baseUrl,
  choose,
  current,
  evaluationLine,
  freshTest,
  isSelfHosted,
  keySavedHere,
  loadError,
  loadModels,
  missing,
  model,
  notice,
  presetName,
  providerName,
  replacing,
  resetAsk,
  resetToDefault,
  resetting,
  runTest,
  save,
  saveError,
  saving,
  selected,
  status,
  testErrorSentence,
  testing,
  testPassed,
  view,
} from "../state/models";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Page } from "../ui/Page";
import { Callout, Card, Chip, Empty, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { AuditExport, Clearances, Erasures, SearchIndex, WorkspaceName } from "./Admin";
import { TC } from "../ui/motion";

/** The evaluation line, in secondary text; a result we have gets a quiet check mark in front. */
function Evidence(props: { line: string; known: boolean }) {
  return (
    <View class="flex-row items-start gap-2" accessibilityLabel={props.line}>
      <If when={props.known}>
        <View class="pt-0.5">
          <Icon name="check" tone="ok" />
        </View>
      </If>
      <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{props.line}</Text>
    </View>
  );
}

/** The example's name when the saved choice is the one answering ("Z.ai"), else the provider's. */
function providerLabel(provider: string, modelName: string): string {
  const s = view()?.settings;
  const p = s && s.model === modelName ? view()?.presets.find((x) => x.id === s.preset) : undefined;
  return p ? presetName(p) : providerName(provider);
}

function CurrentModel() {
  const where = () =>
    view()?.source === "tenant" ? "Chosen by your workspace admins." : "The server's default. Nobody has chosen another model yet.";
  return (
    <Card>
      <View class="gap-1">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Current model</Text>
      </View>
      <If when={current()} else={<Skeleton rows={1} />}>
        {(c) => (
          <View class="gap-3">
            <View class="flex-row flex-wrap items-center gap-3">
              <Text class="text-(length:--fs-h2) leading-(--lh-h2) font-semibold tracking-heading text-text" accessibilityLabel={`Current model ${c().model}`}>
                {c().model}
              </Text>
              <Chip label={providerLabel(c().provider, c().model)} />
            </View>
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{where()}</Text>
            <Evidence line={evaluationLine(c().evaluation)} known={c().evaluation !== null} />
          </View>
        )}
      </If>
      <If when={view()?.regulated === true}>
        <View class="flex-row items-start gap-2 rounded-(--radius-control) bg-surface-2 p-3" role="group" accessibilityLabel="Regulated workspace">
          <View class="pt-0.5">
            <Icon name="lock" tone="text-2" />
          </View>
          <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">
            This workspace is regulated. Only self-hosted models, or providers your organisation has an agreement with,
            can be used.
          </Text>
        </View>
      </If>
    </Card>
  );
}

/** The form of the open example: model, address, key, agreement, then test and save. */
function Form(props: { preset: ModelPreset }) {
  const p = () => props.preset;
  const editable = () => baseEditable(p());
  const blocked = () => missing();
  const result = () => freshTest();
  return (
    <View class="gap-4 border-t border-border p-4" role="group" accessibilityLabel={`Set up ${presetName(p())}`}>
      <Field
        label="Model"
        value={model()}
        onChange={(v) => model.set(v)}
        placeholder={p().suggested_model === "" ? "The model name your server uses" : p().suggested_model}
      />
      <If
        when={editable()}
        else={
          <If when={p().base_url}>
            {(u) => (
              <View class="gap-1">
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Connects to</Text>
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
                  {u()}
                </Text>
              </View>
            )}
          </If>
        }
      >
        <Field
          label="Base URL"
          value={baseUrl()}
          onChange={(v) => baseUrl.set(v)}
          placeholder={isSelfHosted() ? "https://models.example.internal/v1" : "https://api.example.com/v1"}
        />
      </If>

      <If
        when={keySavedHere() && !replacing()}
        else={
          <View class="gap-2">
            <Field
              label="API key"
              masked
              value={apiKey()}
              onChange={(v) => apiKey.set(v)}
              placeholder={isSelfHosted() ? "Only if your server asks for one" : "Paste the key from your provider"}
            />
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
              {keySavedHere()
                ? "The new key replaces the saved one when you save. It is never shown again."
                : "Stored for your workspace only. It is never shown again, not even to admins."}
            </Text>
            <If when={keySavedHere()}>
              <TextButton
                label="Keep the saved key"
                meta
                onPress={() => {
                  replacing.set(false);
                  apiKey.set("");
                }}
              />
            </If>
          </View>
        }
      >
        <View class="gap-2">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">API key</Text>
          <View class="h-9 flex-row items-center gap-2 rounded-(--radius-control) border border-border bg-surface-2 px-3">
            <Icon name="check" tone="ok" />
            <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">A key is saved</Text>
            <TextButton label="Replace" accessibilityLabel="Replace the saved key" onPress={() => replacing.set(true)} />
          </View>
        </View>
      </If>

      <If when={!isSelfHosted()}>
        <Checkbox
          checked={agreement()}
          onChange={({ checked }) => agreement.set(checked)}
          accessibilityLabel="My organisation has an agreement with this provider"
          class={`flex-row items-start gap-3 rounded-(--radius-control) ${FOCUS}`}
          indicatorClass={`mt-0.5 h-5 w-5 items-center justify-center rounded border border-border bg-surface ${TC()} checked:border-accent checked:bg-accent`}
          indicator={
            <If when={agreement()}>
              <Icon name="check" tone="on-accent" />
            </If>
          }
        >
          <View class="flex-1 gap-1">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">My organisation has an agreement with this provider</Text>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
              Regulated workspaces may only use a provider that is covered by an agreement, or a model you host yourself.
            </Text>
          </View>
        </Checkbox>
      </If>
      <If when={isSelfHosted()}>
        <View class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="lock" tone="text-2" />
          </View>
          <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
            A model you host yourself needs no agreement. It counts as self-hosted in a regulated workspace.
          </Text>
        </View>
      </If>

      <View class="flex-row flex-wrap items-center gap-2">
        <Button
          label="Test connection"
          variant="secondary"
          icon="plug"
          busy={testing()}
          disabled={blocked() !== null}
          onPress={() => void runTest()}
        />
        <Button label="Save" busy={saving()} disabled={!testPassed()} onPress={() => void save()} />
        <View class="self-center">
          <TextButton
            label="Save without testing"
            disabled={blocked() !== null || saving()}
            onPress={() => void save()}
          />
        </View>
      </View>
      <If when={blocked() !== null && !result()}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{blocked() ?? ""}</Text>
      </If>

      <TestRow />

      <If when={saveError()}>
        {(e) => (
          <If
            when={e().code === "not_permitted_in_regulated_mode"}
            else={<ErrorLine message={e().message} />}
          >
            <Callout tone="danger" icon="lock" title="Not permitted in a regulated workspace">
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{e().message}</Text>
            </Callout>
          </If>
        )}
      </If>
      <If when={notice()}>
        {(n) => (
          <View class="flex-row items-start gap-2">
            <View class="pt-0.5">
              <Icon name="check" tone="ok" />
            </View>
            <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{n()}</Text>
          </View>
        )}
      </If>
    </View>
  );
}

/** What the last test of the current values said. */
function TestRow() {
  const t = () => freshTest();
  return (
    <If when={t()}>
      {(x) => (
        <View class="gap-1">
          <If when={x().result}>
            {(r) => (
              <If
                when={r().ok}
                else={
                  <View class="flex-row items-start gap-2">
                    <View class="pt-0.5">
                      <Icon name="alert" tone="danger" />
                    </View>
                    <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-danger">{testErrorSentence(r().error_kind)}</Text>
                  </View>
                }
              >
                <View class="flex-row items-start gap-2">
                  <View class="pt-0.5">
                    <Icon name={r().structured_output ? "check" : "alert"} tone={r().structured_output ? "ok" : "warn"} />
                  </View>
                  <View class="flex-1 gap-1">
                    <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${r().structured_output ? "text-text" : "text-warn"}`}>
                      {r().structured_output
                        ? `Responded in ${r().latency_ms} ms with structured output`
                        : `Responded in ${r().latency_ms} ms, but not with structured output. Answers need it, so this model is unlikely to work.`}
                    </Text>
                    <If when={r().model_reported && r().model_reported !== model().trim()}>
                      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`The provider reports the model as ${r().model_reported ?? ""}.`}</Text>
                    </If>
                  </View>
                </View>
              </If>
            )}
          </If>
          <If when={x().message}>
            <ErrorLine message={x().message} />
          </If>
        </View>
      )}
    </If>
  );
}

/** One example: a radio card whose form opens inside it. */
function PresetCard(props: { preset: ModelPreset }) {
  const p = () => props.preset;
  const open = () => selected() === p().id;
  const inUse = () => view()?.settings?.preset === p().id;
  return (
    <View
      class={`overflow-hidden rounded-(--radius-card) border bg-surface ${TC()} ${
        open() ? "border-accent" : "border-border"
      }`}
    >
      <Radio
        checked={open()}
        onChange={() => choose(p().id)}
        accessibilityLabel={presetName(p())}
        class={`flex-row items-start gap-3 p-4 ${open() ? "" : "hover:bg-surface-2"} ${FOCUS}`}
      >
        <View
          class={`mt-0.5 h-5 w-5 items-center justify-center rounded-full border ${open() ? "border-accent" : "border-border"}`}
        >
          <If when={open()}>
            <View class="h-2.5 w-2.5 rounded-full bg-accent" />
          </If>
        </View>
        <View class="flex-1 gap-1">
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{presetName(p())}</Text>
            <If when={p().default}>
              <Chip label="Recommended" tone="accent" />
            </If>
            <If when={inUse()}>
              <Chip label="In use" icon="check" />
            </If>
          </View>
          <If when={p().suggested_model !== ""}>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-mono text-text">{p().suggested_model}</Text>
          </If>
          <Evidence line={evaluationLine(p().evaluation)} known={p().evaluation !== null} />
          <If when={p().notes}>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{p().notes ?? ""}</Text>
          </If>
        </View>
      </Radio>
      <If when={open()}>
        <Form preset={p()} />
      </If>
    </View>
  );
}

function Presets() {
  return (
    <View class="gap-3">
      <View class="gap-1 px-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          Provider examples
        </Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
          Pick one to set it up. The results are from runs of our own checks; they say what happened, not what you will get.
        </Text>
      </View>
      <RadioGroup class="gap-3" axis="vertical" accessibilityLabel="Provider examples">
        <Each of={view()?.presets ?? []} key={(p) => p.id}>
          {(p) => <PresetCard preset={p()} />}
        </Each>
      </RadioGroup>
    </View>
  );
}

function Reset() {
  return (
    <If when={view()?.source === "tenant"}>
      <View class="flex-row flex-wrap items-center gap-2">
        <If
          when={resetAsk()}
          else={<TextButton label="Reset to default" onPress={() => resetAsk.set(true)} />}
        >
          <Text class="pr-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Use the server's default model and delete the saved key?</Text>
          <Button
            label="Reset"
            variant="secondary"
            small
            busy={resetting()}
            accessibilityLabel="Confirm reset to default"
            onPress={() => void resetToDefault()}
          />
          <TextButton label="Keep" accessibilityLabel="Keep the current setting" onPress={() => resetAsk.set(false)} />
        </If>
      </View>
    </If>
  );
}

export function Models() {
  if (can("admin")) void loadModels();
  return (
    <Page
      eyebrow="Settings"
      title="Models"
      description="Choose which model answers your team's questions, and check that it works before you switch."
    >
      <If
        when={can("admin") && status() !== "forbidden"}
        else={
          <Empty icon="lock" title="This page isn't available">
            <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Only workspace admins can choose which model answers.</Text>
            <View class="mt-4">
              <Button label="Back to Ask" variant="secondary" onPress={() => go({ screen: "ask", branch: null })} />
            </View>
          </Empty>
        }
      >
        <If when={status() === "loading" && view() === null}>
          <Skeleton rows={2} />
        </If>
        <ErrorLine message={loadError()} />
        <If when={view()}>
          <CurrentModel />
          <If when={notice() && selected() === null}>
            <View class="flex-row items-start gap-2">
              <View class="pt-0.5">
                <Icon name="check" tone="ok" />
              </View>
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{notice() ?? ""}</Text>
            </View>
          </If>
          <Presets />
          <ErrorLine message={selected() === null ? (saveError()?.message ?? null) : null} />
          <Reset />
        </If>
        <WorkspaceName />
        <Clearances />
        <AuditExport />
        <SearchIndex />
        <Erasures />
      </If>
    </Page>
  );
}
