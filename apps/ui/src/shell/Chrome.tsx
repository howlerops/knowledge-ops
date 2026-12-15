import { effect, keymap, Scroll, Text, untracked, View, windowSize } from "nsh";
import { Button as BaseButton, Menu, MenuItem, Sheet } from "nsh/base";
import { FOCUS, IconButton } from "../ui/Button";
import { Glass, material } from "../ui/Glass";
import { goldAccent, solidMaterial } from "../ui/looks";
import { Avatar } from "../ui/Avatar";
import { Icon } from "../ui/Icon";
import type { IconName } from "../ui/Icon";
import { reduced, TC } from "../ui/motion";
import { LAYOUT } from "../ui/tokens";
import { crumbs, screenLabel } from "../state/crumbs";
import { startNewQuestion } from "../state/commands";
import { devUnread, hasDevAccess, openPanel } from "../state/dev";
import { openPalette } from "../state/palette";
import { go, location, SCREENS } from "../state/router";
import { can, forbids, signOut } from "../state/session";
import { collapsed, drawerOpen, largeTitle, narrow, openCount, restricted, tabBarBottom, titleScroll } from "../state/shell";
import { activeId, activeThread, goAsk, threads } from "../state/thread";
import { kindLabel, rowTitle } from "../state/forks";
import { answering, anyNewAnswer, installRuns, newAnswer, recentLabel, workingRows } from "../state/runs";
import type { Me, ThreadSummary } from "../api";
import { safeArea } from "nsh";

type ScreenId = (typeof SCREENS)[number]["id"];

const screen = () => location().screen;

function open(id: ScreenId): void {
  if (id === "ask") goAsk();
  else go({ screen: id, branch: null });
  drawerOpen.set(false);
}

/** The pill of a count: amber in Glass and Classic, the filled gold of Iron Rain (spec 0210), whose warnings are orange-red. */
const badgeFill = () => (goldAccent() ? "bg-accent-fill" : "bg-warn-soft");
const badgeText = () => (goldAccent() ? "text-on-accent" : "text-warn");

/** The count of open conflicts, as the small pill on a nav row or a tab. */
function Count(props: { n: number }) {
  return (
    <View class={`h-5 min-w-5 items-center justify-center rounded-full ${badgeFill()} px-1.5`}>
      <Text class={`text-(length:--fs-meta) leading-(--lh-meta) font-medium ${badgeText()}`} style={{ fontVariant: ["tabular-nums"] }}>
        {props.n > 99 ? "99+" : String(props.n)}
      </Text>
    </View>
  );
}

/** One sidebar row: icon and label in a capsule, filled with the accent when it is the open screen. */
function NavRow(props: { id: ScreenId; label: string; icon: IconName; rail: boolean }) {
  const active = () => screen() === props.id;
  // `/v1/me` says what the person can do; a 403 on the screen itself also marks it.
  const locked = () => restricted()[props.id] === true || (props.id === "ledger" && forbids("merge"));
  const count = () => (props.id === "conflicts" ? openCount() : 0);
  return (
    <BaseButton
      onPress={() => open(props.id)}
      selected={active()}
      accessibilityLabel={props.label}
      accessibilityDescription={locked() ? "Restricted: only leads and owners can use this" : undefined}
      class={`h-(--control-h) flex-row items-center rounded-(--radius-pill) ${TC()} hover:bg-text/10 ${FOCUS} ${
        props.rail ? "w-9 justify-center self-center" : "gap-3 px-3"
      } ${active() ? "bg-accent/15" : ""}`}
    >
      <Icon name={props.icon} tone={active() ? "accent" : "text-2"} size={20} />
      <If when={!props.rail}>
        <Text class={`flex-1 text-(length:--fs-ui) leading-(--lh-ui) ${active() ? "font-semibold text-text" : "text-text"}`}>{props.label}</Text>
        <If when={locked()}>
          <Icon name="lock" tone="text-2" />
        </If>
        <If when={count() > 0}>
          <Count n={count()} />
        </If>
      </If>
    </BaseButton>
  );
}

