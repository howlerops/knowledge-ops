import { View } from "nsh";
import { go, location } from "../state/router";
import { can } from "../state/session";
import { Column } from "../ui/Parts";
import { Customise } from "./Customise";
import { Members } from "./Members";
import { Models } from "./Models";
import { Segmented } from "../ui/Tabs";
import { LOCAL_MODS_AVAILABLE } from "../mods/build";
import { ModsScreen } from "../mods/ModsScreen";

/** The tabs of Settings: Customise is for everyone, the model and organisation settings for admins. */
function Tabs() {
  const section = () => location().section ?? "models";
  const items = () => [
    { id: "customise", label: "Customise" },
    ...(can("admin") ? [{ id: "models", label: "Models and admin" }, { id: "members", label: "Members" }] : []),
    ...(LOCAL_MODS_AVAILABLE ? [{ id: "mods", label: "Local mods" }] : []),
  ];
  return (
    <Column class="pb-1 pt-2">
      <Segmented
        label="Settings"
        items={items()}
        value={section()}
        onChange={(id) => go({ screen: "settings", branch: null, section: id as "customise" | "models" | "mods" | "members" })}
      />
    </Column>
  );
}

/** Settings: Customise (everyone) and Models with the admin tools (admins; a member who asks for them is told). */
export function Settings() {
  const section = () => location().section ?? "models";
  return (
    <View class="flex-1">
      <Tabs />
      <View class="flex-1">
        <If when={section() === "mods" && LOCAL_MODS_AVAILABLE} else={
          <If when={section() === "customise"} else={section() === "members" ? <Members /> : <Models />}>
            <Customise />
          </If>
        }>
          <ModsScreen />
        </If>
      </View>
    </View>
  );
}
