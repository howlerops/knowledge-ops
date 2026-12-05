import { computed, effect, keymap, Scroll, Text, untracked, View, windowSize } from "nsh";
import { Button as BaseButton, Menu, MenuItem, Sheet } from "nsh/base";
import { FOCUS, IconButton } from "./ui/Button";
import { Icon } from "./ui/Icon";
import { LAYOUT } from "./ui/tokens";
import { Ask } from "./screens/Ask";
import { Conflicts } from "./screens/Conflicts";
import { Interview } from "./screens/Interview";
import { Ledger } from "./screens/Ledger";
import { Memory } from "./screens/Memory";
import { Models } from "./screens/Models";
import { Ontology } from "./screens/Ontology";
import { Questions } from "./screens/Questions";
import { Vault } from "./screens/Vault";
import { SignIn } from "./screens/SignIn";
import { go, location, SCREENS } from "./state/router";
import { can, forbids, me, signOut } from "./state/session";
import { collapsed, drawerOpen, focusRequest, openConflicts, restricted } from "./state/shell";
import { activeId, goAsk, newThread, syncThread, threads } from "./state/thread";
import type { Me } from "./api";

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
      {screen() === "settings" ? <Models /> : null}
    </>
  );
}

function startNewQuestion() {
  newThread();
  go({ screen: "ask", branch: null, thread: null });
  drawerOpen.set(false);
  focusRequest.update((n) => n + 1);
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
      class={`h-(--control-h) flex-row items-center rounded-(--radius-control) transition-colors duration-120 hover:bg-surface-2 ${FOCUS} ${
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
                class={`h-(--control-h-sm) flex-row items-center gap-2 rounded-(--radius-control) px-3 transition-colors duration-120 hover:bg-surface-2 ${FOCUS} ${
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
      <If when={can("admin")}>
        <MenuItem
          onSelect={() => {
            go({ screen: "settings", branch: null });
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

function SidebarBody(props: { me: Me; rail: boolean; overlay?: boolean }) {
  return (
    <View
      class="h-full gap-3 border-r border-border bg-surface px-2 pb-2"
      style={{ width: props.rail ? LAYOUT.rail : LAYOUT.sidebar }}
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
      <View class="border-t border-border pt-2">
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
      <IconButton icon="plus" label="New question" onPress={startNewQuestion} />
    </View>
  );
}

function Shell(props: { me: Me }) {
  // "/" takes the keyboard to the composer from anywhere (not while typing in a field).
  keymap.bind(
    "/",
    () => {
      if (screen() !== "ask" && screen() !== "interview") goAsk();
      setTimeout(() => focusRequest.update((n) => n + 1), 0);
    },
    { scope: "app", when: "notEditing" },
  );
  // The address says which thread the Ask screen shows (a link, a reload, the back button).
  effect(() => {
    const l = location();
    // Only the address is tracked here: the thread state changing must not re-run this.
    if (l.screen === "ask") untracked(() => syncThread(l.thread ?? null));
  });
  return (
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
      <Sheet
        open={narrow() && drawerOpen()}
        side="left"
        onOpenChange={(e) => drawerOpen.set(e.open)}
        popupClass="h-full"
        backdropClass="bg-text/40"
      >
        <SidebarBody me={props.me} rail={false} overlay />
      </Sheet>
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
