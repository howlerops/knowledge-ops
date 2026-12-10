import { keymap, Text, View, windowSize } from "nsh";
import { Command, Dialog } from "nsh/base";
import type { CommandItem } from "nsh/base";
import { closePalette, entries, paletteLoading, paletteOpen, paletteQuery, setPaletteQuery } from "../state/palette";
import { Glass } from "../ui/Glass";
import { Icon } from "../ui/Icon";
import { keyboardHints } from "../state/shell";

/**
 * The command palette: nsh's `Command` in a `Dialog`, drawn on the strong glass material. The
 * entries come from `state/palette.ts` (screens, actions, conversations, files, "Ask: ..."); the
 * server ranks the files, so `Command` does not filter (`filterable` off).
 */
export function Palette() {
  const phone = () => windowSize().width < 600;
  const items = (): CommandItem[] => entries(paletteQuery()).map((e) => ({ id: e.id, label: e.label, group: e.group }));
  const byId = (id: string) => entries(paletteQuery()).find((e) => e.id === id);
  return (
    <Dialog
      open={paletteOpen()}
      onOpenChange={(e) => {
        if (!e.open) closePalette();
      }}
      animation="fade"
      accessibilityLabel="Command palette"
      backdropClass="bg-text/25"
      class="flex-1 items-center"
      style={{ paddingTop: phone() ? 56 : 96, paddingHorizontal: 12 }}
    >
      <Glass kind="strong" class="w-full overflow-hidden rounded-(--radius-card) shadow-float dark:shadow-float-dark" style={{ maxWidth: 580 }}>
        <Command
          items={items()}
          query={paletteQuery()}
          onQueryChange={({ query }) => setPaletteQuery(query)}
          filterable={false}
          loading={paletteLoading()}
          placeholder="Search screens, files and conversations, or ask"
          accessibilityLabel="Commands"
          searchAccessibilityLabel="Search commands"
          autoFocus
          onSelect={({ id }) => {
            const e = byId(id);
            closePalette();
            e?.run();
          }}
          onCancel={closePalette}
          class="w-full"
          searchBarClass="h-12 flex-row items-center gap-2 border-b border-glass-border px-4"
          searchClass="h-12 flex-1 text-(length:--fs-compose) leading-(--lh-compose) text-text placeholder:text-text-2"
          listClass="max-h-96 p-2"
          groupClass="px-3 pb-1 pt-3 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2"
          separatorClass="h-0"
          itemClass="group h-11 flex-row items-center rounded-(--radius-pill) px-3 focus:bg-accent/15 hover:bg-text/10"
          searchPrefix={<Icon name="search" tone="text-2" size={20} />}
          empty={<Text class="px-4 py-8 text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{keyboardHints() ? "Nothing matches. Press Enter on Ask to put it as a question." : "Nothing matches. Tap Ask to put it as a question."}</Text>}
          footer={
            // The keys are only described where there is a keyboard.
            !keyboardHints() ? undefined : <View class="h-9 flex-row items-center justify-between border-t border-glass-border px-4">
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Enter opens, Esc closes</Text>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{keymap.label("mod+k")}</Text>
            </View>
          }
          renderItem={(entry) => (
            <View class="flex-1 flex-row items-center gap-3">
              <Icon name={(byId(entry.id)?.icon ?? "search") as never} tone="text-2" />
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
                {entry.label}
              </Text>
            </View>
          )}
        />
      </Glass>
    </Dialog>
  );
}