/** What a Recent row says to a screen reader beyond its title: a branch or a new chat (spec 0228), shared. */
function rowDescription(t: ThreadSummary): string | undefined {
  const parts: string[] = [];
  if (t.origin_kind) parts.push(kindLabel(t.origin_kind));
  if (t.shared || t.role !== "owner") parts.push(parts.length > 0 ? "shared conversation" : "Shared conversation");
  return parts.length > 0 ? parts.join(", ") : undefined;
}

type Mark = "answering" | "new" | null;

/** Spec 0230 rule 5: what a Recent row shows beside its title. */
function markOf(t: ThreadSummary): Mark {
  return answering(t) ? "answering" : newAnswer(t) ? "new" : null;
}

/** Answering: a small turning mark (a still dot with reduced motion). A new answer: an accent dot. */
function RunMark(props: { mark: Mark }) {
  return (
    <>
      <If when={props.mark === "answering"}>
        <If when={!reduced()} else={<View class="h-2 w-2 flex-none rounded-full bg-text/40" />}>
          <View class="flex-none animate-spin" style={{ width: 14, height: 14 }}>
            <Icon name="retry" tone="accent" size={14} />
          </View>
        </If>
      </If>
      <If when={props.mark === "new"}>
        <View class="h-2 w-2 flex-none rounded-full bg-accent" />
      </If>
    </>
  );
}

/** With two or more answers running, they come first under "Answering now" (spec 0230 rule 7). */
const grouped = (): boolean => workingRows().length >= 2;
const restRows = (): ThreadSummary[] => (grouped() ? threads().filter((t) => !answering(t)) : threads());

function RecentRow(props: { row: ThreadSummary }) {
  const t = () => props.row;
  return (
    <BaseButton
      onPress={() => {
        go({ screen: "ask", branch: null, thread: t().id });
        drawerOpen.set(false);
      }}
      accessibilityLabel={recentLabel(t())}
      accessibilityDescription={rowDescription(t())}
      selected={screen() === "ask" && activeId() === t().id}
      class={`h-(--control-h-sm) flex-row items-center gap-2 rounded-(--radius-pill) px-3 ${TC()} hover:bg-text/10 ${FOCUS} ${
        screen() === "ask" && activeId() === t().id ? "bg-text/10" : ""
      }`}
    >
      <If when={t().origin_kind}>
        {(kind) => (
          <View accessibilityLabel={kindLabel(kind())} class="flex-none">
            <Icon name="fork" tone="text-2" />
          </View>
        )}
      </If>
      <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
        {rowTitle(t())}
      </Text>
      <RunMark mark={markOf(t())} />
      <If when={t().shared || t().role !== "owner"}>
        <Icon name="users" tone="text-2" />
      </If>
    </BaseButton>
  );
}

function Recent() {
  return (
    <View class="min-h-0 flex-1 gap-1">
      <Text class="px-3 pb-1 pt-2 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Recent</Text>
      <Scroll class="flex-1">
        <View class="gap-1 pb-2">
          <If when={grouped()}>
            <Text class="px-3 pb-1 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-accent">Answering now</Text>
            <Each of={workingRows()} key={(t) => t.id}>
              {(t) => <RecentRow row={t()} />}
            </Each>
            <View class="mx-3 my-1 bg-text/10" style={{ height: 1 }} />
          </If>
          <Each of={restRows()} key={(t) => t.id}>
            {(t) => <RecentRow row={t()} />}
          </Each>
          <If when={threads().length === 0}>
            <Text class="px-3 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Your conversations will be listed here.</Text>
          </If>
        </View>
      </Scroll>
    </View>
  );
}

function MenuRow(props: { icon: IconName; label: string; onSelect: () => void }) {
  return (
    <MenuItem
      onSelect={props.onSelect}
      class="h-10 flex-row items-center gap-2 rounded-(--radius-pill) px-3 hover:bg-text/10 focus:bg-text/10"
    >
      <Icon name={props.icon} tone="text-2" />
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{props.label}</Text>
    </MenuItem>
  );
}

