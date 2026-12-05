import { signal, Text, View } from "nsh";
import { Button as BaseButton, Switch } from "nsh/base";
import type { Memory as MemoryItem, MemoryKind } from "../api";
import {
  add,
  edit,
  KINDS,
  memories,
  memoryActionError,
  memoryEnabled,
  memoryError,
  memoryStatus,
  refreshMemory,
  remove,
  setEnabled,
} from "../state/memory";
import { go } from "../state/router";
import { Button, FOCUS, IconButton, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Page } from "../ui/Page";
import { Card, Empty, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { relative } from "./Ledger";

// Row state is module-level so it survives a re-render of the list.
const editing = signal<string | null>(null);
const editText = signal("");
const deleting = signal<string | null>(null);
const adding = signal(false);
const addKind = signal<MemoryKind>("about_me");
const addText = signal("");
const busy = signal(false);

function startEdit(m: MemoryItem) {
  editing.set(m.id);
  editText.set(m.text);
  deleting.set(null);
}

async function saveEdit(id: string) {
  if (busy() || editText().trim() === "") return;
  busy.set(true);
  if (await edit(id, editText())) editing.set(null);
  busy.set(false);
}

async function confirmDelete(id: string) {
  if (busy()) return;
  busy.set(true);
  if (await remove(id)) deleting.set(null);
  busy.set(false);
}

async function saveNew() {
  if (busy() || addText().trim() === "") return;
  busy.set(true);
  if (await add(addKind(), addText())) {
    addText.set("");
    adding.set(false);
  }
  busy.set(false);
}

function MemoryRow(props: { memory: MemoryItem; last: boolean }) {
  const m = () => props.memory;
  const border = () => (props.last ? "" : "border-b border-border");
  return (
    <View class={`${border()} px-4 py-3`}>
      <If
        when={editing() === m().id}
        else={
          <View class="min-h-8 flex-row items-center gap-3">
            <View class="flex-1 gap-1">
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{m().text}</Text>
              <If when={m().from_thread}>
                {(t) => (
                  <BaseButton
                    onPress={() => go({ screen: "ask", branch: null, thread: t() })}
                    accessibilityLabel={`Open the conversation this came from: ${m().text}`}
                    class={`flex-row items-center gap-1 self-start rounded-(--radius-control) ${FOCUS}`}
                  >
                    <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`From a conversation · ${relative(m().created_at)}`}</Text>
                  </BaseButton>
                )}
              </If>
            </View>
            <If
              when={deleting() === m().id}
              else={
                <View class="flex-row gap-1">
                  <IconButton icon="pen" label={`Edit memory: ${m().text}`} onPress={() => startEdit(m())} />
                  <IconButton
                    icon="trash"
                    label={`Delete memory: ${m().text}`}
                    onPress={() => {
                      deleting.set(m().id);
                      editing.set(null);
                    }}
                  />
                </View>
              }
            >
              <View class="flex-row items-center gap-1">
                <Text class="pr-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Delete this?</Text>
                <Button
                  label="Delete"
                  variant="secondary"
                  small
                  busy={busy()}
                  accessibilityLabel={`Confirm delete: ${m().text}`}
                  onPress={() => void confirmDelete(m().id)}
                />
                <TextButton label="Keep" accessibilityLabel={`Keep: ${m().text}`} onPress={() => deleting.set(null)} />
              </View>
            </If>
          </View>
        }
      >
        <View class="gap-3">
          <Field
            label="Edit memory"
            hideLabel
            value={editText()}
            onChange={(v) => editText.set(v)}
            onSubmit={() => void saveEdit(m().id)}
          />
          <View class="flex-row items-center gap-2">
            <Button label="Save" small busy={busy()} accessibilityLabel="Save memory" onPress={() => void saveEdit(m().id)} />
            <TextButton label="Cancel" accessibilityLabel="Cancel editing" onPress={() => editing.set(null)} />
          </View>
        </View>
      </If>
    </View>
  );
}

function Section(props: { kind: (typeof KINDS)[number] }) {
  const items = () => memories().filter((m) => m.kind === props.kind.id);
  return (
    <If when={items().length > 0}>
      <View class="gap-2" role="group" accessibilityLabel={props.kind.title}>
        <View class="flex-row items-baseline gap-2 px-1">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
            {props.kind.title}
          </Text>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{props.kind.hint}</Text>
        </View>
        <View class="rounded-(--radius-card) border border-border bg-surface">
          <Each of={items()} key={(m) => m.id}>
            {(m, i) => <MemoryRow memory={m()} last={i() === items().length - 1} />}
          </Each>
        </View>
      </View>
    </If>
  );
}

