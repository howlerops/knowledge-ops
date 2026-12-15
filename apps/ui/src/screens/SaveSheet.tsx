import { safeArea, Scroll, Text, View } from "nsh";
import { Sheet } from "nsh/base";
import { Button, IconButton, TextButton } from "../ui/Button";
import { AudiencePicker } from "../ui/AudiencePicker";
import { Field } from "../ui/Field";
import { material } from "../ui/Glass";
import { Segmented } from "../ui/Tabs";
import { ErrorLine } from "../ui/Text";
import type { DocKind } from "../api";
import { chooseNewKind, closeSave, confirmSave, patchSave, saveDraft, savePlacements } from "../state/docs";

// "Save to the Vault" (spec 0207): a small sheet that asks for a name (suggested from the question), where the document goes
// (only the person, or a team, with the same audience control as sharing) and an optional note. Saving creates version 1.

const KIND_LABEL: Record<DocKind, string> = { markdown: "Markdown", table: "Table", chart: "Chart" };

function Body() {
  const d = () => saveDraft()!;
  const options = () => savePlacements().map((p) => ({ id: p.id, label: p.label, on: p.id === d().placement, onHint: "Chosen" }));
  const chosen = () => savePlacements().find((p) => p.id === d().placement)?.label ?? "Only me";
  return (
    <View class="gap-4 px-5 pb-5 pt-4" role="group" accessibilityLabel="Save to the Vault">
      <View class="flex-row items-start gap-2">
        <View class="min-w-0 flex-1 gap-1">
          <Text class="text-(length:--fs-title) leading-(--lh-title) font-semibold tracking-heading text-text" role="header">
            {d().source === "new" ? "New document" : "Save to the Vault"}
          </Text>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{d().what}</Text>
        </View>
        <IconButton icon="close" label="Close" onPress={closeSave} />
      </View>
      <If when={d().source === "new"}>
        <Segmented
          label="Kind of document"
          items={(["markdown", "table", "chart"] as DocKind[]).map((k) => ({ id: k, label: KIND_LABEL[k] }))}
          value={d().kind}
          onChange={(k) => chooseNewKind(k as DocKind)}
        />
      </If>
      <Field label="Name" value={d().name} onChange={(v) => patchSave({ name: v, error: null })} onSubmit={() => void confirmSave()} placeholder="Name of the document" />
      <View class="gap-2">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Where it goes</Text>
        <AudiencePicker
          title="Where it goes"
          hint="Only you, or one of your teams. You can share it wider later."
          label="Where it goes"
          verb="Save for"
          searchLabel="Search teams"
          options={options()}
          audience={[chosen()]}
          onPick={(id) => patchSave({ placement: id })}
        />
      </View>
      <Field label="Note (optional)" value={d().note} onChange={(v) => patchSave({ note: v })} placeholder="What this is, or why you are keeping it" />
      <ErrorLine message={d().error} />
      <View class="flex-row flex-wrap items-center gap-2">
        <Button label="Save" busy={d().busy} accessibilityLabel="Save document" onPress={() => void confirmSave()} />
        <TextButton label="Cancel" accessibilityLabel="Cancel saving" onPress={closeSave} />
      </View>
    </View>
  );
}

/** The sheet itself: open while there is something to save. */
export function SaveSheet() {
  return (
    <Sheet
      open={saveDraft() !== null}
      side="bottom"
      closeOnSwipe
      onOpenChange={(e) => {
        if (!e.open && saveDraft() !== null) closeSave();
      }}
      accessibilityLabel="Save to the Vault"
      popupClass={`w-full max-w-[560px] self-center rounded-t-(--radius-card) ${material("strong")}`}
      backdropClass="bg-text/30"
    >
      <Scroll style={{ maxHeight: 640 }} contentStyle={{ paddingBottom: Math.round(safeArea().bottom) }}>
        <If when={saveDraft() !== null}>
          <Body />
        </If>
      </Scroll>
    </Sheet>
  );
}