function Account(props: { me: Me; rail: boolean }) {
  const name = () => props.me.display_name ?? props.me.person;
  const roles = () => props.me.roles.join(", ") || "no roles";
  return (
    <Menu
      offset={8}
      popupClass={`w-56 rounded-(--radius-card) p-1 shadow-float dark:shadow-float-dark ${material("strong")}`}
      trigger={
        <View
          class={`h-12 flex-row items-center gap-3 rounded-(--radius-pill) hover:bg-text/10 ${props.rail ? "justify-center" : "px-2"}`}
          accessibilityLabel={`Account menu for ${name()}`}
          role="button"
          focusable
        >
          <Avatar name={name()} />
          <If when={!props.rail}>
            <View class="flex-1">
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text" style={{ numberOfLines: 1 }}>
                {name()}
              </Text>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>
                {roles()}
              </Text>
            </View>
            <Icon name="chevron-up" tone="text-2" />
          </If>
        </View>
      }
    >
      <MenuRow icon="pen" label="Customise" onSelect={() => { go({ screen: "settings", branch: null, section: "customise" }); drawerOpen.set(false); }} />
      <If when={can("admin")}>
        <MenuRow icon="gear" label="Settings" onSelect={() => { go({ screen: "settings", branch: null, section: "models" }); drawerOpen.set(false); }} />
      </If>
      <MenuRow icon="logout" label="Sign out" onSelect={signOut} />
    </Menu>
  );
}

/** The dev buttons' name: with what is new since the person last looked (spec 0222 rule 21). */
const devLabel = () => (devUnread() > 0 ? `Dev panel, ${devUnread()} new` : "Dev panel");

/** The dev button: a row in the sidebar (an icon in the rail), only for people with dev access. */
function DevButton(props: { rail: boolean }) {
  return (
    <BaseButton
      onPress={() => {
        drawerOpen.set(false);
        openPanel();
      }}
      accessibilityLabel={devLabel()}
      class={`relative h-(--control-h) flex-row items-center rounded-(--radius-pill) ${TC()} hover:bg-text/10 ${FOCUS} ${
        props.rail ? "w-9 justify-center self-center" : "gap-3 px-3"
      }`}
    >
      <Icon name="spark" tone="text-2" size={20} />
      <If when={!props.rail}>
        <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">Dev panel</Text>
      </If>
      <If when={devUnread() > 0}>
        <View class={props.rail ? "absolute -right-1 -top-1" : ""}>
          <Count n={devUnread()} />
        </View>
      </If>
    </BaseButton>
  );
}

/** The search field at the top of the sidebar: it looks like one and opens the command palette. */
function SearchButton(props: { rail: boolean }) {
  return (
    <BaseButton
      onPress={openPalette}
      accessibilityLabel="Command palette"
      accessibilityDescription="Search screens, files and conversations, or ask"
      class={`h-(--control-h) flex-row items-center rounded-(--radius-pill) border border-glass-border bg-text/5 ${TC()} hover:bg-text/10 ${FOCUS} ${
        props.rail ? "w-9 justify-center self-center" : "gap-2 px-3"
      }`}
    >
      <Icon name="search" tone="text-2" />
      <If when={!props.rail}>
        <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Search</Text>
        <View class="h-5 justify-center rounded-md border border-glass-border px-1.5">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{keymap.label("mod+k")}</Text>
        </View>
      </If>
    </BaseButton>
  );
}

/**
 * The desktop sidebar: a floating glass panel (rounded, hairline edge, soft highlight) with the workspace
 * name, the search field, new question, the screens, recent conversations and the account.
 */
