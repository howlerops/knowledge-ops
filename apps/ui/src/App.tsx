import { computed, effect, Scroll, Text, UrlScheme, untracked, View, windowSize } from "nsh";
import { Button as BaseButton, Menu, MenuItem, Sheet } from "nsh/base";
import { FOCUS, IconButton } from "./ui/Button";
import { Icon } from "./ui/Icon";
import { LAYOUT } from "./ui/tokens";
import { Ask } from "./screens/Ask";
import { Conflicts } from "./screens/Conflicts";
import { Interview } from "./screens/Interview";
import { Ledger } from "./screens/Ledger";
import { Memory } from "./screens/Memory";
import { Ontology } from "./screens/Ontology";
import { Questions } from "./screens/Questions";
import { Vault } from "./screens/Vault";
import { SignIn } from "./screens/SignIn";
import { Settings } from "./screens/Settings";
import { CanaryBanner, DevPanel } from "./screens/DevPanel";
import { LocalModsMarker } from "./mods/ModsScreen";
import { EvidencePanel } from "./screens/Evidence";
import { installKeys, startNewQuestion } from "./state/commands";
import { effective, installCustomisation, layout, prefs } from "./state/custom";
import { leaveCustomise } from "./state/customise";
import { hasDevAccess, openPanel } from "./state/dev";
import { go, location, replace, SCREENS } from "./state/router";
import { can, forbids, me, signOut } from "./state/session";
import { collapsed, drawerOpen, openConflicts, restricted } from "./state/shell";
import { activeId, goAsk, syncThread, threads } from "./state/thread";
import type { LayoutNode, Me } from "./api";
import { TC } from "./ui/motion";

const screen = computed(() => location().screen);
const narrow = () => windowSize().width < LAYOUT.overlayBelow;

function Body() {
  return (
    <>
      {screen() === "ask" ? <Ask /> : null}
      {screen() === "interview" ? <Interview /> : null}
      {screen() === "vault" ? <Vault /> : null}
      {screen() === "questions" ? <Questions /> : null}
      {screen() === "conflicts" ? <Conflicts /> : null}
      {screen() === "ontology" ? <Ontology /> : null}
      {screen() === "ledger" ? <Ledger /> : null}
      {screen() === "memory" ? <Memory /> : null}
      {screen() === "settings" ? <Settings /> : null}
    </>
  );
}

/** One navigation row: icon and label, a count badge on Conflicts, a lock on a restricted screen. */
function NavRow(props: { id: (typeof SCREENS)[number]["id"]; label: string; icon: (typeof SCREENS)[number]["icon"]; rail: boolean }) {
  const active = () => screen() === props.id;
  // `/v1/me` says what the person can do; a 403 on the screen itself also marks it.
  const locked = () => restricted()[props.id] === true || (props.id === "ledger" && forbids("merge"));
  const count = () => (props.id === "conflicts" ? openConflicts().length : 0);
  return (
    <BaseButton
      onPress={() => {
        if (props.id === "ask") goAsk();
        else go({ screen: props.id, branch: null });
        drawerOpen.set(false);
      }}
      selected={active()}
      accessibilityLabel={props.label}
      accessibilityDescription={locked() ? "Restricted: only leads and owners can use this" : undefined}
      class={`h-(--control-h) flex-row items-center rounded-(--radius-control) ${TC()} hover:bg-surface-2 ${FOCUS} ${
        props.rail ? "w-9 justify-center self-center" : "gap-3 px-3"
      } ${active() ? "bg-accent-soft" : ""}`}
    >
      <Icon name={props.icon} tone={active() ? "accent" : "text-2"} size={20} />
      <If when={!props.rail}>
        <Text class={`flex-1 text-(length:--fs-ui) leading-(--lh-ui) ${active() ? "font-medium text-accent" : "text-text"}`}>{props.label}</Text>
        <If when={locked()}>
          <Icon name="lock" tone="text-2" />
        </If>
        <If when={count() > 0}>
          <View class="h-5 min-w-5 items-center justify-center rounded-full bg-warn-soft px-1.5">
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-warn" style={{ fontVariant: ["tabular-nums"] }}>
              {String(count())}
            </Text>
          </View>
        </If>
      </If>
    </BaseButton>
  );
}

