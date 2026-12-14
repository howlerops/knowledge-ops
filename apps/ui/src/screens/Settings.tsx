import { signal, View } from "nsh";
import { go, location } from "../state/router";
import { can } from "../state/session";
import { Column } from "../ui/Parts";
import { Customise } from "./Customise";
import { McpTokens } from "./McpTokens";
import { Members } from "./Members";
import { Models } from "./Models";
import { Segmented } from "../ui/Tabs";
import { LOCAL_MODS_AVAILABLE } from "../mods/build";
import { ModsScreen } from "../mods/ModsScreen";

/**
 * The tokens tab (spec 0217) is chosen here, not in the address: it has no route of its own. It is
 * open while the address is the one it was opened at, so any navigation (another tab, another
 * screen, back) closes it.
 */
const tokensAt = signal<unknown>(null);
const tokensOpen = () => tokensAt() !== null && tokensAt() === location();

/** The tabs of Settings: Customise and Tokens are for everyone, the model and organisation settings for admins. */
function Tabs() {
  const section = () => (tokensOpen() ? "tokens" : location().section ?? "models");
  const items = () => [
    { id: "customise", label: "Customise" },
    { id: "tokens", label: "Tokens" },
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
          if (id === "tokens") {
            tokensAt.set(location());
            return;
          }
          tokensAt.set(null);
          go({ screen: "settings", branch: null, section: id as "customise" | "models" | "mods" | "members" });
        }}
      />
    </Column>
  );
}

/** Settings: Customise and Tokens (everyone) and Models with the admin tools (admins; a member who asks for them is told). */
export function Settings() {
  tokensAt.set(null);
  const section = () => location().section ?? "models";
  return (
    <View class="flex-1">
      <Tabs />
      {/* Clipped: each page scrolls under the top bar by pulling itself up, which would otherwise cover the tabs. */}
      <View class="flex-1 overflow-hidden">
        <If when={tokensOpen()} else={
          <If when={section() === "mods" && LOCAL_MODS_AVAILABLE} else={
            <If when={section() === "customise"} else={section() === "members" ? <Members /> : <Models />}>
              <Customise />
            </If>
          }>
            <ModsScreen />
          </If>
        }>
          <McpTokens />
        </If>
      </View>
    </View>
  );
}
