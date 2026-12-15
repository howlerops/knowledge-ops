import { Notified } from "../ui/Toast";
import { BlockEditor } from "../ui/BlockEditor";
import { Markdown } from "../ui/Markdown";
import { DocumentText } from "../ui/DocumentText";
import { DocView } from "./Doc";
import { closeDoc, isDocument, loadDoc, loadVersions, openDoc, openInPanel, openNewDocument, restore, unsaved, viewVersion, whyNot } from "../state/docs";
import { editKindOf } from "../blocks/doc";
import { cleanup, computed, effect, keymap, safeArea, Scroll, signal, Text, untracked, View, windowSize } from "nsh";
import type { ScrollRef, ViewRef } from "nsh";
import { Button as BaseButton, ResizablePanel, ResizablePanelGroup, Sheet } from "nsh/base";
import type { FileDetail, VaultItem, VersionRow } from "../api";
import { go, location } from "../state/router";
import {
  ADDED_CHOICES,
  added,
  addedSummary,
  addView,
  appliedQuery,
  activeFilters,
  actionError,
  backToList,
  actionNotice,
  busyAction,
  canDownload,
  clearFilters,
  clearQuery,
  closeItem,
  countLine,
  dateOf,
  detail,
  detailError,
  detailStatus,
  dismissUpload,
  download,
  enterList,
  eraseAsk,
  eraseItem,
  erased,
  filtered,
  followAddress,
  formatSize,
  items,
  itemTab,
  kindLabel,
  labelDraft,
  listError,
  listLoading,
  loadDetail,
  loadMore,
  neighbour,
  nextCursor,
  openFile,
  noVault,
  pickAndUpload,
  placements,
  query,
  reading,
  readingLine,
  readingShort,
  removeFilter,
  saveLabels,
  searchIn,
  SEARCH_IN_CHOICES,
  searchNow,
  selectFile,
  setAdded,
  setQuery,
  setReading,
  setSearchIn,
  setSort,
  setTypes,
  setWhere,
  shareAsk,
  audienceChips,
  shareChoices,
  shareOptions,
  shareWith,
  snippetParts,
  text,
  textLines,
  textLoading,
  textOpen,
  TEXT_PREVIEW_LINES,
  toggleText,
  types,
  typeSummary,
  TYPE_CHOICES,
  uploadLabels,
  uploadPlacement,
  uploads,
  viewDraft,
  viewScope,
  where,
  whereSummary,
  WHERE_CHOICES,
  sortBy,
  SORT_CHOICES,
  sortSummary,
  statusSummary,
  STATUS_CHOICES,
  loadList,
} from "../state/vault";
import type { Added, ItemTab, Reading, SearchIn, SortBy, TypeGroup, Where } from "../state/vault";
import { AudiencePicker } from "../ui/AudiencePicker";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { FilterChip, FilterPill, SearchBox } from "../ui/Filter";
import { Icon } from "../ui/Icon";
import { LAYOUT } from "../ui/tokens";
import { Glass, material } from "../ui/Glass";
import { Page } from "../ui/Page";
import { Segmented } from "../ui/Tabs";
import { collapsed, touchMin } from "../state/shell";
import { ActionButton, MoreActions, SheetHeader, SheetTabs } from "../ui/SheetHeader";
import type { MoreAction } from "../ui/SheetHeader";
import { Callout, Card, Chip, Empty, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { relative } from "./Ledger";
import { TC } from "../ui/motion";
import { VideoPlayer } from "../ui/VideoPlayer";

/** Who can read a file, in a few words, for a list row. */
export function whoSees(i: VaultItem): string {
  switch (i.placement_kind) {
    case "personal":
      return i.mine ? "Only you" : `Only ${i.uploader_name ?? "the person who added it"}`;
    case "team":
      return "A team";
    case "company":
      return "Everyone in the company";
    case "interview":
      return "Shared in an interview";
    case "thread":
      return "In a conversation";
  }
}

/** A small round-cornered choice that stays pressed: a filter or a place. */
function Choice(props: { label: string; on: boolean; onPress: () => void; accessibilityLabel?: string }) {
  return (
    <BaseButton
      onPress={props.onPress}
      selected={props.on}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      class={`h-8 flex-row items-center rounded-full border px-3 ${TC()} hover:bg-surface-2 ${FOCUS} ${
        props.on ? "border-accent bg-accent-soft" : "border-border"
      }`}
    >
      <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${props.on ? "font-medium text-accent" : "text-text-2"}`}>{props.label}</Text>
    </BaseButton>
  );
}

function ReadingChip(props: { item: { extraction: VaultItem["extraction"] } }) {
  const line = () => readingLine(props.item.extraction);
  const tone = () => (line().tone === "ok" ? "accent" : line().tone === "bad" ? "warn" : "neutral");
  return <Chip label={readingShort(props.item.extraction)} tone={tone()} icon={line().tone === "pending" ? "retry" : line().tone === "ok" ? "check" : undefined} />;
}

// --- The list --------------------------------------------------------------------------------------

/** The file the address says is open, if any (`/vault/<id>`). */
const open = computed(() => location().item ?? null);
/**
 * Wide enough for the list and the open file side by side (spec 0195); below this the file opens as a sheet over the
 * list. It is the width where the evidence panel stops being a sheet, too.
 */
const twoPane = () => windowSize().width >= LAYOUT.sheetBelow;
/** A phone-sized window (spec 0186): the upload card is one row and the page header is just its title. */
const phone = () => windowSize().width < LAYOUT.stackBelow;
/** The list is in a narrow place: a phone, or the left pane beside an open file. Its bars are one row, scrolling sideways. */
const tight = () => phone() || (open() !== null && twoPane());
/** On a phone: whether the "who can read it, labels" options of the upload row are open. */
const uploadOptions = signal(false);

function UploadCard() {
  const compact = () => tight();
  // "Everyone in the company" is "Company" and "The Sales team" is "Sales team", so it fits beside the button.
  const choiceLabel = () => (placements().find((p) => p.id === uploadPlacement())?.label ?? "").replace("Everyone in the company", "Company").replace(/^The /, "");
  const options = () => !compact() || uploadOptions();
  return (
    <Card>
      <If when={!compact()}>
        <View class="gap-1">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
            Add files
          </Text>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
            Pick files from this device. Their text is read so answers can use them; the file stays as it was. This app
            cannot take files dropped onto the window, so use the button.
          </Text>
        </View>
      </If>
      <If when={compact()}>
        <View class="flex-row items-center gap-3">
          <Button label={windowSize().width < 360 ? "Upload" : "Upload files"} accessibilityLabel="Upload files" icon="plus" small onPress={() => void pickAndUpload()} />
          <Text class="min-w-0 flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>
            {uploadOptions() ? "" : choiceLabel()}
          </Text>
          <TextButton
            label={uploadOptions() ? "Hide options" : "Options"}
            meta
            accessibilityLabel={uploadOptions() ? "Hide upload options" : "Upload options: who can read it, labels"}
            onPress={() => uploadOptions.update((v) => !v)}
          />
        </View>
      </If>
      <If when={options()}>
      <View class="gap-2">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Who can read what you add</Text>
        <View class="flex-row flex-wrap gap-2">
          <Each of={placements()} key={(p) => p.id}>
            {(p) => <Choice label={p().label} on={uploadPlacement() === p().id} onPress={() => uploadPlacement.set(p().id)} accessibilityLabel={`Add for: ${p().label}`} />}
          </Each>
        </View>
      </View>
      <Field
        label="Sensitivity labels (optional)"
        value={uploadLabels()}
        onChange={(v) => uploadLabels.set(v)}
        placeholder="confidential, hr"
      />
      <If when={!compact()}>
        <View class="flex-row">
          <Button label="Upload files" icon="plus" onPress={() => void pickAndUpload()} />
        </View>
      </If>
      </If>
      <Each of={uploads()} key={(u) => u.key}>
        {(u) => (
          <View class="gap-1 border-t border-border pt-3" role="group" accessibilityLabel={`Upload ${u().name}`}>
            <View class="flex-row items-center gap-2">
              <Icon name={u().phase === "failed" ? "alert" : u().phase === "done" ? "check" : "retry"} tone={u().phase === "failed" ? "danger" : u().phase === "done" ? "ok" : "text-2"} />
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
                {u().name}
              </Text>
              <If when={u().phase !== "sending"}>
                <TextButton label="Dismiss" meta accessibilityLabel={`Dismiss ${u().name}`} onPress={() => dismissUpload(u().key)} />
              </If>
            </View>
            <If when={u().phase === "sending"}>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Sending…</Text>
            </If>
            <If when={u().phase === "done" ? u().item : null}>
              {(it) => {
                // The row follows the list, so "Reading…" turns into "Ready" by itself.
                const now = () => (items() ?? []).find((x) => x.id === it().id) ?? it();
                return (
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                    {u().duplicate
                      ? "Already added here: the same file was kept as it was."
                      : readingLine(now().extraction).text === "Ready"
                        ? "Added and read."
                        : `Added. ${readingLine(now().extraction).text}`}
                  </Text>
                );
              }}
            </If>
            <If when={u().phase === "failed"}>
              <ErrorLine message={u().error} />
            </If>
          </View>
        )}
      </Each>
    </Card>
  );
}

/** Why a file with no readable text gives answers nothing to quote. It matches no Status choice but "Any". */
function noTextLine(e: VaultItem["extraction"]): string {
  const why = e.state === "none" && e.why ? ` (${e.why})` : "";
  return `No readable text${why}, so answers cannot use this file.`;
}

/** The rows' views, so the arrow keys can move the focus along with the selection. */
const rowRefs = new Map<string, ViewRef>();

/** A passage of a file's text that matched the search, the matched words in bold on a tint. */
function Snippet(props: { text: string }) {
  const parts = () => snippetParts(props.text, appliedQuery());
  return (
    <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 2 }}>
      <Each of={parts()}>
        {(p) => <Text class={p().hit ? "rounded-sm bg-accent-soft font-semibold text-text" : ""}>{p().text}</Text>}
      </Each>
    </Text>
  );
}

function Row(props: { item: VaultItem }) {
  const i = () => props.item;
  const selected = () => open() === i().id;
  const snippet = () => {
    const m = i().match;
    return m && m.in === "content" && m.snippet.trim() !== "" ? m.snippet : null;
  };
  cleanup(() => rowRefs.delete(props.item.id));
  return (
    <BaseButton
      onPress={() => openFile(i().id)}
      selected={selected()}
      accessibilityLabel={`Open ${i().name}`}
      ref={(r: ViewRef) => rowRefs.set(i().id, r)}
      class={`flex-row items-center gap-3 rounded-(--radius-card) border px-4 py-3 ${TC()} ${FOCUS} ${
        selected() ? "border-accent bg-surface shadow-float dark:shadow-float-dark" : "border-border bg-surface hover:bg-surface-2"
      }`}
    >
      <Icon name="file" tone={selected() ? "accent" : "text-2"} size={20} />
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text" style={{ numberOfLines: 1 }}>
          {i().name}
        </Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>
          {`${kindLabel(i().mime, i().name)} · ${formatSize(i().size)} · ${i().mine ? "You" : (i().uploader_name ?? "Someone")} · ${whoSees(i())} · ${dateOf(i().uploaded_at)}`}
        </Text>
        <If when={snippet()}>{(t) => <Snippet text={t()} />}</If>
        <If when={i().extraction.state === "none"}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" accessibilityLabel={`${i().name}: ${noTextLine(i().extraction)}`}>
            {noTextLine(i().extraction)}
          </Text>
        </If>
      </View>
      <If when={i().labels.length > 0}>
        <Icon name="lock" tone="warn" />
      </If>
      <ReadingChip item={i()} />
    </BaseButton>
  );
}

/**
 * Up and Down move the selection along the list while a file is open beside it (spec 0195): the file changes with no
 * new history entry, and the focus follows to the row so it scrolls into view. A text field keeps its arrow keys
 * (`notEditing`); a menu that is open takes them first.
 */
function useRowKeys(): void {
  let unbind: (() => void)[] = [];
  const off = () => {
    for (const u of unbind) u();
    unbind = [];
  };
  const step = (dir: 1 | -1) => {
    const now = open();
    if (now === null) return;
    const to = neighbour(now, dir);
    if (to === null) return;
    selectFile(to, true);
    setTimeout(() => rowRefs.get(to)?.focus(), 0);
  };
  cleanup(off);
  effect(() => {
    const isOpen = open() !== null;
    untracked(() => {
      off();
      if (!isOpen) return;
      try {
        unbind = [
          keymap.bind("down", () => step(1), { scope: "app", when: "notEditing", repeat: true }),
          keymap.bind("up", () => step(-1), { scope: "app", when: "notEditing", repeat: true }),
        ];
      } catch (_) {
        unbind = [];
      }
    });
  });
}

/** Whether the scrolling part of the filter bar has more pills past its right edge (an arrow says so). */
const moreRight = signal(true);
let barRef: ScrollRef | undefined;

/** The search box and the filter bar: one row of pills, scrolling sideways on a narrow screen, never wrapping. */
function Filters() {
  return (
    <View class="gap-3">
      <SearchBox
        label="Search files"
        value={query()}
        onChange={setQuery}
        onSubmit={searchNow}
        onClear={clearQuery}
        placeholder="Search names and contents"
      />
      <If when={query().trim() !== ""}>
        <Segmented label="Search in" items={SEARCH_IN_CHOICES} value={searchIn()} onChange={(id) => setSearchIn(id as SearchIn)} />
      </If>
      <View class="flex-row items-center gap-2">
        <View class="min-w-0 flex-1">
          <Scroll
            horizontal
            scrollbar={false}
            class="flex-none"
            accessibilityLabel="Filters"
            style={tight() && moreRight() ? { maskImage: "linear-gradient(90deg, #000 82%, #0000)" } : {}}
            scrollEventThrottle={50}
            onScroll={({ offset, contentSize, size }) => moreRight.set(offset.x + size.width < contentSize.width - 4)}
            ref={(r: ScrollRef) => (barRef = r)}
          >
            <View class="flex-row items-center gap-2 pr-6">
              <FilterPill
                name="Where"
                summary={whereSummary()}
                choices={WHERE_CHOICES}
                selected={[where()]}
                active={where() !== ""}
                onChange={([id]) => setWhere(id as Where)}
              />
              <FilterPill
                name="Type"
                summary={typeSummary()}
                choices={TYPE_CHOICES}
                selected={types()}
                active={types().length > 0}
                multiple
                anyLabel="Any type"
                onChange={(ids) => setTypes(ids as TypeGroup[])}
              />
              <FilterPill
                name="Added"
                summary={addedSummary()}
                choices={ADDED_CHOICES}
                selected={[added()]}
                active={added() !== ""}
                onChange={([id]) => setAdded(id as Added)}
              />
              <FilterPill
                name="Status"
                summary={statusSummary()}
                choices={STATUS_CHOICES}
                selected={[reading()]}
                active={reading() !== ""}
                onChange={([id]) => setReading(id as Reading)}
              />
            </View>
          </Scroll>
          <If when={tight() && moreRight()}>
            <BaseButton
              onPress={() => barRef?.scrollTo({ x: 10000, animated: true })}
              accessibilityLabel="More filters"
              class={`absolute bottom-0 right-0 top-0 w-9 items-end justify-center ${FOCUS}`}
            >
              <Icon name="chevron-right" tone="text-2" />
            </BaseButton>
          </If>
        </View>
        <FilterPill
          name="Sort"
          summary={sortSummary()}
          choices={SORT_CHOICES}
          selected={[sortBy()]}
          active={sortBy() !== "newest"}
          align="end"
          shown={tight() && sortBy() === "newest" ? "Sort" : null}
          onChange={([id]) => setSort(id as SortBy)}
        />
      </View>
      <ResultLine />
    </View>
  );
}

/** How many files, and one chip for each filter that is on. */
function ResultLine() {
  const chips = () => activeFilters();
  return (
    <View class="gap-2">
      <View class="min-h-7 flex-row items-center gap-2">
        <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2" accessibilityLabel={`Results: ${countLine()}`}>
          {countLine()}
        </Text>
        <If when={chips().length >= 2}>
          <TextButton label="Clear all" meta onPress={clearFilters} />
        </If>
      </View>
      <If when={chips().length > 0}>
        <View class="flex-row flex-wrap gap-2">
          <Each of={chips()} key={(c) => c.id}>
            {(c) => <FilterChip label={c().label} onRemove={() => removeFilter(c().id)} />}
          </Each>
        </View>
      </If>
    </View>
  );
}

function List() {
  return (
    <Page
      title="Vault"
      description={tight() ? "" : "Files you and your colleagues added. Anyone can ask about a file they can read; what they may read is decided by where it was added and its labels."}
    >
      <View class="gap-6">
        <If when={!noVault()} else={
          <Empty icon="folder" title="No file vault here">
            <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
              This workspace has not been set up to keep files. Ask your administrator to turn it on.
            </Text>
          </Empty>
        }>
          <UploadCard />
          <View class="flex-row">
            <Button label="New document" variant="secondary" small icon="plus" onPress={() => openNewDocument()} />
          </View>
          <Filters />
          <ErrorLine message={listError()} onRetry={() => void loadList()} />
          <If when={items() === null}>
            <Skeleton rows={3} />
          </If>
          <View class="gap-2">
            <Each of={items() ?? []} key={(i) => i.id}>
              {(i) => <Row item={i()} />}
            </Each>
          </View>
          <If when={items() !== null && items()!.length === 0 && listError() === null && !listLoading()}>
            <If
              when={filtered()}
              else={
                <Empty icon="folder" title="No files yet">
                  <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
                    Add a document, a spreadsheet, a PDF or a recording above. Only you can read it until you share it.
                  </Text>
                </Empty>
              }
            >
              <Empty icon="search" title="Nothing to show">
                <View class="items-center gap-2">
                  <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Try different words, or take a filter off.</Text>
                  <Button label="Clear filters" variant="secondary" small onPress={clearFilters} />
                </View>
              </Empty>
            </If>
          </If>
          <If when={nextCursor() !== null}>
            <View class="flex-row">
              <Button label="Show more files" variant="secondary" busy={listLoading()} onPress={() => void loadMore()} />
            </View>
          </If>
        </If>
      </View>
    </Page>
  );
}

// --- The item page ---------------------------------------------------------------------------------
//
// The open file is a sheet on a phone and a pane beside the list on a wide window. Its header stays put while the body
// scrolls (the 2026-12-11 review, top pick 1): the name, the sensitivity badge, one row of actions (Open, Share,
// Download, and "..." for the rest), an optional media preview, and tabs for Details, Versions and Access. Only the
// selected tab's body scrolls, so the sheet stays about one screen tall on a phone and no action sits under a long scroll.

function Section(props: { title: string; children: import("nsh").JSX.Element }) {
  return (
    <View class="gap-2">
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
        {props.title}
      </Text>
      {props.children}
    </View>
  );
}

/** What an action did: a toast for a success, a line under the actions for a refusal (it stays until the next action). */
function Notice() {
  return (
    <>
      <Notified text={actionNotice()} />
      <ErrorLine message={actionError()} />
    </>
  );
}

/** Who can read it, as the header's badge says it: "Everyone in the company", "The Sales team", "Only you". */
function audienceBadge(d: FileDetail): string {
  const chips = audienceChips(d);
  if (chips.length > 0) return chips[0];
  if (d.visibility.kind === "interview") return "Shared in an interview";
  if (d.visibility.kind === "thread") return "In a conversation";
  return d.visibility.kind === "personal" ? "Private" : "Company";
}

/** The sensitivity badge (the labels, or that there are none) and who can read it. */
function Badges() {
  const d = () => detail()!;
  const labelled = () => d().labels.length > 0;
  return (
    <>
      <View accessibilityLabel={labelled() ? `Sensitivity labels: ${d().labels.join(", ")}` : "Sensitivity: no labels"}>
        <Chip label={labelled() ? d().labels.join(", ") : "No labels"} icon="lock" tone={labelled() ? "warn" : "neutral"} />
      </View>
      <View accessibilityLabel={`Who can see it: ${audienceBadge(d())}`}>
        <Chip label={audienceBadge(d())} icon="users" />
      </View>
    </>
  );
}

/** Whether the person may widen who can read the file, and there is someone left to widen it to. */
const canShare = (d: FileDetail) => d.can_share && shareChoices(d).length > 0;

/** The "..." menu: every action on the file that is not on the row. */
function moreActions(d: FileDetail): MoreAction[] {
  const out: MoreAction[] = [];
  if (d.can_relabel) {
    out.push({
      id: "labels",
      label: "Change labels",
      icon: "pen",
      onSelect: () => {
        itemTab.set("access");
        labelDraft.set(d.labels.join(", "));
      },
    });
  }
  if (d.can_erase && !eraseAsk()) {
    out.push({ id: "erase", label: "Erase", accessibilityLabel: `Erase ${d.name}`, icon: "trash", danger: true, onSelect: () => {
      shareAsk.set(null);
      eraseAsk.set(true);
    } });
  }
  return out;
}

/**
 * The row of actions, all outlined (a document's own Save version is the one filled button in view). Open shows a document
 * beside a conversation, where it can be edited and asked about; another file has nowhere else to open, so its row starts
 * at Share. Share opens the searchable list of audiences (a popover, or a sheet on a phone) and asks before it widens
 * anything. The rest (labels, erase) is under "...".
 */
function Actions() {
  const d = () => detail()!;
  return (
    <>
      <If when={isDocument(d())}>
        <ActionButton label="Open" icon="panel" accessibilityLabel="Open beside a conversation" onPress={() => openInPanel(d().id)} />
      </If>
      <If when={canShare(d())}>
        <AudiencePicker
          title="Share this file"
          hint="Sharing only widens who can read it. It cannot be taken back, though you can erase the file."
          options={shareOptions(d())}
          disabled={busyAction() !== null}
          onPick={(id) => {
            eraseAsk.set(false);
            shareAsk.set(id);
          }}
        />
      </If>
      <If when={canDownload()}>
        <ActionButton label="Download" accessibilityLabel="Download the original" onPress={() => void download(d().id)} />
      </If>
      <If when={moreActions(d()).length > 0}>
        <MoreActions items={moreActions(d())} />
      </If>
    </>
  );
}

/** Sharing waits for a second press, right under the actions, whichever tab is open. */
function ShareConfirm() {
  const d = () => detail()!;
  return (
    <If when={shareAsk()}>
      {(to) => {
        const choice = () => shareChoices(d()).find((c) => c.id === to());
        return (
          <View class="gap-2 rounded-(--radius-control) border border-warn/40 bg-warn-soft p-3" role="group" accessibilityLabel="Confirm sharing">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
              {`Share this file with ${choice()?.label ?? "them"}? They will be able to read the file and its text, and answers may quote it. Sharing can only widen who sees it: you cannot take it back to fewer people afterwards, though you can erase the file.`}
            </Text>
            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                label="Share"
                small
                busy={busyAction() === "share"}
                accessibilityLabel={`Confirm sharing with ${choice()?.label ?? "them"}`}
                onPress={() => void shareWith(to(), choice()?.label ?? "them").then(() => itemTab.set("access"))}
              />
              <TextButton label="Keep it as it is" onPress={() => shareAsk.set(null)} />
            </View>
          </View>
        );
      }}
    </If>
  );
}

/** Erasing waits for a second press, right under the actions, and says what cannot be undone. */
function EraseConfirm() {
  const d = () => detail()!;
  return (
    <If when={eraseAsk()}>
      <View class="gap-2 rounded-(--radius-control) border border-danger/40 bg-danger-soft p-3" role="group" accessibilityLabel="Confirm erase">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
          Erase this file for good? The file and the text read from it are destroyed, and the statements that rest on it
          alone are withdrawn from answers. This cannot be undone and no one can get it back.
        </Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button label="Erase for good" small busy={busyAction() === "erase"} accessibilityLabel={`Confirm erase of ${d().name}`} onPress={() => void eraseItem()} />
          <TextButton label="Keep it" onPress={() => eraseAsk.set(false)} />
        </View>
      </View>
    </If>
  );
}

function LabelsBlock() {
  const d = () => detail()!;
  return (
    <Section title="Sensitivity labels">
      <If when={d().labels.length > 0} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">No labels. Anyone who can read the file can read it.</Text>}>
        <View class="flex-row flex-wrap items-center gap-2">
          <Each of={d().labels} key={(l) => l}>
            {(l) => <Chip label={l()} icon="lock" tone="warn" />}
          </Each>
        </View>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Only people cleared for every label see the file, its text and what is drawn from it.</Text>
      </If>
      <If when={d().can_relabel}>
        <If
          when={labelDraft() !== null}
          else={<TextButton label="Change labels" icon="pen" onPress={() => labelDraft.set(d().labels.join(", "))} />}
        >
          <Field label="Labels, separated by commas" value={labelDraft() ?? ""} onChange={(v) => labelDraft.set(v)} onSubmit={() => void saveLabels()} />
          <View class="flex-row items-center gap-2">
            <Button label="Save labels" small busy={busyAction() === "labels"} onPress={() => void saveLabels()} />
            <TextButton label="Cancel" onPress={() => labelDraft.set(null)} />
          </View>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">You can only add a label you are cleared for yourself; someone who is, such as a lead or an admin, can add the others.</Text>
        </If>
      </If>
    </Section>
  );
}

function TextBlock() {
  const d = () => detail()!;
  return (
    <If
      when={isDocument(d())}
      else={<ReadText />}
    >
      <Section title={d().kind ? "Document" : "Text"}>
        <If when={openDoc()} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Loading the document…</Text>}>
          {(od) => <DocView d={od()} />}
        </If>
      </Section>
    </If>
  );
}

function ReadText() {
  const d = () => detail()!;
  return (
    <Section title="Text read from the file">
      <If when={d().editable === false}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" accessibilityLabel="Why this cannot be edited">{whyNot(d(), editKindOf(d()))}</Text>
      </If>
      <If
        when={d().extraction.state === "done"}
        else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{readingLine(d().extraction).text}.</Text>}
      >
        <If when={text() !== null} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{textLoading() ? "Loading the text…" : "The text is not loaded."}</Text>}>
          {/* Read-only: the server has no route that saves a new version of a file's text (spec 0198). */}
          <DocumentText text={text()?.text ?? ""} mime={d().mime} name={d().name} />
        </If>
      </If>
    </Section>
  );
}

function ViewsBlock() {
  const d = () => detail()!;
  return (
    <Section title="What people think of it">
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        A view is one person's impression of the file. It is kept with their name and is never treated as a fact.
      </Text>
      <If when={d().perceptions.length > 0} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Nobody has added a view yet.</Text>}>
        <Each of={d().perceptions} key={(p) => p.id}>
          {(p) => (
            <View class="gap-1 rounded-(--radius-control) bg-surface-2 px-3 py-2" role="group" accessibilityLabel={`View by ${p().mine ? "you" : (p().author_name ?? "someone")}`}>
              <Markdown text={p().text} size="ui" />
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${p().mine ? "You" : (p().author_name ?? "Someone")} · ${dateOf(p().at)}`}</Text>
            </View>
          )}
        </Each>
      </If>
      <BlockEditor label="Your view of this file" size="compact" value={viewDraft()} onChange={(v) => viewDraft.set(v)} placeholder="For example: this is the current price list, the old one is in the archive." />
      <View class="flex-row flex-wrap items-center gap-2">
        <Choice label="This file only" on={viewScope() === "item"} onPress={() => viewScope.set("item")} accessibilityLabel="View scope: this file only" />
        <Choice label="Just me" on={viewScope() === "personal"} onPress={() => viewScope.set("personal")} accessibilityLabel="View scope: just me" />
        <Choice label="The company" on={viewScope() === "company"} onPress={() => viewScope.set("company")} accessibilityLabel="View scope: the company" />
      </View>
      <View class="flex-row">
        <Button label="Add your view" variant="secondary" small disabled={viewDraft().trim() === ""} busy={busyAction() === "view"} onPress={() => void addView()} />
      </View>
    </Section>
  );
}