function AddMemory() {
  return (
    <If
      when={adding()}
      else={
        <BaseButton
          onPress={() => adding.set(true)}
          accessibilityLabel="Add a memory"
          class={`h-12 flex-row items-center gap-3 rounded-(--radius-card) border border-dashed border-border px-4 transition-colors duration-120 hover:bg-surface-2 ${FOCUS}`}
        >
          <Icon name="plus" tone="text-2" size={20} />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Add a memory</Text>
        </BaseButton>
      }
    >
      <View class="gap-3 rounded-(--radius-card) border border-border bg-surface p-4" role="group" accessibilityLabel="Add a memory">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Add a memory</Text>
        <View class="flex-row flex-wrap gap-2">
          <Each of={KINDS} key={(k) => k.id}>
            {(k) => (
              <BaseButton
                onPress={() => addKind.set(k().id)}
                selected={addKind() === k().id}
                accessibilityLabel={`Kind: ${k().title}`}
                class={`h-8 justify-center rounded-full border px-3 transition-colors duration-120 ${FOCUS} ${
                  addKind() === k().id ? "border-accent bg-accent-soft" : "border-border hover:bg-surface-2"
                }`}
              >
                <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${addKind() === k().id ? "font-medium text-accent" : "text-text-2"}`}>{k().title}</Text>
              </BaseButton>
            )}
          </Each>
        </View>
        <Field
          label="New memory"
          hideLabel
          placeholder="One sentence, in your own words."
          value={addText()}
          onChange={(v) => addText.set(v)}
          onSubmit={() => void saveNew()}
        />
        <View class="flex-row items-center gap-2">
          <Button label="Save" small busy={busy()} disabled={addText().trim() === ""} accessibilityLabel="Save new memory" onPress={() => void saveNew()} />
          <TextButton label="Cancel" accessibilityLabel="Cancel adding" onPress={() => adding.set(false)} />
        </View>
      </View>
    </If>
  );
}

function Switcher() {
  const on = () => memoryEnabled() === true;
  return (
    <Card>
      <View class="flex-row items-start gap-4">
        <View class="flex-1 gap-1">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Remember things about me</Text>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{on() ? "On" : memoryEnabled() === null ? "" : "Off"}</Text>
        </View>
        <Switch
          checked={on()}
          disabled={memoryEnabled() === null}
          onChange={({ checked }) => void setEnabled(checked)}
          accessibilityLabel="Remember things about me"
          class={`rounded-full ${FOCUS}`}
          trackClass="h-6 w-10 justify-center rounded-full border border-border bg-surface-2 transition-colors duration-120 checked:border-accent checked:bg-accent"
          thumbClass="ml-0.5 h-5 w-5 rounded-full bg-text-2 transition-transform duration-120 checked:translate-x-4 checked:bg-on-accent"
        />
      </View>
      <View class="gap-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
          When this is on, the assistant keeps short notes about you, such as your role and how you like answers, from
          what you tell it in chat. It uses them when it answers you.
        </Text>
        <View class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="lock" tone="text-2" />
          </View>
          <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
            Only you can see these notes. Admins can't, and neither can the people you share a conversation with.
          </Text>
        </View>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
          When it is off, nothing new is remembered and nothing is used to answer you. What is already here stays until
          you delete it.
        </Text>
      </View>
      <ErrorLine message={memoryActionError()} />
    </Card>
  );
}

export function Memory() {
  void refreshMemory();
  const loading = () => memoryStatus() === "loading" && memories().length === 0;
  const none = () => memoryStatus() === "ready" && memories().length === 0;
  return (
    <Page title="Memory" description="What the assistant remembers about you, for you alone.">
      <Switcher />
      <ErrorLine message={memoryError()} />
      <If when={loading()}>
        <Skeleton rows={2} />
      </If>
      <If when={none()}>
        <Empty icon="bookmark" title="Nothing remembered yet">
          <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
            Tell the assistant how you work or how you like answers, or add a note yourself below.
          </Text>
        </Empty>
      </If>
      <View class={`gap-6 ${memoryEnabled() === false ? "opacity-60" : ""}`}>
        <Each of={KINDS} key={(k) => k.id}>
          {(k) => <Section kind={k()} />}
        </Each>
      </View>
      <AddMemory />
    </Page>
  );
}