export function SidebarBody(props: { me: Me; rail: boolean; width?: number }) {
  return (
    <Glass
      kind="bar"
      class="h-full gap-2 rounded-(--radius-card) px-2 pb-2 shadow-float dark:shadow-float-dark"
      style={{ width: props.rail ? LAYOUT.rail : (props.width ?? LAYOUT.sidebar) }}
    >
      <View class={`h-14 flex-row items-center ${props.rail ? "justify-center" : "gap-2 pl-2"}`}>
        <If when={!props.rail}>
          <Text class="flex-1 text-(length:--fs-h2) leading-(--lh-h2) font-semibold tracking-heading text-text" style={{ numberOfLines: 1 }}>
            {props.me.tenant.name}
          </Text>
        </If>
        <IconButton icon="panel" label={props.rail ? "Expand sidebar" : "Collapse sidebar"} onPress={() => collapsed.update((c) => !c)} />
      </View>
      <SearchButton rail={props.rail} />
      <If
        when={!props.rail}
        else={
          <BaseButton
            onPress={startNewQuestion}
            accessibilityLabel="New question"
            class={`h-9 w-9 items-center justify-center self-center rounded-(--radius-pill) bg-accent-fill hover:opacity-90 ${FOCUS}`}
          >
            <Icon name="plus" tone="on-accent" size={20} />
          </BaseButton>
        }
      >
        <BaseButton
          onPress={startNewQuestion}
          accessibilityLabel="New question"
          class={`h-(--control-h) flex-row items-center justify-center gap-2 rounded-(--radius-pill) bg-accent-fill hover:opacity-90 ${FOCUS}`}
        >
          <Icon name="plus" tone="on-accent" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-on-accent">New question</Text>
        </BaseButton>
      </If>
      <View class="gap-1" role="navigation" accessibilityLabel="Main">
        <Each of={SCREENS} key={(s) => s.id}>
          {(s) => <NavRow id={s().id} label={s().label} icon={s().icon} rail={props.rail} />}
        </Each>
      </View>
      <If when={!props.rail} else={<View class="flex-1" />}>
        <Recent />
      </If>
      <View class="gap-1 border-t border-glass-border pt-2">
        <If when={hasDevAccess()}>
          <DevButton rail={props.rail} />
        </If>
        <Account me={props.me} rail={props.rail} />
      </View>
    </Glass>
  );
}

/** The breadcrumb: workspace, screen and the thing open; the earlier ones are links. */
function Breadcrumb() {
  return (
    <View class="min-w-0 flex-1 flex-row items-center gap-1" role="navigation" accessibilityLabel="Breadcrumb">
      <Each of={crumbs()} key={(c) => c.label}>
        {(c, i) => (
          <>
            <If when={i() > 0}>
              <Icon name="chevron-right" tone="text-2" size={16} />
            </If>
            <If
              when={c().screen !== null}
              else={
                <Text class="min-w-0 shrink text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" style={{ numberOfLines: 1 }} role="header">
                  {c().label}
                </Text>
              }
            >
              <BaseButton
                onPress={() => {
                  const s = c().screen;
                  if (s === "ask") goAsk();
                  else if (s) go({ screen: s, branch: null, section: location().section });
                }}
                accessibilityLabel={`Go to ${c().label}`}
                class={`rounded-(--radius-pill) px-2 py-1 hover:bg-text/10 ${FOCUS}`}
              >
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2" style={{ numberOfLines: 1 }}>
                  {c().label}
                </Text>
              </BaseButton>
            </If>
          </>
        )}
      </Each>
    </View>
  );
}

/** The desktop header: a glass bar with the breadcrumb, over the content (it runs under it). */
function Header(props: { menu?: boolean }) {
  return (
    <Glass kind="bar" class="flex-row items-center gap-2 rounded-(--radius-pill) px-4 shadow-float dark:shadow-float-dark" style={{ height: LAYOUT.header }} inset={24}>
      <If when={props.menu}>
        <IconButton icon="menu" label="Open menu" onPress={() => drawerOpen.set(true)} />
      </If>
      <Breadcrumb />
      <IconButton icon="search" label="Command palette" onPress={openPalette} />
    </Glass>
  );
}

/**
 * The phone's navigation bar: it starts clear over the large title and takes the glass material, with a
 * small title, once the large title has scrolled away.
 */
/** How far the navigation bar's glass fades out below it. */
const FADE = 18;
const navHeight = () => Math.round(safeArea().top) + LAYOUT.navBar;