/** Details: what the file is and who can see it in two lines, its text or document, views, where it is attached, what was learned. */
function DetailsTab() {
  const d = () => detail()!;
  return (
    <View class="gap-6">
      <View class="gap-2">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" accessibilityLabel="About this file">
          {`${kindLabel(d().mime, d().name)} · ${formatSize(d().size)} · added by ${d().mine ? "you" : (d().uploader_name ?? "someone")}${d().uploaded_at ? ` ${relative(d().uploaded_at)}` : ""}`}
        </Text>
        <ReadingChip item={d()} />
        <View class="flex-row flex-wrap items-center gap-x-2" role="group" accessibilityLabel="Who can see it">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Who can see it</Text>
          <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{d().visibility.summary}</Text>
          <TextButton label="Access" meta tone="accent" accessibilityLabel="Show who can see it and its labels" onPress={() => itemTab.set("access")} />
        </View>
        <If when={!canDownload()}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Download is not available here: the page does not know its own address.</Text>
        </If>
      </View>
      <TextBlock />
      <ViewsBlock />
      <Section title="Where it is attached">
        <If when={d().attached_to.length > 0} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Not attached to a conversation, an interview or a conflict you can see.</Text>}>
          <Each of={d().attached_to} key={(a) => `${a.kind}:${a.id}`}>
            {(a) => (
              <BaseButton
                onPress={() => {
                  if (a().kind === "thread") go({ screen: "ask", branch: null, thread: a().id });
                  else if (a().kind === "conflict") go({ screen: "conflicts", branch: null });
                  else go({ screen: "interview", branch: null });
                }}
                accessibilityLabel={`Attached to ${a().kind}: ${a().label ?? "untitled"}`}
                style={{ minHeight: touchMin(36) }}
                class={`h-9 flex-row items-center gap-2 self-start rounded-(--radius-control) px-2 hover:bg-surface-2 ${FOCUS}`}
              >
                <Icon name={a().kind === "thread" ? "chat" : a().kind === "conflict" ? "scale" : "person"} tone="text-2" />
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-accent">{`${a().kind === "thread" ? "Conversation" : a().kind === "conflict" ? "Conflict" : "Interview"}: ${a().label || "untitled"}`}</Text>
              </BaseButton>
            )}
          </Each>
        </If>
      </Section>
      <Section title="What the company learned from it">
        <If when={d().knowledge.length > 0} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">No statements have been drawn from this file yet.</Text>}>
          <Each of={d().knowledge} key={(k) => k.id}>
            {(k) => (
              <View class="rounded-(--radius-control) bg-surface-2 px-3 py-2">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{k().statement}</Text>
              </View>
            )}
          </Each>
        </If>
      </Section>
    </View>
  );
}

