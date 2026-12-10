import { Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { go, location } from "../state/router";
import { can } from "../state/session";
import { FOCUS } from "../ui/Button";
import { Column } from "../ui/Parts";
import { Customise } from "./Customise";
import { Models } from "./Models";
import { TC } from "../ui/motion";
import { LOCAL_MODS_AVAILABLE } from "../mods/build";
import { ModsScreen } from "../mods/ModsScreen";

/** The tabs of Settings: Customise is for everyone, the model and organisation settings for admins. */
function Tabs() {
  const section = () => location().section ?? "models";
  const tab = (id: "customise" | "models" | "mods", label: string) => (
    <BaseButton
      onPress={() => go({ screen: "settings", branch: null, section: id })}
      selected={section() === id}
      role="tab"
      accessibilityLabel={label}
      class={`h-(--control-h) flex-row items-center border-b-2 px-3 ${TC()} hover:bg-surface-2 ${FOCUS} ${
        section() === id ? "border-accent" : "border-transparent"
      }`}
    >
      <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${section() === id ? "font-medium text-text" : "text-text-2"}`}>{label}</Text>
    </BaseButton>
  );
  return (
    <View class="border-b border-border bg-bg">
      <Column>
        <View class="flex-row gap-1" role="tablist" accessibilityLabel="Settings">
          {tab("customise", "Customise")}
          <If when={can("admin")}>{tab("models", "Models and admin")}</If>
          <If when={LOCAL_MODS_AVAILABLE}>{tab("mods", "Local mods")}</If>
        </View>
      </Column>
    </View>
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
          <If when={section() === "customise"} else={<Models />}>
            <Customise />
          </If>
        }>
          <ModsScreen />
        </If>
      </View>
    </View>
  );
}
