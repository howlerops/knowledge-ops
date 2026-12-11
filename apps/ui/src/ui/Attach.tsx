import { signal, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { describeError } from "../api";
import type { FileChip } from "../api";
import {
  chipOf,
  closePicker,
  formatSize,
  kindLabel,
  loadPicker,
  openPicker,
  pickerError,
  pickerItems,
  pickerOpen,
  pickerQuery,
  pickFiles,
  readingShort,
  sendPicked,
} from "../state/vault";
import { FOCUS, IconButton, TextButton } from "./Button";
import { Field } from "./Field";
import { Icon } from "./Icon";
import { Chip } from "./Parts";
import { ErrorLine } from "./Text";

/**
 * A file as a pill: its name, how big, and whether its text was read. `onRemove` adds an x; `onOpen` makes the name a button
 * (a document attached to a question opens beside the chat, spec 0212).
 */
export function FileChipView(props: { file: FileChip; onRemove?: () => void; onOpen?: () => void }) {
  const f = () => props.file;
  const words = () => (
    <>
      <Icon name="file" tone="text-2" />
      <Text class="max-w-[220px] text-(length:--fs-meta) leading-(--lh-meta) text-text" style={{ numberOfLines: 1 }}>
        {f().name}
      </Text>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${kindLabel(f().mime, f().name)} · ${formatSize(f().size)}${f().extraction.state === "done" ? "" : ` · ${readingShort(f().extraction)}`}`}</Text>
    </>
  );
  return (
    <View
      class="h-8 flex-row items-center gap-2 self-start rounded-full border border-border bg-surface px-3"
      role="group"
      accessibilityLabel={`Attached file ${f().name}`}
    >
      <If when={props.onOpen} else={words()}>
        {(open) => (
          <BaseButton onPress={open()} accessibilityLabel={`Open the attached file ${f().name}`} class={`h-7 flex-row items-center gap-2 rounded-full ${FOCUS}`}>
            {words()}
          </BaseButton>
        )}
      </If>
      <If when={props.onRemove}>
        {(remove) => <IconButton icon="close" label={`Remove ${f().name}`} onPress={remove()} />}
      </If>
    </View>
  );
}

/** What a reader may know of attached files they cannot see: only that they exist. */
export function hiddenFilesLine(n: number): string {
  return n === 1 ? "An attachment you don't have access to" : `${n} attachments you don't have access to`;
}

/**
 * The attach control above a composer: upload a file from this device, or pick one that is
 * already in the Vault. `onAttach` makes the file part of the question (or the interview) and
 * throws when the server refuses; the sentence is shown here.
 */
export function AttachBar(props: {
  kind: string;
  /** Place for files uploaded from here: "personal", or `interview:<id>`. */
  where: () => string;
  onAttach: (chip: FileChip) => Promise<void>;
  disabled?: boolean;
  note?: string | null;
  /** The label of the upload button: "Add evidence" in a conflict. */
  addLabel?: string;
}) {
  const busy = signal(false);
  const problem = signal<string | null>(null);
  async function attach(chip: FileChip): Promise<void> {
    try {
      await props.onAttach(chip);
      problem.set(null);
    } catch (e) {
      problem.set(`${chip.name} could not be attached. ${describeError(e)}`);
    }
  }
  async function upload(): Promise<void> {
    if (busy()) return;
    problem.set(null);
    const { files, error } = await pickFiles(true);
    if (error !== null) {
      problem.set(error);
      return;
    }
    busy.set(true);
    try {
      for (const f of files) {
        const sent = await sendPicked(f, props.where(), []);
        if (!sent.ok) {
          problem.set(sent.error);
          continue;
        }
        await attach(chipOf(sent.item));
      }
    } finally {
      busy.set(false);
    }
  }
  return (
    <View class="w-full gap-2" style={{ maxWidth: 760 }}>
      <View class="flex-row flex-wrap items-center gap-1">
        <TextButton
          label={busy() ? "Sending…" : (props.addLabel ?? "Upload a file")}
          icon="paperclip"
          meta
          accessibilityLabel={props.addLabel ? `${props.addLabel}: upload a file` : "Attach: upload a file"}
          disabled={props.disabled || busy()}
          onPress={() => void upload()}
        />
        <TextButton
          label="From the Vault"
          icon="folder"
          meta
          accessibilityLabel={props.addLabel ? `${props.addLabel}: pick from the Vault` : "Attach: pick from the Vault"}
          disabled={props.disabled}
          onPress={() => (pickerOpen() === props.kind ? closePicker() : openPicker(props.kind))}
        />
      </View>
      <ErrorLine message={problem()} />
      <If when={props.note}>{(n) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{n()}</Text>}</If>
      <If when={pickerOpen() === props.kind}>
        <View class="gap-2 rounded-(--radius-card) border border-border bg-surface p-3" role="group" accessibilityLabel="Pick a file from the Vault">
          <View class="flex-row items-center gap-2">
            <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Pick a file from the Vault</Text>
            <IconButton icon="close" label="Close the file list" onPress={closePicker} />
          </View>
          <Field
            label="Search files"
            hideLabel
            value={pickerQuery()}
            onChange={(v) => pickerQuery.set(v)}
            onSubmit={() => void loadPicker()}
            placeholder="Search by file name"
          />
          <ErrorLine message={pickerError()} />
          <If when={pickerItems() === null}>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Loading…</Text>
          </If>
          <If when={pickerItems() !== null && pickerItems()!.length === 0 && pickerError() === null}>
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">No file found. Use "Upload a file" to add one.</Text>
          </If>
          <Each of={pickerItems() ?? []} key={(i) => i.id}>
            {(i) => (
              <BaseButton
                onPress={() => {
                  closePicker();
                  void attach(chipOf(i()));
                }}
                accessibilityLabel={`Attach ${i().name}`}
                class={`flex-row items-center gap-2 rounded-(--radius-control) px-2 py-2 hover:bg-surface-2 ${FOCUS}`}
              >
                <Icon name="file" tone="text-2" />
                <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
                  {i().name}
                </Text>
                <Chip label={readingShort(i().extraction)} />
              </BaseButton>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}
