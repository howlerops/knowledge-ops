import { Notified } from "../ui/Toast";
import { Segmented } from "../ui/Tabs";
import { lessTransparency, look, setLessTransparency, setLook } from "../ui/looks";
import type { Look } from "../ui/looks";
import { signal, Text, View } from "nsh";
import { Button as BaseButton, Switch, Toggle } from "nsh/base";
import type { CustomFrom, CustomItemRow, CustomKind } from "../api";
import { COMMANDS, chordLabel } from "../state/commands";
import { DEFAULTS, effective, effectiveError, effectiveLoading, keyIssues, loadEffective, prefs, themeError, keys as keysInForce } from "../state/custom";
import {
  actionError,
  closeEditor,
  deleteAsk,
  dirty,
  draft,
  items,
  itemsError,
  itemsStatus,
  KINDS,
  kind,
  loadItems,
  newItem,
  notice,
  openItem,
  parseError,
  refusal,
  reloadLatest,
  remove,
  revert,
  save,
  saving,
  setKey,
  setLayoutText,
  setMandatory,
  setName,
  setTeamItem,
  setToken,
  share,
  stale,
  teamName,
  BUILT_IN_LAYOUT,
  layoutPreviewOn,
  previewLayout,
  EXAMPLE_LAYOUT,
} from "../state/customise";
import { me, can } from "../state/session";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Callout, Card, Chip, Empty, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { Page } from "../ui/Page";
import { TC, TT } from "../ui/motion";

// ---------------------------------------------------------------------------------------
// Small pieces

const SETTING_ROWS: {
  key: keyof typeof DEFAULTS;
  label: string;
  options?: { id: string; label: string }[];
  bool?: string;
}[] = [
  {
    key: "theme_mode",
    label: "Colour mode",
    options: [
      { id: "system", label: "Match my system" },
      { id: "light", label: "Light" },
      { id: "dark", label: "Dark" },
    ],
  },
  {
    key: "density",
    label: "Density",
    options: [
      { id: "comfortable", label: "Comfortable" },
      { id: "compact", label: "Compact" },
    ],
  },
  {
    key: "text_size",
    label: "Text size",
    options: [
      { id: "small", label: "Small" },
      { id: "medium", label: "Medium" },
      { id: "large", label: "Large" },
    ],
  },
  { key: "ui_scale_percent", label: "Scale" },
  { key: "sidebar_collapsed", label: "Sidebar", bool: "Start collapsed to icons" },
  { key: "reduce_motion", label: "Reduce motion", bool: "Turn off fades, slides and pulses" },
  { key: "send_on_enter", label: "Enter sends", bool: "Enter sends a question; Shift+Enter starts a new line" },
  {
    key: "start_screen",
    label: "Start screen",
    options: [
      { id: "ask", label: "Ask" },
      { id: "interview", label: "Interviews" },
      { id: "vault", label: "Vault" },
      { id: "questions", label: "Open questions" },
      { id: "conflicts", label: "Conflicts" },
      { id: "ontology", label: "Ontology" },
      { id: "ledger", label: "Ledger" },
      { id: "memory", label: "Memory" },
    ],
  },
];

const COLOUR_TOKENS = ["bg", "surface", "surface-2", "border", "text", "text-2", "accent", "accent-soft", "on-accent", "warn", "warn-soft", "danger", "danger-soft", "ok", "background", "foreground"];
const SHAPE_TOKENS: { id: string; label: string; hint: string }[] = [
  { id: "radius", label: "Radius", hint: "e.g. 8px" },
  { id: "radius-control", label: "Radius of controls", hint: "e.g. 8px" },
  { id: "radius-card", label: "Radius of cards", hint: "e.g. 12px" },
  { id: "radius-bubble", label: "Radius of bubbles", hint: "e.g. 16px" },
  { id: "radius-composer", label: "Radius of the composer", hint: "e.g. 18px" },
  { id: "font-sans", label: "Font", hint: "system-ui, 'Segoe UI', sans-serif" },
  { id: "font-mono", label: "Monospace font", hint: "ui-monospace, Menlo, monospace" },
];