function NavBar() {
  // The empty Ask screen has its own large greeting and nothing scrolls under the bar: the bar stays clear there.
  const askEmpty = () => screen() === "ask" && activeThread() === null;
  const solid = () => (askEmpty() ? false : largeTitle() ? titleScroll() > 28 : true);
  const l = () => location();
  const title = () => {
    const c = crumbs();
    return c.length > 2 ? c[c.length - 1].label : screenLabel(l().screen, l().section);
  };
  return (
    <View class="absolute left-0 right-0 top-0" style={{ height: navHeight() }}>
      {/* The glass reaches below the bar and fades out with a mask, so it has no hard lower edge: the content
          blurs away under it as it does under iOS's own bars. */}
      <Glass
        kind="bar"
        class={`absolute inset-x-0 top-0 rounded-none border-0 ${TC()}`}
        style={{
          height: navHeight() + FADE,
          pointerEvents: "none",
          opacity: solid() ? 1 : 0,
          maskImage: `linear-gradient(to bottom, #000 ${navHeight()}px, #0000)`,
        }}
        highlight={false}
      />
      <View class="flex-1 flex-row items-center gap-1 px-2" style={{ marginTop: Math.round(safeArea().top) }}>
        <IconButton icon="search" label="Command palette" onPress={openPalette} />
        <Text
          class={`flex-1 text-center text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text ${TC()}`}
          style={{ numberOfLines: 1, opacity: solid() ? 1 : 0 }}
        >
          {title()}
        </Text>
        <If when={hasDevAccess()}>
          <View class="relative">
            <IconButton icon="spark" label={devLabel()} onPress={openPanel} />
            <If when={devUnread() > 0}>
              <View class="absolute -right-1 -top-1" style={{ pointerEvents: "none" }}>
                <Count n={devUnread()} />
              </View>
            </If>
          </View>
        </If>
        <IconButton icon="plus" label="New question" onPress={startNewQuestion} />
      </View>
    </View>
  );
}

/**
 * The top chrome: the header on a wide window, the navigation bar on a phone. `overlay` (the default)
 * floats it over the content, which runs under it; a custom layout puts it in the flow instead.
 */
export function TopBar(props: { me: Me; overlay?: boolean; menu?: boolean }) {
  const floating = () => props.overlay !== false;
  return (
    <If
      when={narrow()}
      else={
        <If when={floating()} else={<View class="px-2 pt-2"><Header menu={props.menu} /></View>}>
          <View class="absolute left-0 right-0 top-0">
            <Header menu={props.menu} />
          </View>
        </If>
      }
    >
      <If when={floating()} else={<View class="relative" style={{ height: navHeight() }}><NavBar /></View>}>
        <NavBar />
      </If>
    </If>
  );
}

const TABS: { id: ScreenId; label: string; icon: IconName }[] = [
  { id: "ask", label: "Ask", icon: "chat" },
  { id: "vault", label: "Vault", icon: "folder" },
  { id: "conflicts", label: "Conflicts", icon: "scale" },
  { id: "interview", label: "Interviews", icon: "person" },
];
const MORE_IDS: ScreenId[] = ["questions", "ontology", "ledger", "memory"];

/** The count on a tab: a small pill at the icon's top right that never covers it, "99+" above 99. */
function TabBadge(props: { n: number }) {
  return (
    <View
      class={`absolute items-center justify-center rounded-full ${badgeFill()}`}
      style={{ left: ICON, top: -6, height: 16, width: props.n > 99 ? 28 : props.n > 9 ? 22 : 16 }}
      accessibilityLabel={`${props.n} open`}
    >
      <Text class={`font-medium ${badgeText()}`} style={{ fontSize: 11, lineHeight: 14, fontVariant: ["tabular-nums"] }}>
        {props.n > 99 ? "99+" : String(props.n)}
      </Text>
    </View>
  );
}

const ICON = 22;

