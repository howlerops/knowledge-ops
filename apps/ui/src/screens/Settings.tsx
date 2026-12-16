import { signal, View } from "nsh";
import { go, location } from "../state/router";
import { can } from "../state/session";
import { Column } from "../ui/Parts";
import { ConnectAgent } from "./ConnectAgent";
import { Customise } from "./Customise";
import { McpTokens } from "./McpTokens";
import { Members } from "./Members";
import { Models } from "./Models";
import { Segmented } from "../ui/Tabs";
import { LOCAL_MODS_AVAILABLE } from "../mods/build";
import { ModsScreen } from "../mods/ModsScreen";

/**
 * The tokens tab (spec 0217) and the "Connect your agent" tab beside it (spec 0234) are chosen here, not in the
 * address: they have no route of their own. One is open while the address is the one it was opened at, so any
 * navigation (another tab, another screen, back) closes it.
 */
type LocalTab = "tokens" | "connect";
const localAt = signal<{ tab: LocalTab; at: unknown } | null>(null);
const localOpen = (): LocalTab | null => {
  const l = localAt();
  return l !== null && l.at === location() ? l.tab : null;
};

/** The tabs of Settings: Customise, Tokens and Connect your agent are for everyone, the model and organisation settings for admins. */
function Tabs() {
  const section = () => localOpen() ?? location().section ?? "models";
  const items = () => [
    { id: "customise", label: "Customise" },
    { id: "tokens", label: "Tokens" },
    { id: "connect", label: "Connect your agent" },
    ...(can("admin") ? [{ id: "models", label: "Models and admin" }, { id: "members", label: "Members" }] : []),
    ...(LOCAL_MODS_AVAILABLE ? [{ id: "mods", label: "Local mods" }] : []),
  ];
  return (
    <Column class="pb-1 pt-2">
      <Segmented
        label="Settings"
        items={items()}
        value={section()}
        onChange={(id) => {
          if (id === "tokens" || id === "connect") {
            localAt.set({ tab: id, at: location() });
            return;
          }
          localAt.set(null);
          go({ screen: "settings", branch: null, section: id as "customise" | "models" | "mods" | "members" });
        }}
      />
    </Column>
  );
}

/**
 * Settings: Customise, Tokens and Connect your agent (everyone) and Models with the admin tools (admins; a member who
 * asks for them is told).
 */
export function Settings() {
  localAt.set(null);
  const section = () => location().section ?? "models";
  return (
    <View class="flex-1">
      <Tabs />
      {/* Clipped: each page scrolls under the top bar by pulling itself up, which would otherwise cover the tabs. */}
      <View class="flex-1 overflow-hidden">
        <If when={localOpen() === "tokens"} else={
          <If when={localOpen() === "connect"} else={
            <If when={section() === "mods" && LOCAL_MODS_AVAILABLE} else={
              <If when={section() === "customise"} else={section() === "members" ? <Members /> : <Models />}>
                <Customise />
              </If>
            }>
              <ModsScreen />
            </If>
          }>
            <ConnectAgent />
          </If>
        }>
          <McpTokens />
        </If>
      </View>
    </View>
  );
}