/** Where a part came from, in words: mandatory organisation, mine, a team, the organisation, built-in. */
export function sourceLabel(f: CustomFrom): string {
  switch (f.source) {
    case "org_mandatory":
      return "Organisation (required)";
    case "personal":
      return "Mine";
    case "team":
      return `Team ${f.scope ? teamName(f.scope) : ""}`.trim();
    case "org":
      return "Organisation default";
    default:
      return "Built-in";
  }
}

function SourceChip(props: { from: CustomFrom }) {
  const tone = () => (props.from.source === "org_mandatory" ? "warn" : props.from.source === "personal" ? "accent" : "neutral");
  return (
    <Chip
      label={props.from.name && props.from.source !== "default" ? `${sourceLabel(props.from)}: ${props.from.name}` : sourceLabel(props.from)}
      icon={props.from.source === "org_mandatory" ? "lock" : undefined}
      tone={tone()}
    />
  );
}

function Heading(props: { title: string; hint?: string }) {
  return (
    <View class="gap-1 px-1">
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
        {props.title}
      </Text>
      <If when={props.hint}>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{props.hint ?? ""}</Text>
      </If>
    </View>
  );
}

/** A row of pills where one is chosen. */
function Pills(props: { label: string; options: { id: string; label: string }[]; value: string | undefined; onPick: (id: string) => void }) {
  return (
    <View class="flex-row flex-wrap gap-2" role="group" accessibilityLabel={props.label}>
      <Each of={props.options} key={(o) => o.id}>
        {(o) => (
          <Toggle
            pressed={props.value === o().id}
            onChange={() => props.onPick(o().id)}
            accessibilityLabel={`${props.label}: ${o().label}`}
            class={`h-(--control-h-sm) flex-row items-center rounded-full border px-3 ${TC()} hover:bg-surface-2 ${FOCUS} ${
              props.value === o().id ? "border-accent bg-accent-soft" : "border-border"
            }`}
          >
            <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${props.value === o().id ? "font-medium text-accent" : "text-text-2"}`}>{o().label}</Text>
          </Toggle>
        )}
      </Each>
    </View>
  );
}

function SwitchControl(props: { checked: boolean; onChange: (on: boolean) => void; label: string; disabled?: boolean }) {
  return (
    <Switch
      checked={props.checked}
      disabled={props.disabled}
      onChange={({ checked }) => props.onChange(checked)}
      accessibilityLabel={props.label}
      class={`rounded-full ${FOCUS} ${props.disabled ? "opacity-60" : ""}`}
      trackClass={`h-6 w-10 justify-center rounded-full border border-border bg-surface-2 ${TC()} checked:border-accent checked:bg-accent`}
      thumbClass={`ml-0.5 h-5 w-5 rounded-full bg-text-2 ${TT()} checked:translate-x-4 checked:bg-on-accent`}
    />
  );
}

/** A line under a field: the server's refusal when it names this path. */
function RefusalAt(props: { path: string }) {
  return (
    <If when={refusal()?.path === props.path ? refusal() : null}>
      {(r) => (
        <View role="alert" class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="alert" tone="danger" />
          </View>
          <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-danger">{`${r().path}: ${r().reason}`}</Text>
        </View>
      )}
    </If>
  );
}

// ---------------------------------------------------------------------------------------
// What is wrong, and what is in effect

function Problems() {
  const skipped = () => effective()?.skipped ?? [];
  return (
    <>
      <If when={effectiveError()}>
        {(e) => (
          <Callout tone="warn" icon="alert" title="Your customisations could not be read just now">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
              {`${e()}. The app keeps working with the last good values${effective() === null ? " (the shipped ones)" : ""}.`}
            </Text>
            <View class="pt-1">
              <TextButton label="Try again" icon="retry" onPress={() => void loadEffective()} />
            </View>
          </Callout>
        )}
      </If>
      <If when={skipped().length > 0}>
        <Callout tone="warn" icon="alert" title={`${skipped().length} ${skipped().length === 1 ? "item is" : "items are"} not applied`}>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
            The server left these out because they no longer pass its checks. Everything else still applies.
          </Text>
          <Each of={skipped()} key={(s) => `${s.id}:${s.version}`}>
            {(s) => (
              <View class="gap-0.5 pt-2" role="group" accessibilityLabel={`Not applied: ${s().name}`}>
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{`${s().name} (${s().kind}, ${s().scope === "personal" ? "mine" : s().scope === "org" ? "organisation" : teamName(s().scope)})`}</Text>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${s().path}: ${s().reason}`}</Text>
              </View>
            )}
          </Each>
        </Callout>
      </If>
      <If when={themeError()}>
        {(e) => (
          <Callout tone="warn" icon="alert" title="This theme could not be shown">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{`${e()}. The theme that was showing stays.`}</Text>
          </Callout>
        )}
      </If>
      <If when={keyIssues().length > 0}>
        <Callout tone="warn" icon="alert" title="Some keys do not work">
          <Each of={keyIssues()} key={(t, i) => `${i}:${t}`}>
            {(t) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>}
          </Each>
        </Callout>
      </If>
    </>
  );
}

