import { signal, Text, View } from "nsh";
import { Menu, MenuItem } from "nsh/base";
import { deleteCurrent, renameCurrent, threadAction } from "../state/thread";
import { forksOpen } from "../state/forks";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { touchMin } from "../state/shell";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { ErrorLine } from "../ui/Text";
import { TC } from "../ui/motion";

// The owner's actions on the open thread (spec 0035): rename it in the header, delete it
// after a confirm step. Both are owner-only on the server (403 `not_owner` for anyone else),
// so the header offers them to the owner only. State is module-level so it survives a
// re-render of the header.

/** What the header shows in place of the title: nothing special, the rename field, or the confirm. */
export const headerMode = signal<"title" | "rename" | "delete">("title");
const renameText = signal("");
const busy = signal(false);

export function startRename(title: string): void {
  threadAction.set({ error: null });
  renameText.set(title);
  headerMode.set("rename");
}

export function resetHeader(): void {
  headerMode.set("title");
  busy.set(false);
  threadAction.set({ error: null });
}

async function saveRename(): Promise<void> {
  if (busy() || renameText().trim() === "") return;
  busy.set(true);
  if (await renameCurrent(renameText())) headerMode.set("title");
  busy.set(false);
}

async function confirmDelete(): Promise<void> {
  if (busy()) return;
  busy.set(true);
  if (await deleteCurrent()) headerMode.set("title");
  busy.set(false);
}

/**
 * The "⋯" menu at the end of the header: Branches (N) when branches or new chats were made from this conversation (spec
 * 0228; anyone who can read it), then Rename and Delete for the owner.
 */
export function ThreadMenu(props: { title: string; owner?: boolean; forks?: number }) {
  const owner = () => props.owner ?? true;
  const forks = () => props.forks ?? 0;
  const trigger = (
    <View
      role="button"
      focusable
      accessibilityLabel="Conversation menu"
      style={{ minWidth: touchMin(32), minHeight: touchMin(32) }}
      class={`h-8 w-8 items-center justify-center rounded-(--radius-control) ${TC()} hover:bg-surface-2 ${FOCUS}`}
    >
      <Icon name="dots" tone="text-2" />
    </View>
  );
  return (
    <Menu
      align="end"
      offset={8}
      trigger={trigger}
      popupClass="w-56 rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
    >
      {/* The list opens once the menu has closed (the menu gives the focus back to its button first). */}
      <If when={forks() > 0}>
        <MenuItem
          onSelect={() => setTimeout(() => forksOpen.set(true), 50)}
          accessibilityLabel={`Branches (${forks()})`}
          style={{ minHeight: touchMin() }}
          class="h-9 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
        >
          <Icon name="fork" tone="text-2" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{`Branches (${forks()})`}</Text>
        </MenuItem>
      </If>
      <If when={owner()}>
        <MenuItem
          onSelect={() => startRename(props.title)}
          class="h-9 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
        >
          <Icon name="pen" tone="text-2" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Rename</Text>
        </MenuItem>
        <MenuItem
          onSelect={() => {
            threadAction.set({ error: null });
            headerMode.set("delete");
          }}
          class="h-9 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
        >
          <Icon name="trash" tone="danger" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-danger">Delete conversation</Text>
        </MenuItem>
      </If>
    </Menu>
  );
}

/** The title field with Save and Cancel, in the header's place. */
export function RenameRow() {
  return (
    <View class="flex-1 flex-row items-center gap-2">
      <View class="min-w-0 flex-1">
        <Field
          label="Conversation title"
          hideLabel
          value={renameText()}
          onChange={(v) => renameText.set(v)}
          onSubmit={() => void saveRename()}
        />
      </View>
      <Button label="Save" small busy={busy()} accessibilityLabel="Save title" onPress={() => void saveRename()} />
      <TextButton label="Cancel" accessibilityLabel="Cancel renaming" onPress={resetHeader} />
    </View>
  );
}

/** Two steps, as for a memory: the question, then the button. */
export function DeleteRow() {
  return (
    <View class="flex-1 flex-row items-center gap-2">
      <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 2 }}>
        Delete this conversation? It is removed for everyone it is shared with.
      </Text>
      <Button
        label="Delete"
        variant="secondary"
        small
        busy={busy()}
        accessibilityLabel="Confirm delete conversation"
        onPress={() => void confirmDelete()}
      />
      <TextButton label="Keep" accessibilityLabel="Keep conversation" onPress={resetHeader} />
    </View>
  );
}

/** A refusal or a failure of rename or delete, under the header. */
export function ThreadActionError() {
  return (
    <If when={threadAction().error}>
      {(m) => (
        <View class="border-b border-border bg-surface px-4 py-2">
          <ErrorLine message={m()} />
        </View>
      )}
    </If>
  );
}