function Recent() {
  return (
    <View class="flex-1 gap-1">
      <Text class="px-3 pb-1 pt-3 text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">Recent</Text>
      <Scroll class="flex-1">
        <View class="gap-1 pb-2">
          <Each of={threads()} key={(t) => t.id}>
            {(t) => (
              <BaseButton
                onPress={() => {
                  go({ screen: "ask", branch: null, thread: t().id });
                  drawerOpen.set(false);
                }}
                accessibilityLabel={`Recent: ${t().title || "New conversation"}`}
                accessibilityDescription={t().shared || t().role !== "owner" ? "Shared conversation" : undefined}
                selected={screen() === "ask" && activeId() === t().id}
                class={`h-(--control-h-sm) flex-row items-center gap-2 rounded-(--radius-control) px-3 ${TC()} hover:bg-surface-2 ${FOCUS} ${
                  screen() === "ask" && activeId() === t().id ? "bg-surface-2" : ""
                }`}
              >
                <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
                  {t().title || "New conversation"}
                </Text>
                <If when={t().shared || t().role !== "owner"}>
                  <Icon name="users" tone="text-2" />
                </If>
              </BaseButton>
            )}
          </Each>
          <If when={threads().length === 0}>
            <Text class="px-3 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Your conversations will be listed here.</Text>
          </If>
        </View>
      </Scroll>
    </View>
  );
}