function valueText(key: keyof typeof DEFAULTS, v: unknown): string {
  const row = SETTING_ROWS.find((r) => r.key === key);
  if (key === "sidebar_collapsed") return v === true ? "Collapsed to icons" : "Open";
  if (key === "send_on_enter") return v === true ? "Enter sends" : "Enter starts a new line";
  if (typeof v === "boolean") return v ? "On" : "Off";
  if (key === "ui_scale_percent") return `${String(v)}%`;
  return row?.options?.find((o) => o.id === v)?.label ?? String(v);
}

function InEffect() {
  const part = () => effective();
  return (
    <Card>
      <View class="gap-1">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">In effect now</Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
          Mandatory organisation items first, then mine, then team items I turned on, then organisation defaults, then built-in.
        </Text>
      </View>
      <If when={kind() === "settings"}>
        <View class="gap-3" role="list" accessibilityLabel="Settings in effect">
          <Each of={SETTING_ROWS} key={(r) => r.key}>
            {(r) => (
              <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1" role="group">
                <Text class="w-36 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{r().label}</Text>
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{valueText(r().key, prefsValue(r().key))}</Text>
                <SourceChip from={part()?.settings.from[r().key] ?? { source: "default" }} />
              </View>
            )}
          </Each>
        </View>
      </If>
      <If when={kind() === "keys"}>
        <View class="gap-3" role="list" accessibilityLabel="Keys in effect">
          <Each of={COMMANDS} key={(c) => c.id}>
            {(c) => (
              <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1" role="group">
                <Text class="w-48 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{c().label}</Text>
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">
                  {typeof keysInForce()[c().id] === "string" ? chordLabel(keysInForce()[c().id] as string) : "Not bound"}
                </Text>
                <SourceChip from={part()?.keys.from[c().id] ?? { source: "default" }} />
              </View>
            )}
          </Each>
        </View>
      </If>
      <If when={kind() === "theme"}>
        <Tokens />
      </If>
      <If when={kind() === "layout"}>
        <View class="flex-row flex-wrap items-center gap-3">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
            {part()?.layout.value ? "Your layout arranges the shell." : "The shell is arranged the built-in way."}
          </Text>
          <SourceChip from={part()?.layout.from ?? { source: "default" }} />
        </View>
      </If>
      <If when={effectiveLoading() && part() === null}>
        <Skeleton rows={1} />
      </If>
    </Card>
  );
}

function prefsValue(key: keyof typeof DEFAULTS): unknown {
  // What is in force without a draft: the committed values.
  const v = (effective()?.settings.value ?? {}) as Record<string, unknown>;
  return v[key] ?? DEFAULTS[key];
}

