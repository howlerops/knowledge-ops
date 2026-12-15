import { Text, View } from "nsh";
import { Button } from "../ui/Button";
import { Glass } from "../ui/Glass";
import { Icon } from "../ui/Icon";
import { SignIn } from "./SignIn";
import { reachBusy, retryStart, serverUnreachable } from "../state/session";
import { online } from "../state/net";

/**
 * The first look at the server got no answer (spec 0219): a calm card that says so and tries again, by itself and on
 * Try again. It never offers a way to sign in, because nothing says the person is signed out.
 */
export function Unreachable() {
  return (
    <View class="flex-1 items-center justify-center px-4">
      <Glass
        kind="strong"
        class="w-full gap-6 rounded-(--radius-card) p-6 shadow-float dark:shadow-float-dark"
        style={{ maxWidth: 400 }}
        inset={24}
      >
        <View class="gap-2" role="group" accessibilityLabel="Can't reach the server">
          <View class="flex-row items-center gap-2">
            <Icon name="alert" tone="text-2" />
            <Text class="text-(length:--fs-h2) leading-(--lh-h2) font-semibold tracking-heading text-text" role="header">
              Can't reach the server
            </Text>
          </View>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
            {online()
              ? "Check your connection. We'll keep trying, and you can try again now."
              : "You're offline. We'll try again when your connection is back."}
          </Text>
        </View>
        <Button label="Try again" icon="retry" busy={reachBusy()} onPress={() => retryStart()} />
      </Glass>
    </View>
  );
}

/** What shows while nobody is signed in: the unreachable card while the server cannot be reached, else sign-in. */
export function SignInGate() {
  return (
    <If when={serverUnreachable()} else={<SignIn />}>
      <Unreachable />
    </If>
  );
}