function Account(props: { me: Me; rail: boolean }) {
  const name = () => props.me.display_name ?? props.me.person;
  const roles = () => props.me.roles.join(", ") || "no roles";
  return (
    <Menu
      offset={8}
      popupClass="w-56 rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
      trigger={
        <View
          class={`h-12 flex-row items-center gap-3 rounded-(--radius-control) hover:bg-surface-2 ${props.rail ? "justify-center" : "px-2"}`}
          accessibilityLabel={`Account menu for ${name()}`}
          role="button"
          focusable
        >
          <View class="h-8 w-8 items-center justify-center rounded-full bg-accent-soft">
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-accent">{name().charAt(0).toUpperCase()}</Text>
          </View>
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
      <MenuItem
        onSelect={() => {
          go({ screen: "settings", branch: null, section: "customise" });
          drawerOpen.set(false);
        }}
        class="h-9 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
      >
        <Icon name="pen" tone="text-2" />
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Customise</Text>
      </MenuItem>
      <If when={can("admin")}>
        <MenuItem
          onSelect={() => {
            go({ screen: "settings", branch: null, section: "models" });
            drawerOpen.set(false);
          }}
          class="h-9 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
        >
          <Icon name="gear" tone="text-2" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Settings</Text>
        </MenuItem>
      </If>
      <MenuItem
        onSelect={signOut}
        class="h-9 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2"
      >
        <Icon name="logout" tone="text-2" />
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Sign out</Text>
      </MenuItem>
    </Menu>
  );
}

/** The dev button: a row in the sidebar (an icon in the rail), only for people with dev access. */
function DevButton(props: { rail: boolean }) {
  return (
    <BaseButton
      onPress={() => {
        drawerOpen.set(false);
        openPanel();
      }}
      accessibilityLabel="Dev panel"
      class={`h-(--control-h) flex-row items-center rounded-(--radius-control) ${TC()} hover:bg-surface-2 ${FOCUS} ${
        props.rail ? "w-9 justify-center self-center" : "gap-3 px-3"
      }`}
    >
      <Icon name="spark" tone="text-2" size={20} />
      <If when={!props.rail}>
        <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">Dev panel</Text>
      </If>
    </BaseButton>
  );
}

function SidebarBody(props: { me: Me; rail: boolean; overlay?: boolean; width?: number }) {
  return (
    <View
      class="h-full gap-3 border-r border-border bg-surface px-2 pb-2"
      style={{ width: props.rail ? LAYOUT.rail : (props.width ?? LAYOUT.sidebar) }}
    >
      <View class={`h-14 flex-row items-center ${props.rail ? "justify-center" : "gap-2 pl-2"}`}>
        <If when={!props.rail}>
          <Text class="flex-1 text-(length:--fs-h2) leading-(--lh-h2) font-semibold tracking-heading text-text" style={{ numberOfLines: 1 }}>
            {props.me.tenant.name}
          </Text>
        </If>
        <If when={!props.overlay}>
          <IconButton
            icon="panel"
            label={props.rail ? "Expand sidebar" : "Collapse sidebar"}
            onPress={() => collapsed.update((c) => !c)}
          />
        </If>
        <If when={props.overlay}>
          <IconButton icon="close" label="Close menu" onPress={() => drawerOpen.set(false)} />
        </If>
      </View>
      <If
        when={!props.rail}
        else={
          <BaseButton
            onPress={startNewQuestion}
            accessibilityLabel="New question"
            class={`h-9 w-9 items-center justify-center self-center rounded-(--radius-control) bg-accent hover:opacity-90 ${FOCUS}`}
          >
            <Icon name="plus" tone="on-accent" size={20} />
          </BaseButton>
        }
      >
        <BaseButton
          onPress={startNewQuestion}
          accessibilityLabel="New question"
          class={`h-(--control-h) flex-row items-center justify-center gap-2 rounded-(--radius-control) bg-accent hover:opacity-90 ${FOCUS}`}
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
      <View class="gap-1 border-t border-border pt-2">
        <If when={hasDevAccess()}>
          <DevButton rail={props.rail} />
        </If>
        <Account me={props.me} rail={props.rail} />
      </View>
    </View>
  );
}

function TopBar(props: { me: Me }) {
  return (
    <View class="h-12 flex-row items-center gap-1 border-b border-border bg-surface px-2">
      <IconButton icon="menu" label="Open menu" onPress={() => drawerOpen.set(true)} />
      <Text class="flex-1 px-1 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" style={{ numberOfLines: 1 }}>
        {props.me.tenant.name}
      </Text>
      <If when={hasDevAccess()}>
        <IconButton icon="spark" label="Dev panel" onPress={openPanel} />
      </If>
      <IconButton icon="plus" label="New question" onPress={startNewQuestion} />
    </View>
  );
}

// ---------------------------------------------------------------------------------------
// A person's layout (spec 0101): the tree from `GET /v1/custom/effective`, drawn in place of the
// built-in arrangement. The ids are the server's: panels (`sidebar`, `topbar`, `main`, `evidence`)
// and screens. A panel or screen with `children` is a group; one without is a place:
//   sidebar, topbar   the sidebar and the top bar;
//   main              whichever screen is open;
//   a screen id       that screen, when it is the one open (nothing otherwise);
//   thread            the Ask conversation, with its composer (the composer docks inside it,
//                     so `composer` has no place of its own);
//   evidence          the evidence panel, where Ask opens it.
// If the open screen has no place in the tree, it is added after the tree, so a layout never leaves a
// screen blank; if neither a sidebar nor a top bar is placed, the top bar is added, so the menu,
// the account and the dev button stay reachable. Below 900 the sidebar is the drawer as ever, and
// below 700 groups stack and sizes are ignored.

function nodes(n: LayoutNode, out: LayoutNode[] = []): LayoutNode[] {
  out.push(n);
  for (const c of n.children ?? []) nodes(c, out);
  return out;
}
const isPlace = (n: LayoutNode) => (n.children?.length ?? 0) === 0;
const has = (tree: LayoutNode, id: string) => nodes(tree).some((n) => n.id === id && isPlace(n));

/** Whether the tree has a place for the screen that is open. */
function covers(tree: LayoutNode, current: string): boolean {
  return has(tree, "main") || has(tree, current) || (current === "ask" && has(tree, "thread"));
}

function whether(n: LayoutNode, current: string, stacked: boolean): boolean {
  if (!isPlace(n)) return (n.children ?? []).some((c) => whether(c, current, stacked));
  if (n.id === "main") return true;
  if (n.id === "sidebar") return !narrow();
  if (n.id === "topbar") return true;
  if (n.id === "composer") return false;
  if (n.id === "thread") return current === "ask";
  if (n.id === "evidence") return current === "ask";
  return n.id === current;
}

function Place(props: { n: LayoutNode; me: Me; stacked: boolean; inRow: boolean }) {
  const id = props.n.id;
  if (id === "sidebar") {
    const width = !props.stacked && props.inRow ? (props.n.size ?? undefined) : undefined;
    return <SidebarBody me={props.me} rail={collapsed()} width={width} />;
  }
  if (id === "topbar") return <TopBar me={props.me} />;
  if (id === "evidence") return <EvidencePanel />;
  return <Body />;
}

function Box(props: { n: LayoutNode; me: Me; parentRow: boolean; stacked: boolean; fit?: boolean }) {
  const n = props.n;
  const grows = (): boolean => !(n.id === "sidebar" || n.id === "topbar" || n.id === "evidence") || n.grow !== undefined;
  const style = () => {
    const out: Record<string, number> = {};
    if (!props.stacked && n.size !== undefined) out[props.parentRow ? "width" : "height"] = n.size;
    if (n.grow !== undefined) {
      out.flexGrow = n.grow;
      out.flexShrink = 1;
      out.flexBasis = 0;
    } else if (!props.fit && n.size === undefined && grows() && (n.children !== undefined || !(n.id === "sidebar" || n.id === "topbar"))) {
      out.flexGrow = 1;
      out.flexShrink = 1;
      out.flexBasis = 0;
    }
    return out;
  };
  const row = () => !props.stacked && n.direction === "row";
  return (
    <If when={whether(n, screen(), props.stacked)}>
      <View style={style()} class={isPlace(n) ? "min-h-0 min-w-0" : `min-h-0 min-w-0 ${row() ? "flex-row" : ""}`}>
        <If
          when={isPlace(n)}
          else={
            <Each of={n.children ?? []} key={(c) => c.id}>
              {(c) => <Box n={c()} me={props.me} parentRow={row()} stacked={props.stacked} />}
            </Each>
          }
        >
          <Place n={n} me={props.me} stacked={props.stacked} inRow={props.parentRow} />
        </If>
      </View>
    </If>
  );
}

function LayoutShell(props: { me: Me; tree: LayoutNode }) {
  const stacked = () => windowSize().width < LAYOUT.stackBelow;
  const tree = props.tree;
  const needsTop = () => narrow() || (!has(tree, "topbar") && !has(tree, "sidebar"));
  return (
    <View class="flex-1">
      <If when={needsTop() && !has(tree, "topbar")}>
        <TopBar me={props.me} />
      </If>
      <View class={`flex-1 ${!stacked() && tree.direction === "row" ? "flex-row" : ""}`}>
        <Box n={tree} me={props.me} parentRow={false} stacked={stacked()} fit={!covers(tree, screen())} />
        <If when={!covers(tree, screen())}>
          <View class="min-h-0 min-w-0 flex-1">
            <Body />
          </View>
        </If>
      </View>
    </View>
  );
}

/** Only the start of the address "/" opens the person's start screen: a link or a reload goes where it says. */
const openedAtRoot = (() => {
  const u = UrlScheme.url() ?? "/";
  const path = u.replace(/^[a-z][a-z0-9+.-]*:\/\/[^/]*/i, "").replace(/[?#].*$/, "");
  return path === "" || path === "/";
})();

function Shell(props: { me: Me }) {
  installCustomisation();
  installKeys(() => screen());
  // The address says which thread the Ask screen shows (a link, a reload, the back button).
  effect(() => {
    const l = location();
    // Only the address is tracked here: the thread state changing must not re-run this.
    if (l.screen === "ask") untracked(() => syncThread(l.thread ?? null));
  });
  // What was being edited in Customise is dropped (with its preview) when the person leaves it.
  effect(() => {
    const l = location();
    if (!(l.screen === "settings" && l.section === "customise")) untracked(leaveCustomise);
  });
  // The start screen applies once, when the first answer about customisation arrives.
  let started = false;
  effect(() => {
    if (effective() === null || started) return;
    started = true;
    untracked(() => {
      const start = prefs().start_screen;
      if (openedAtRoot && start !== "ask") replace({ screen: start as (typeof SCREENS)[number]["id"], branch: null });
    });
  });
  const sidebarShown = () => !narrow() && (layout() === null || has(layout()!.root, "sidebar"));
  return (
    <View class="flex-1">
      <CanaryBanner />
      <LocalModsMarker />
      <If
        when={layout()}
        else={
          <View class="flex-1 flex-row">
            <If when={!narrow()}>
              <SidebarBody me={props.me} rail={collapsed()} />
            </If>
            <View class="flex-1">
              <If when={narrow()}>
                <TopBar me={props.me} />
              </If>
              <View class="flex-1">
                <Body />
              </View>
            </View>
          </View>
        }
      >
        {/* A new tree remounts (a component draws once), so the key is the tree itself. */}
        <Each of={[JSON.stringify(layout())]} key={(k) => k}>
          {(k) => <LayoutShell me={props.me} tree={(JSON.parse(k()) as { root: LayoutNode }).root} />}
        </Each>
      </If>
      <Sheet
        open={!sidebarShown() && drawerOpen()}
        side="left"
        onOpenChange={(e) => drawerOpen.set(e.open)}
        popupClass="h-full"
        backdropClass="bg-text/40"
      >
        <SidebarBody me={props.me} rail={false} overlay />
      </Sheet>
      <DevPanel />
    </View>
  );
}

export function App() {
  return (
    <View class="flex-1 bg-bg font-sans text-text">
      <If when={me()} else={<SignIn />}>
        {(m) => <Shell me={m()} />}
      </If>
    </View>
  );
}