function Tokens() {
  const rows = () => Object.entries(effective()?.theme.from ?? {}).sort(([a], [b]) => a.localeCompare(b));
  const value = (k: string): string => {
    const [g, t] = k.split(".");
    const doc = (effective()?.theme.value ?? {}) as Record<string, Record<string, string> | undefined>;
    return doc[g]?.[t] ?? "";
  };
  return (
    <If when={rows().length > 0} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">The built-in theme is showing.</Text>}>
      <View class="gap-3" role="list" accessibilityLabel="Theme tokens in effect">
        <Each of={rows()} key={(r) => r[0]}>
          {(r) => (
            <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1" role="group">
              <Text class="w-48 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{r()[0].replace(".", " ")}</Text>
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{value(r()[0])}</Text>
              <SourceChip from={r()[1]} />
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

// ---------------------------------------------------------------------------------------
// The forms

function SettingsForm() {
  const d = () => draft();
  const set = (key: string) => (d()?.content as Record<string, unknown> | undefined)?.[key];
  return (
    <View class="gap-5">
      <Each of={SETTING_ROWS} key={(r) => r.key}>
        {(r) => (
          <View class="gap-2" role="group" accessibilityLabel={`Setting ${r().label}`}>
            <View class="flex-row items-center gap-2">
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{r().label}</Text>
              <If when={set(r().key) !== undefined}>
                <TextButton label="Clear" meta accessibilityLabel={`Clear ${r().label}`} onPress={() => setKey(r().key, undefined)} />
              </If>
              <If when={set(r().key) === undefined}>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Not set here</Text>
              </If>
            </View>
            <If when={r().options}>
              {(o) => (
                <Pills
                  label={r().label}
                  options={o()}
                  value={(set(r().key) as string | undefined) ?? (prefs() as unknown as Record<string, string>)[r().key]}
                  onPick={(id) => setKey(r().key, id)}
                />
              )}
            </If>
            <If when={r().bool}>
              {(text) => (
                <View class="flex-row items-center gap-3">
                  <SwitchControl
                    checked={((set(r().key) as boolean | undefined) ?? (prefs() as unknown as Record<string, boolean>)[r().key]) === true}
                    onChange={(on) => setKey(r().key, on)}
                    label={r().label}
                  />
                  <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{text()}</Text>
                </View>
              )}
            </If>
            <If when={r().key === "ui_scale_percent"}>
              <View class="flex-row items-center gap-2">
                <Field
                  label="Scale in percent"
                  hideLabel
                  value={set("ui_scale_percent") === undefined ? "" : String(set("ui_scale_percent"))}
                  placeholder={`${(prefs() as { ui_scale_percent: number }).ui_scale_percent} (80 to 150)`}
                  onChange={(v) => {
                    const n = Number(v.trim());
                    if (v.trim() === "") setKey("ui_scale_percent", undefined);
                    else setKey("ui_scale_percent", Number.isFinite(n) ? Math.round(n) : v);
                  }}
                />
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">%</Text>
              </View>
            </If>
            <RefusalAt path={`/content/${r().key}`} />
          </View>
        )}
      </Each>
    </View>
  );
}

function KeysForm() {
  const value = (id: string) => (draft()?.content as Record<string, unknown> | undefined)?.[id];
  return (
    <View class="gap-5">
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        {"A chord is modifiers and a key joined by +, for example mod+k, ctrl+shift+p, alt+enter, f5 or /. mod is Command on a Mac and Control elsewhere. Unbind takes a chord away; Clear leaves the command as it is."}
      </Text>
      <Each of={COMMANDS} key={(c) => c.id}>
        {(c) => (
          <View class="gap-2" role="group" accessibilityLabel={`Key for ${c().label}`}>
            <View class="flex-row items-center gap-2">
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{c().label}</Text>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{c().id}</Text>
            </View>
            <View class="flex-row flex-wrap items-center gap-2">
              <View class="min-w-40 flex-1">
                <Field
                  label={`Chord for ${c().label}`}
                  hideLabel
                  value={typeof value(c().id) === "string" ? (value(c().id) as string) : ""}
                  disabled={value(c().id) === null}
                  placeholder={
                    value(c().id) === null
                      ? "Unbound"
                      : typeof keysInForce()[c().id] === "string"
                        ? `Now ${keysInForce()[c().id] as string}`
                        : "Not bound"
                  }
                  onChange={(v) => setKey(c().id, v.trim() === "" ? undefined : v.trim())}
                />
              </View>
              <TextButton label="Unbind" meta accessibilityLabel={`Unbind ${c().label}`} onPress={() => setKey(c().id, null)} disabled={value(c().id) === null} />
              <TextButton label="Clear" meta accessibilityLabel={`Clear ${c().label}`} onPress={() => setKey(c().id, undefined)} disabled={value(c().id) === undefined} />
            </View>
            <RefusalAt path={`/content/${c().id}`} />
          </View>
        )}
      </Each>
    </View>
  );
}

const isHex = (v: string) => /^#([0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/.test(v);

function ThemeForm() {
  const mode = signalMode;
  const group = () => (mode() === "light" ? "light" : "dark");
  const doc = () => (draft()?.content ?? {}) as Record<string, Record<string, string> | undefined>;
  return (
    <View class="gap-5">
      <Pills
        label="Editing colours for"
        options={[
          { id: "light", label: "Light" },
          { id: "dark", label: "Dark" },
        ]}
        value={mode()}
        onPick={(id) => mode.set(id as "light" | "dark")}
      />
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        Colours are hex values such as #3B4CCA. A token you leave empty keeps its built-in colour. The change shows as you type.
      </Text>
      <Each of={COLOUR_TOKENS} key={(t) => `${group()}:${t}`}>
        {(t) => {
          const v = () => doc()[group()]?.[t()] ?? "";
          return (
            <View class="gap-1" role="group" accessibilityLabel={`${group()} ${t()}`}>
              <View class="flex-row items-center gap-3">
                <View
                  class="h-8 w-8 rounded-(--radius-control) border border-border"
                  style={{ backgroundColor: isHex(v()) ? v() : "transparent" }}
                  accessibilityElementsHidden
                />
                <Text class="w-28 text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>
                <View class="flex-1">
                  <Field
                    label={`${group() === "light" ? "Light" : "Dark"} ${t()}`}
                    hideLabel
                    value={v()}
                    placeholder="built-in"
                    onChange={(x) => setToken(group(), t(), x.trim())}
                  />
                </View>
              </View>
              <RefusalAt path={`/content/${group()}/${t()}`} />
            </View>
          );
        }}
      </Each>
      <View class="gap-1 pt-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Shape and type</Text>
      </View>
      <Each of={SHAPE_TOKENS} key={(t) => t.id}>
        {(t) => (
          <View class="gap-1" role="group" accessibilityLabel={`Theme ${t().label}`}>
            <Field
              label={t().label}
              value={doc().theme?.[t().id] ?? ""}
              placeholder={t().hint}
              onChange={(x) => setToken("theme", t().id, x.trim())}
            />
            <RefusalAt path={`/content/theme/${t().id}`} />
          </View>
        )}
      </Each>
    </View>
  );
}

const signalMode = signal<"light" | "dark">("light");

function LayoutForm() {
  return (
    <View class="gap-3">
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        {"A layout is a tree. Preview shows it in the app until you stop or save; each change you type stops the preview, because arranging the shell rebuilds this screen. Each node has an id (a screen: ask, interview, vault, questions, conflicts, ontology, ledger, memory, settings; or a panel: topbar, sidebar, main, thread, composer, evidence), used once. Optional: size (points), grow (share of the free space, 0 to 12) and direction (row or column). Screens are leaves; panels can hold children. The sidebar and the top bar keep their own size unless you give one."}
      </Text>
      <Field
        label="Layout JSON"
        value={draft()?.text ?? ""}
        multiline
        tall
        onChange={(v) => setLayoutText(v)}
      />
      <If when={parseError()}>
        {(e) => (
          <View role="alert" class="flex-row items-start gap-2">
            <View class="pt-0.5">
              <Icon name="alert" tone="danger" />
            </View>
            <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-danger">{`${e()} Nothing is previewed until it is valid.`}</Text>
          </View>
        )}
      </If>
      <RefusalAt path="/content" />
      <If when={refusal() && refusal()!.path.startsWith("/content") && refusal()!.path !== "/content"}>
        <View role="alert" class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="alert" tone="danger" />
          </View>
          <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-danger" accessibilityLabel="Layout refusal">
            {`At ${refusal()!.path}: ${refusal()!.reason}`}
          </Text>
        </View>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Button label={layoutPreviewOn() ? "Stop previewing" : "Preview this layout"} variant="secondary" small onPress={() => previewLayout(!layoutPreviewOn())} />
        <TextButton label="Insert an example" icon="plus" onPress={() => setLayoutText(JSON.stringify(EXAMPLE_LAYOUT, null, 2))} />
        <TextButton label="Insert the built-in arrangement" onPress={() => setLayoutText(JSON.stringify(BUILT_IN_LAYOUT, null, 2))} />
      </View>
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// The editor

function Editor() {
  const d = () => draft();
  const where = () => (d()?.scope === "org" ? "organisation" : "mine");
  return (
    <If when={d()}>
      {(dd) => (
        <Card class="border-accent" >
          <View role="group" accessibilityLabel="Editor" class="gap-4">
            <View class="flex-row flex-wrap items-center gap-2">
              <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
                {`${dd().isNew ? "New" : "Edit"} ${dd().kind} (${where()})`}
              </Text>
              <If when={dd().version !== null}>
                <Chip label={`Version ${dd().version}`} />
              </If>
            </View>
            <Callout tone="neutral" icon="spark" title="Previewing your changes">
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
                What you change here shows in the app now. Nothing is saved until you press Save, and Revert puts back the last saved copy.
              </Text>
            </Callout>
            <View class="gap-1">
              <Field label="Name" value={dd().name} onChange={(v) => setName(v)} placeholder="For example Quiet and large" />
              <RefusalAt path="/name" />
            </View>
            <If when={dd().scope === "org"}>
              <View class="flex-row items-center gap-3">
                <SwitchControl checked={dd().mandatory} onChange={(on) => setMandatory(on)} label="Mandatory" />
                <View class="flex-1">
                  <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Mandatory</Text>
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Everyone must use it. Members cannot turn it off, and it wins over their own choices.</Text>
                </View>
              </View>
            </If>
            <If when={dd().kind === "settings"}>
              <SettingsForm />
            </If>
            <If when={dd().kind === "keys"}>
              <KeysForm />
            </If>
            <If when={dd().kind === "theme"}>
              <ThemeForm />
            </If>
            <If when={dd().kind === "layout"}>
              <LayoutForm />
            </If>
            <If when={refusal() && (refusal()!.path === "" || refusal()!.path === "/")}>
              <ErrorLine message={refusal()?.reason ?? null} />
            </If>
            <If when={stale() !== null}>
              <Callout tone="warn" icon="alert" title="This item changed somewhere else">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
                  {`The saved copy is now version ${stale()}. Your edits were not saved.`}
                </Text>
                <View class="pt-1">
                  <TextButton label="Discard mine and load the latest" onPress={() => void reloadLatest()} />
                </View>
              </Callout>
            </If>
            <ErrorLine message={actionError()} />
            <Notified text={notice()} />
            <View class="flex-row flex-wrap items-center gap-2">
              <Button label="Save" busy={saving()} disabled={parseError() !== null} onPress={() => void save()} />
              <Button label={dd().isNew ? "Discard" : "Revert to last saved"} variant="secondary" disabled={!dd().isNew && !dirty(dd())} onPress={revert} />
              <TextButton label="Close" onPress={closeEditor} />
            </View>
            <If when={!dd().isNew && dd().scope === "personal"}>
              <ShareRow id={dd().id} />
            </If>
          </View>
        </Card>
      )}
    </If>
  );
}

function ShareRow(props: { id: string }) {
  const teams = () => me()?.teams ?? [];
  return (
    <View class="gap-2 border-t border-border pt-4" role="group" accessibilityLabel="Share with a team">
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Share with a team</Text>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
        The team gets a copy of this saved version. Each member sees who wrote it and chooses whether to turn it on. Save first to share your latest edits.
      </Text>
      <If when={teams().length > 0} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">You are not in a team yet.</Text>}>
        <View class="flex-row flex-wrap gap-2">
          <Each of={teams()} key={(t) => t.id}>
            {(t) => <Button label={`Share with ${t().name}`} variant="secondary" small onPress={() => void share(props.id, t().id)} />}
          </Each>
        </View>
      </If>
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// Lists: mine, my teams', the organisation's

function RemoveButton(props: { row: CustomItemRow }) {
  return (
    <If
      when={deleteAsk() === props.row.id}
      else={<TextButton label="Delete" meta icon="trash" accessibilityLabel={`Delete ${props.row.name}`} onPress={() => deleteAsk.set(props.row.id)} />}
    >
      <View class="flex-row items-center gap-1">
        <Button label="Delete" small variant="secondary" accessibilityLabel={`Confirm delete ${props.row.name}`} onPress={() => void remove(props.row.id)} />
        <TextButton label="Keep" meta accessibilityLabel={`Keep ${props.row.name}`} onPress={() => deleteAsk.set(null)} />
      </View>
    </If>
  );
}

function Mine() {
  const rows = () => items().filter((i) => i.scope === "personal" && i.kind === kind());
  return (
    <View class="gap-3">
      <Heading title="Mine" hint="Only you can see these. They win over team and organisation defaults." />
      <If when={rows().length === 0}>
        <Text class="px-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{`You have no ${kind()} yet.`}</Text>
      </If>
      <Each of={rows()} key={(r) => r.id}>
        {(r) => (
          <View class="flex-row flex-wrap items-center gap-3 rounded-(--radius-card) border border-border bg-surface px-4 py-3" role="group" accessibilityLabel={`My ${kind()}: ${r().name}`}>
            <View class="min-w-40 flex-1 gap-0.5">
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{r().name}</Text>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`Version ${r().version}`}</Text>
            </View>
            <Button label="Edit" small variant="secondary" accessibilityLabel={`Edit ${r().name}`} onPress={() => void openItem(r().id)} />
            <RemoveButton row={r()} />
          </View>
        )}
      </Each>
      <View class="flex-row">
        <Button label={`New ${kind()}`} icon="plus" variant="secondary" small onPress={() => newItem(kind(), "personal")} />
      </View>
    </View>
  );
}

function TeamItems() {
  const rows = () => items().filter((i) => i.scope.startsWith("team:") && i.kind === kind());
  const mine = (r: CustomItemRow) => r.author !== null && r.author === me()?.person;
  return (
    <If when={rows().length > 0}>
      <View class="gap-3">
        <Heading title="Shared with my teams" hint="Off until you turn one on. A team item sits below mine and above the organisation's defaults." />
        <Each of={rows()} key={(r) => r.id}>
          {(r) => (
            <View class="flex-row flex-wrap items-center gap-3 rounded-(--radius-card) border border-border bg-surface px-4 py-3" role="group" accessibilityLabel={`Team ${kind()}: ${r().name}`}>
              <View class="min-w-40 flex-1 gap-0.5">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{r().name}</Text>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${teamName(r().scope)} · version ${r().version}${mine(r()) ? " · shared by me" : ""}`}</Text>
              </View>
              <SwitchControl checked={r().enabled === true} onChange={(on) => void setTeamItem(r().id, on)} label={`Use ${r().name} from ${teamName(r().scope)}`} />
              <If when={mine(r()) || can("admin")}>
                <RemoveButton row={r()} />
              </If>
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

function OrgItems() {
  const rows = () => items().filter((i) => i.scope === "org" && i.kind === kind());
  const admin = () => can("admin");
  return (
    <If when={rows().length > 0 || admin()}>
      <View class="gap-3">
        <Heading
          title="Organisation"
          hint={admin() ? "Defaults for everyone. Mark one mandatory to make it apply to all members, who cannot turn it off." : "Set by your organisation's admins."}
        />
        <Each of={rows()} key={(r) => r.id}>
          {(r) => (
            <View class="flex-row flex-wrap items-center gap-3 rounded-(--radius-card) border border-border bg-surface px-4 py-3" role="group" accessibilityLabel={`Organisation ${kind()}: ${r().name}`}>
              <View class="min-w-40 flex-1 gap-1">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{r().name}</Text>
                <View class="flex-row flex-wrap items-center gap-2">
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`Version ${r().version}`}</Text>
                  <If when={r().mandatory}>
                    <Chip label="Required by your organisation" icon="lock" tone="warn" />
                  </If>
                  <If when={!r().mandatory}>
                    <Chip label="Default" />
                  </If>
                </View>
              </View>
              <If when={r().mandatory && !admin()}>
                <SwitchControl checked disabled label={`${r().name} is required by your organisation`} onChange={() => undefined} />
              </If>
              <If when={admin()}>
                <Button label="Edit" small variant="secondary" accessibilityLabel={`Edit ${r().name}`} onPress={() => void openItem(r().id)} />
                <RemoveButton row={r()} />
              </If>
            </View>
          )}
        </Each>
        <If when={admin()}>
          <View class="flex-row">
            <Button label={`New organisation ${kind()}`} icon="plus" variant="secondary" small onPress={() => newItem(kind(), "org")} />
          </View>
        </If>
      </View>
    </If>
  );
}

function KindTabs() {
  return (
    <Segmented
      label="Kind of customisation"
      items={KINDS.map((k) => ({ id: k.id, label: k.title }))}
      value={kind()}
      onChange={(id) => {
        closeEditor();
        kind.set(id as typeof KINDS[number]["id"]);
      }}
    />
  );
}

/**
 * The look and the material, on this device (nsh `Storage`; the server's settings have no key for them).
 * Glass is the default; Classic is the flat theme of spec 0031. Less transparency makes the material opaque
 * (it also follows the system's own setting where the runtime reports it).
 */
function Appearance() {
  return (
    <Card>
      <View class="gap-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          Look on this device
        </Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
          Kept on this device only. Your colours, shapes and keys below apply to either look.
        </Text>
      </View>
      <Segmented
        label="Look"
        items={[
          { id: "glass", label: "Glass" },
          { id: "classic", label: "Classic" },
        ]}
        value={look()}
        onChange={(id) => setLook(id as Look)}
      />
      <View class="flex-row items-center gap-3">
        <SwitchControl checked={lessTransparency()} onChange={setLessTransparency} label="Less transparency" />
        <View class="flex-1">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Less transparency</Text>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Bars, menus and sheets are opaque instead of frosted.</Text>
        </View>
      </View>
    </Card>
  );
}

export function Customise() {
  void loadItems();
  void loadEffective();
  const hint = () => KINDS.find((k) => k.id === kind())?.hint ?? "";
  return (
    <Page
      eyebrow="Settings"
      title="Customise"
      description="Change how the app looks and behaves for you. Share what you make with a team, and see what your organisation sets."
    >
      <Appearance />
      <Problems />
      <KindTabs />
      <Text class="px-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{hint()}</Text>
      <InEffect />
      <If when={itemsStatus() === "loading" && items().length === 0}>
        <Skeleton rows={2} />
      </If>
      <ErrorLine message={itemsError()} />
      <If when={itemsStatus() !== "error"}>
        <Editor />
        <If when={draft() === null}>
          <ErrorLine message={actionError()} />
          <Notified text={notice()} />
        </If>
        <Mine />
        <TeamItems />
        <OrgItems />
      </If>
      <If when={itemsStatus() === "error"}>
        <Empty icon="alert" title="Your customisations could not be listed">
          <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">The app keeps using what was last applied.</Text>
          <View class="mt-4">
            <Button label="Try again" variant="secondary" onPress={() => void loadItems()} />
          </View>
        </Empty>
      </If>
    </Page>
  );
}