/** One of the five equal cells: icon over label, centred, one weight (the selection is colour and the fill, so widths never move). */
function TabCell(props: { label: string; icon: IconName; on: boolean; onPress: () => void; count?: number; dot?: boolean; description?: string }) {
  // A step smaller on a very narrow phone, before any label would be cut.
  const size = () => (windowSize().width < 360 ? 11 : 12);
  return (
    <BaseButton
      onPress={props.onPress}
      selected={props.on}
      accessibilityLabel={props.label}
      accessibilityDescription={props.description}
      class={`h-full min-w-0 flex-1 items-center justify-center rounded-full ${TC()} ${FOCUS} ${props.on ? "bg-accent/15" : ""}`}
      style={{ flexBasis: 0 }}
    >
      <View style={{ width: ICON, height: ICON }}>
        <Icon name={props.icon} tone={props.on ? "accent" : "text-2"} size={ICON} />
        <If when={(props.count ?? 0) > 0}>
          <TabBadge n={props.count ?? 0} />
        </If>
        <If when={props.dot === true && (props.count ?? 0) === 0}>
          <View class="absolute h-2 w-2 rounded-full bg-accent" style={{ left: ICON - 2, top: -2 }} />
        </If>
      </View>
      <Text
        class={`mt-0.5 font-medium ${props.on ? "text-accent" : "text-text-2"}`}
        style={{ fontSize: size(), lineHeight: 16, numberOfLines: 1 }}
      >
        {props.label}
      </Text>
    </BaseButton>
  );
}

/**
 * The phone's floating tab bar: a glass capsule over the bottom of the content with the main
 * destinations and "More", which opens a sheet with the rest (what the drawer held). It floats: the same
 * gap on the left, right and bottom (the bottom one is the larger of that gap and the safe-area inset), the
 * content and the wash running under it to the page's edge. Five equal cells, each filled the same way when selected,
 * inset equally from the bar's edge, and a corner radius of half the bar's height.
 */
export function TabBar() {
  const inMore = () => MORE_IDS.includes(screen() as ScreenId) || screen() === "settings";
  return (
    <>
      {/* Under the bar, to the page's edge: the content that has passed beneath it blurs away here, so the page does
          not end in a line of cut text (the browser's own toolbar may float over this strip). The fill is clear: only the blur. */}
      <Glass
        kind="bar"
        class="absolute inset-x-0 bottom-0 rounded-none border-0"
        highlight={false}
        style={{
          height: tabBarBottom() + LAYOUT.tabBar + LAYOUT.tabBarGap + 16,
          pointerEvents: "none",
          // Blur only: no lift in saturation, which would make the wash here a different colour from the page's edge below it.
          ...(solidMaterial() ? {} : { backgroundColor: "transparent", backdropFilter: "blur(16px)" }),
          maskImage: "linear-gradient(to bottom, #0000, #000 32px)",
        }}
      />
    <View
      class="absolute left-0 right-0 items-center"
      style={{ bottom: tabBarBottom(), paddingLeft: LAYOUT.tabBarGap + Math.round(safeArea().left), paddingRight: LAYOUT.tabBarGap + Math.round(safeArea().right), pointerEvents: "box-none" }}
    >
      <Glass
        kind="bar"
        role="navigation"
        accessibilityLabel="Tabs"
        class="w-full flex-row items-stretch p-1 shadow-float dark:shadow-float-dark"
        style={{ height: LAYOUT.tabBar, maxWidth: 520, borderRadius: LAYOUT.tabBar / 2 }}
        inset={28}
      >
        <Each of={TABS} key={(t) => t.id}>
          {(t) => <TabCell label={t().label} icon={t().icon} on={screen() === t().id} onPress={() => open(t().id)} count={t().id === "conflicts" ? openCount() : 0} />}
        </Each>
        {/* Spec 0230 rule 5: a dot when a conversation in Recent has a new answer. */}
        <TabCell
          label="More"
          icon="dots"
          on={inMore()}
          onPress={() => drawerOpen.set(true)}
          dot={anyNewAnswer()}
          description={anyNewAnswer() ? "New answers in Recent" : undefined}
        />
      </Glass>
    </View>
    </>
  );
}

function SheetRow(props: { icon: IconName; label: string; onPress: () => void; description?: string; locked?: boolean; text?: string; count?: number; mark?: Mark }) {
  return (
    <BaseButton
      onPress={props.onPress}
      accessibilityLabel={props.label}
      accessibilityDescription={props.description}
      class={`h-12 flex-row items-center gap-3 rounded-(--radius-control) px-3 ${TC()} hover:bg-text/10 ${FOCUS}`}
    >
      <Icon name={props.icon} tone="text-2" size={20} />
      <Text class="flex-1 text-(length:--fs-compose) leading-(--lh-compose) text-text" style={{ numberOfLines: 1 }}>{props.text ?? props.label}</Text>
      <RunMark mark={props.mark ?? null} />
      <If when={props.locked}>
        <Icon name="lock" tone="text-2" />
      </If>
      <If when={(props.count ?? 0) > 0}>
        <Count n={props.count ?? 0} />
      </If>
      <Icon name="chevron-right" tone="text-2" size={18} />
    </BaseButton>
  );
}

