import { computed, effect, keymap, platform, UrlScheme, untracked, View, windowSize } from "nsh";
import { LAYOUT } from "./ui/tokens";
import { Wash } from "./ui/Glass";
import { Toaster } from "./ui/Toast";
import { MoreSheet, SidebarBody, TabBar, TopBar } from "./shell/Chrome";
import { Palette } from "./screens/Palette";
import { openPalette, paletteOpen } from "./state/palette";
import { Ask } from "./screens/Ask";
import { Conflicts } from "./screens/Conflicts";
import { Interview } from "./screens/Interview";
import { Ledger } from "./screens/Ledger";
import { Memory } from "./screens/Memory";
import { Ontology } from "./screens/Ontology";
import { Questions } from "./screens/Questions";
import { Vault } from "./screens/Vault";
import { SignInGate } from "./screens/Unreachable";
import { Settings } from "./screens/Settings";
import { CanaryBanner, DevPanel } from "./screens/DevPanel";
import { LocalModsMarker } from "./mods/ModsScreen";
import { EvidencePanel } from "./screens/Evidence";
import { SaveSheet } from "./screens/SaveSheet";
import { installKeys } from "./state/commands";
import { effective, installCustomisation, installTheme, layout, prefs } from "./state/custom";
import { leaveCustomise } from "./state/customise";
import { go, location, replace, SCREENS } from "./state/router";
import { me } from "./state/session";
import { chromeBottom, chromeOverlay, chromeTop, collapsed, drawerOpen, narrow } from "./state/shell";
import { syncThread } from "./state/thread";
import type { LayoutNode, Me } from "./api";

const screen = computed(() => location().screen);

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
  if (id === "topbar") return <TopBar me={props.me} overlay={false} menu={!has(layout()?.root ?? { id: "" }, "sidebar")} />;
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
  // Without a sidebar the header carries the menu button, so every screen stays reachable.
  const menu = () => !has(tree, "sidebar");
  return (
    <View class="flex-1" style={{ paddingBottom: chromeBottom() }}>
      <If when={needsTop() && !has(tree, "topbar")}>
        <TopBar me={props.me} overlay={false} menu={menu()} />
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
  // Ctrl/Cmd+K opens the command palette (a person's own binding of mod+k wins, see installKeys).
  try {
    keymap.bind("mod+k", () => (paletteOpen() ? undefined : openPalette()), { scope: "app", when: "always" });
  } catch (_) {
    // the chord is taken by the person's own keys
  }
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
  // A custom layout lays its own panels out in the flow; the default shell floats the chrome over the content.
  effect(() => chromeOverlay.set(layout() === null));
  return (
    <View class="flex-1">
      <CanaryBanner />
      <LocalModsMarker />
      <View class="flex-1">
        <If
          when={layout()}
          else={
            <View class={`flex-1 flex-row ${narrow() ? "" : "gap-2 p-2"}`}>
              <If when={!narrow()}>
                <SidebarBody me={props.me} rail={collapsed()} />
              </If>
              <View class="min-w-0 flex-1">
                <View class="flex-1" style={{ paddingTop: chromeTop(), paddingBottom: chromeBottom() }}>
                  <Body />
                </View>
                <TopBar me={props.me} />
              </View>
            </View>
          }
        >
          {/* A new tree remounts (a component draws once), so the key is the tree itself. */}
          <Each of={[JSON.stringify(layout())]} key={(k) => k}>
            {(k) => <LayoutShell me={props.me} tree={(JSON.parse(k()) as { root: LayoutNode }).root} />}
          </Each>
        </If>
        <If when={narrow()}>
          <TabBar />
        </If>
      </View>
      <MoreSheet me={props.me} />
      <Palette />
      <DevPanel />
      <SaveSheet />
      <Toaster />
    </View>
  );
}

/**
 * On a phone's browser the page goes on past the app's box: Safari draws the page's own colour under its floating toolbar
 * and its status bar (host.js paints that colour). Whatever the app draws at its very edge (the tab bar's shadow, content
 * blurred under the bar, a list that scrolls under the header, a wash pool) would end there in a line. So the app's last
 * few points fade into the plain page colour at both edges, on every screen, and meet that strip without a seam (the
 * owner's iPhone screenshots, 2026-12-13). Sheets and dialogs are drawn above this, and host.js follows their colour.
 */
export const EDGE_FADE = 12;
function EdgeFades() {
  return (
    <If when={platform.os === "web" && narrow()}>
      <View
        class="absolute inset-x-0 top-0 bg-bg"
        style={{ height: EDGE_FADE, pointerEvents: "none", maskImage: "linear-gradient(to top, #0000, #000)" }}
        accessibilityElementsHidden
      />
      <View
        class="absolute inset-x-0 bottom-0 bg-bg"
        style={{ height: EDGE_FADE, pointerEvents: "none", maskImage: "linear-gradient(to bottom, #0000, #000)" }}
        accessibilityElementsHidden
      />
    </If>
  );
}

export function App() {
  installTheme();
  return (
    <View class="flex-1 overflow-hidden bg-bg font-sans text-text">
      <Wash />
      <If when={me()} else={<SignInGate />}>
        {(m) => <Shell me={m()} />}
      </If>
      <EdgeFades />
    </View>
  );
}
