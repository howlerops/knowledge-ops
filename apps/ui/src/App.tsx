import { computed, Text, View } from "nsh";
import { Button } from "./ui/Button";
import { Muted } from "./ui/Text";
import { Ask } from "./screens/Ask";
import { Conflicts } from "./screens/Conflicts";
import { Interview } from "./screens/Interview";
import { Ledger } from "./screens/Ledger";
import { Ontology } from "./screens/Ontology";
import { Questions } from "./screens/Questions";
import { SignIn } from "./screens/SignIn";
import { go, location, SCREENS } from "./state/router";
import { me, signOut } from "./state/session";

const screen = computed(() => location().screen);

function Body() {
  return (
    <>
      {screen() === "ask" ? <Ask /> : null}
      {screen() === "interview" ? <Interview /> : null}
      {screen() === "questions" ? <Questions /> : null}
      {screen() === "conflicts" ? <Conflicts /> : null}
      {screen() === "ontology" ? <Ontology /> : null}
      {screen() === "ledger" ? <Ledger /> : null}
    </>
  );
}

function Shell(props: { name: string; roles: string; tenant: string }) {
  return (
    <View class="flex-1">
      <View class="flex-row flex-wrap items-center gap-2 border-b border-border p-2">
        <Text class="font-semibold text-foreground">{props.tenant}</Text>
        <Each of={SCREENS} key={(s) => s.id}>
          {(s) => (
            <Button
              label={s().label}
              variant={screen() === s().id ? "navActive" : "nav"}
              onPress={() => go({ screen: s().id, branch: null })}
            />
          )}
        </Each>
        <View class="flex-1" />
        <Text class="text-sm text-muted-foreground">{`Signed in as ${props.name} (${props.roles})`}</Text>
        <Button label="Sign out" variant="secondary" onPress={signOut} />
      </View>
      <View class="flex-1">
        <Body />
      </View>
    </View>
  );
}

export function App() {
  return (
    <View class="flex-1 bg-background">
      <If when={me()} else={<SignIn />}>
        {(m) => (
          <Shell
            name={m().display_name ?? m().person}
            roles={m().roles.join(", ") || "no roles"}
            tenant={m().tenant.name}
          />
        )}
      </If>
    </View>
  );
}