/** "More" on a phone: the other screens, the account, and recent conversations, in a glass sheet. */
export function MoreSheet(props: { me: Me }) {
  const name = () => props.me.display_name ?? props.me.person;
  const go2 = (fn: () => void) => () => {
    drawerOpen.set(false);
    fn();
  };
  // Spec 0230: the shell is drawn once per sign-in, and this sheet always (on every width): the runs module starts here.
  effect(() => {
    const person = props.me.person;
    untracked(() => installRuns(person));
  });
  // Answering first when two or more are (spec 0230 rule 7), then the newest.
  // Six rows at most, and never without one that is answering (an answering row never falls off the end).
  const sheetRows = () => {
    const top = (grouped() ? [...workingRows(), ...restRows()] : threads()).slice(0, 6);
    const missing = workingRows().filter((w) => !top.some((t) => t.id === w.id));
    return missing.length === 0 ? top : [...top.slice(0, Math.max(0, 6 - missing.length)), ...missing];
  };
  return (
    <Sheet
      open={drawerOpen()}
      side="bottom"
      onOpenChange={(e) => drawerOpen.set(e.open)}
      popupClass={`max-h-[85%] w-full rounded-t-(--radius-card) pb-4 ${material("strong")}`}
      backdropClass="bg-text/30"
    >
      <View class="gap-1 px-3 pt-2" accessibilityLabel="More">
        <View class="items-center pb-2 pt-1">
          <View class="h-1 w-9 rounded-full bg-text/25" />
        </View>
        <View class="h-12 flex-row items-center gap-3 px-3">
          <Avatar name={name()} size={36} />
          <View class="flex-1">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" style={{ numberOfLines: 1 }}>{name()}</Text>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>{props.me.tenant.name}</Text>
          </View>
        </View>
        <Scroll style={{ maxHeight: 520 }}>
          <View class="gap-1 pb-2">
            <Each of={SCREENS.filter((s) => MORE_IDS.includes(s.id))} key={(s) => s.id}>
              {(s) => (
                <SheetRow
                  icon={s().icon}
                  label={s().label}
                  onPress={() => open(s().id)}
                  locked={restricted()[s().id] === true || (s().id === "ledger" && forbids("merge"))}
                  description={restricted()[s().id] === true || (s().id === "ledger" && forbids("merge")) ? "Restricted: only leads and owners can use this" : undefined}
                />
              )}
            </Each>
            <SheetRow icon="pen" label="Customise" onPress={go2(() => go({ screen: "settings", branch: null, section: "customise" }))} />
            <If when={can("admin")}>
              <SheetRow icon="gear" label="Settings" onPress={go2(() => go({ screen: "settings", branch: null, section: "models" }))} />
            </If>
            <If when={hasDevAccess()}>
              <SheetRow icon="spark" label={devLabel()} text="Dev panel" count={devUnread()} onPress={go2(openPanel)} />
            </If>
            <Text class="px-3 pb-1 pt-3 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Recent</Text>
            <Each of={sheetRows()} key={(t) => t.id}>
              {(t) => (
                <SheetRow
                  icon={t().origin_kind ? "fork" : "chat"}
                  label={recentLabel(t())}
                  text={rowTitle(t())}
                  mark={markOf(t())}
                  description={t().origin_kind ? kindLabel(t().origin_kind ?? "branch") : undefined}
                  onPress={go2(() => go({ screen: "ask", branch: null, thread: t().id }))}
                />
              )}
            </Each>
            <SheetRow icon="logout" label="Sign out" onPress={go2(signOut)} />
          </View>
        </Scroll>
        <View style={{ height: Math.round(safeArea().bottom) }} />
      </View>
    </Sheet>
  );
}