/** One version as a row: its number, "Current", who saved it and when, its note, and what can be done with it. */
function VersionRowView(props: { row: VersionRow; editable: boolean; busy: boolean; onOpen?: (compare: boolean) => void; onRestore?: () => void }) {
  const r = () => props.row;
  return (
    <View class="gap-2 rounded-(--radius-control) border border-border bg-surface p-3" role="row" accessibilityLabel={`Version ${r().n}${r().current ? ", current" : ""}`}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{`Version ${r().n}`}</Text>
        <If when={r().current}>
          <Chip label="Current" tone="accent" icon="check" />
        </If>
      </View>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${r().author_name ?? "Someone"} · ${relative(r().at)} · ${formatSize(r().size)}`}</Text>
      <If when={r().note}>{(n) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text">{n()}</Text>}</If>
      <If when={props.onOpen}>
        {(open) => (
          <View class="flex-row flex-wrap items-center gap-1">
            <TextButton label="Open" meta disabled={props.busy} accessibilityLabel={`Open version ${r().n}`} onPress={() => open()(false)} />
            <If when={!r().current}>
              <TextButton label="Compare" meta disabled={props.busy} accessibilityLabel={`Compare version ${r().n} with the current one`} onPress={() => open()(true)} />
              <If when={props.editable && props.onRestore}>
                <TextButton label="Restore" meta tone="accent" disabled={props.busy} accessibilityLabel={`Restore version ${r().n}`} onPress={() => props.onRestore?.()} />
              </If>
            </If>
          </View>
        )}
      </If>
    </View>
  );
}

/** A document's versions, newest first: open or compare one (shown in Details, over the document), or restore it as the newest. */
function DocVersions() {
  const d = () => detail()!;
  const od = () => {
    const o = openDoc();
    return o !== null && o.id === d().id ? o : null;
  };
  // The list is asked for once per document when the tab first shows; a save or a restore reads it again by itself.
  let asked: string | null = null;
  effect(() => {
    const o = od();
    untracked(() => {
      if (o !== null && o.versions === null && asked !== o.id) {
        asked = o.id;
        void loadVersions();
      }
    });
  });
  const show = async (row: VersionRow, compare: boolean) => {
    await viewVersion(row, compare);
    if (openDoc()?.viewing) itemTab.set("details");
  };
  return (
    <Section title="Versions">
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        Each save keeps a version. Open one to read it, compare it with the current one, or restore it: restoring saves its text as the newest version, and nothing is overwritten.
      </Text>
      <If when={od()} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Loading the document…</Text>}>
        {(o) => (
          <View class="gap-2">
            <If when={o().notice}>{(n) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-ok" accessibilityLabel="Notice">{n()}</Text>}</If>
            <ErrorLine message={o().versionsError} />
            <If when={unsaved(o()) && o().editable}>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-warn">Restoring a version replaces your unsaved changes.</Text>
            </If>
            <If when={o().versions} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Loading the versions…</Text>}>
              {(rows) => (
                <View class="gap-2" role="list" accessibilityLabel="Versions">
                  <Each of={rows()} key={(r) => String(r.n)}>
                    {(r) => (
                      <VersionRowView
                        row={r()}
                        editable={o().editable}
                        busy={o().busyVersion !== null}
                        onOpen={(compare) => void show(r(), compare)}
                        onRestore={() => void restore(r().n)}
                      />
                    )}
                  </Each>
                </View>
              )}
            </If>
          </View>
        )}
      </If>
    </Section>
  );
}

/** A file that is not a document keeps the one version that was added. */
function OneVersion() {
  const d = () => detail()!;
  const row = (): VersionRow => ({ n: 1, author: d().uploader, author_name: d().mine ? "You" : d().uploader_name, at: d().uploaded_at, note: null, size: d().size, current: true });
  return (
    <Section title="Versions">
      <View class="gap-2" role="list" accessibilityLabel="Versions">
        <VersionRowView row={row()} editable={false} busy={false} />
      </View>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        This file keeps the one version that was added. Documents written here, and text files that can be edited, keep a version each time they are saved.
      </Text>
    </Section>
  );
}

function VersionsTab() {
  const d = () => detail()!;
  return (
    <If when={isDocument(d())} else={<OneVersion />}>
      <DocVersions />
    </If>
  );
}

/** Access: who can read it now and how that can change, and its sensitivity labels. */
function AccessTab() {
  const d = () => detail()!;
  const how = () =>
    canShare(d())
      ? "Share, at the top, widens who can read it. It asks before it does, and it cannot be taken back, though you can erase the file."
      : d().placement_kind === "company"
        ? "Everyone in the company can read it already, so there is no one left to share it with."
        : "You cannot share this file further.";
  return (
    <View class="gap-6">
      <Section title="Who can see it">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{d().visibility.summary}</Text>
        <If when={audienceChips(d()).length > 0}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Each of={audienceChips(d())} key={(a) => a}>
              {(a) => <Chip label={a()} icon="users" />}
            </Each>
          </View>
        </If>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{how()}</Text>
      </Section>
      <LabelsBlock />
    </View>
  );
}

const ITEM_TABS: { id: ItemTab; label: string }[] = [
  { id: "details", label: "Details" },
  { id: "versions", label: "Versions" },
  { id: "access", label: "Access" },
];

/**
 * The media preview slot of the file sheet: drawn between the header (name, badges, actions) and the tabs, in the part
 * that stays put. Nothing yet; return the player for a video here (spec 0214), for example
 * `d.mime.startsWith("video/") ? <VideoPlayer item={d} /> : null`.
 */
function filePreview(d: FileDetail): import("nsh").JSX.Element | null {
  return d.mime.startsWith("video/") ? <VideoPlayer item={d} /> : null;
}

/**
 * The frame of the open file: a pane beside the list on a wide window, the body of a sheet on a phone. The header (and
 * the preview and tabs, when given) stays put; the body scrolls, and goes back to its top when `scrollKey` changes.
 */
function DetailFrame(props: {
  title: string;
  description?: string;
  sheet: boolean;
  badges?: import("nsh").JSX.Element;
  actions?: import("nsh").JSX.Element;
  below?: import("nsh").JSX.Element;
  preview?: import("nsh").JSX.Element | null;
  tabs?: import("nsh").JSX.Element;
  scrollKey?: string;
  children: import("nsh").JSX.Element;
}) {
  let scrollRef: ScrollRef | undefined;
  effect(() => {
    props.scrollKey;
    untracked(() => scrollRef?.scrollTo({ x: 0, y: 0, animated: false }));
  });
  const header = (
    <SheetHeader
      title={props.title}
      onClose={() => backToList()}
      closeLabel="Close file"
      badges={
        props.badges ??
        (props.description ? <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{props.description}</Text> : undefined)
      }
      actions={props.actions}
      below={props.below}
      preview={props.preview}
      tabs={props.tabs}
    />
  );
  const scroll = (
    <Scroll class="flex-1" ref={(r: ScrollRef) => (scrollRef = r)} contentStyle={{ paddingBottom: props.sheet ? 40 + Math.round(safeArea().bottom) : 24 }}>
      <View class="gap-6 px-5 pb-4 pt-4">{props.children}</View>
    </Scroll>
  );
  return props.sheet ? (
    <View class="flex-1" role="region" accessibilityLabel="File">
      <View class="items-center pb-1 pt-2">
        <View class="h-1 w-9 rounded-full bg-text/25" />
      </View>
      {header}
      {scroll}
    </View>
  ) : (
    <Glass class="flex-1 overflow-hidden rounded-(--radius-card)" role="region" accessibilityLabel="File">
      <View class="pt-1">{header}</View>
      {scroll}
    </Glass>
  );
}

function ErasedDetail(props: { id: string; sheet: boolean }) {
  const done = () => erased()[props.id];
  return (
    <DetailFrame title="File erased" description={done()?.name ?? "The file is gone."} sheet={props.sheet}>
      <Card>
        <View class="flex-row items-start gap-2">
          <Icon name="check" tone="ok" size={20} />
          <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{done()?.text ?? "Erased."}</Text>
        </View>
        <View class="flex-row">
          <Button label="Back to the Vault" variant="secondary" onPress={() => backToList()} />
        </View>
      </Card>
    </DetailFrame>
  );
}

function ItemDetail(props: { sheet: boolean }) {
  const d = () => detail()!;
  return (
    <DetailFrame
      title={d().name}
      sheet={props.sheet}
      badges={<Badges />}
      actions={<Actions />}
      below={
        <>
          <EraseConfirm />
          <ShareConfirm />
          <Notice />
        </>
      }
      preview={filePreview(d())}
      tabs={<SheetTabs label="File sections" items={ITEM_TABS} value={itemTab()} onChange={(id) => itemTab.set(id as ItemTab)} />}
      scrollKey={`${d().id}:${itemTab()}`}
    >
      <If when={itemTab() === "details"}>
        <DetailsTab />
      </If>
      <If when={itemTab() === "versions"}>
        <VersionsTab />
      </If>
      <If when={itemTab() === "access"}>
        <AccessTab />
      </If>
    </DetailFrame>
  );
}

function StateDetail(props: { id: string; sheet: boolean }) {
  return (
    <DetailFrame title="File" sheet={props.sheet}>
      <If when={detailStatus() === "loading"}>
        <Skeleton rows={2} />
      </If>
      <If when={detailStatus() === "missing"}>
        <Callout tone="neutral" icon="help" title="This file was not found">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
            It may have been erased, or you may not be allowed to read it. Files you cannot read look the same as files that do not exist.
          </Text>
        </Callout>
      </If>
      <If when={detailStatus() === "error"}>
        <ErrorLine message={detailError()} />
        <View class="flex-row">
          <Button label="Try again" variant="secondary" small icon="retry" onPress={() => void loadDetail(props.id)} />
        </View>
      </If>
    </DetailFrame>
  );
}

/** The open file: what the address names, in the pane or sheet it is shown in. */
function Detail(props: { id: string; sheet: boolean }) {
  // Escape closes the pane (a sheet closes itself); a text field or an open menu keeps its own Escape.
  if (!props.sheet) {
    try {
      cleanup(keymap.bind("escape", () => backToList(), { scope: "app" }));
    } catch (_) {
      // the key is taken by the person's own keys
    }
  }
  return (
    <If when={erased()[props.id]} else={<If when={detail()} else={<StateDetail id={props.id} sheet={props.sheet} />}><ItemDetail sheet={props.sheet} /></If>}>
      <ErasedDetail id={props.id} sheet={props.sheet} />
    </If>
  );
}

/** Wide window: the list stays loaded on the left, the open file on the right, a handle between them. */
function Panes() {
  useRowKeys();
  // The room the two share: the window less the sidebar and the gutters.
  const room = () => windowSize().width - (collapsed() ? LAYOUT.rail : LAYOUT.sidebar) - 40;
  /** What the person dragged the list to; until then about 40%. */
  const dragged = signal<number | null>(null);
  const listSize = () => Math.min(Math.max(dragged() ?? Math.round(room() * 0.4), LIST_MIN), Math.max(LIST_MIN, room() - DETAIL_MIN));
  return (
    <ResizablePanelGroup
      axis="horizontal"
      class="flex-1"
      handleClass="w-[3px] rounded-full bg-transparent group-hover:bg-accent/50 group-active:bg-accent"
      handleAccessibilityLabel="Resize the list and the file"
    >
      <ResizablePanel
        size={open() !== null ? listSize() : undefined}
        minSize={open() !== null ? LIST_MIN : undefined}
        maxSize={open() !== null ? Math.max(LIST_MIN, room() - DETAIL_MIN) : undefined}
        onResize={({ size }) => dragged.set(Math.round(size))}
        class="min-w-0"
      >
        <List />
      </ResizablePanel>
      <ResizablePanel visible={open() !== null} minSize={DETAIL_MIN} class="min-w-0">
        <View class="flex-1 pb-2 pl-2">
          <If when={open()}>{(id) => <Detail id={id()} sheet={false} />}</If>
        </View>
      </ResizablePanel>
    </ResizablePanelGroup>
  );
}
const LIST_MIN = 300;
const DETAIL_MIN = 380;

/** A phone, or a window too narrow for two panes: the list, and the open file as a sheet over it. The list is not unmounted, so its scroll position and filters are as they were. */
function Stacked() {
  return (
    <>
      <List />
      <Sheet
        open={open() !== null && !twoPane()}
        side="bottom"
        closeOnSwipe
        onOpenChange={(e) => {
          if (!e.open && open() !== null) backToList();
        }}
        popupClass={`h-[90%] w-full rounded-t-(--radius-card) ${material("strong")}`}
        backdropClass="bg-text/30"
      >
        <If when={open()}>{(id) => <Detail id={id()} sheet />}</If>
      </Sheet>
    </>
  );
}

/** The Files screen: the list; with a file open (`/vault/<id>`), the list and the file side by side, or the file as a sheet on a phone. */
export function Vault() {
  // The list is up whenever the screen is: it asks once for what the address says. Opening or closing a file does not ask again.
  effect(() => {
    untracked(enterList);
  });
  // The address says which file (or none) is open; this loads what it names.
  effect(() => {
    const id = open();
    untracked(() => {
      if (id === null) closeItem();
      else void loadDetail(id);
    });
  });
  // A document (written in the app, or an editable text file) opens in the document view when its detail arrives; a
  // quiet reload of the same file (after a save) leaves it as it is.
  effect(() => {
    const d = detail();
    untracked(() => {
      if (d === null || !isDocument(d)) {
        if (openDoc() !== null) closeDoc();
      } else if (openDoc()?.id !== d.id) void loadDoc(d);
    });
  });
  // The address can move while the list is up (a link, the back button, the sidebar): the filters follow
  // it. The router sets the address after the signal that moves the screen, so look once that is done.
  effect(() => {
    location();
    untracked(() => setTimeout(followAddress, 0));
  });
  return (
    <If when={twoPane()} else={<Stacked />}>
      <Panes />
    </If>
  );
}
