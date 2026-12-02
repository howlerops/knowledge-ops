import { signal, Text, View } from "nsh";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { ErrorLine } from "../ui/Text";
import { signIn, signInBusy, signInError } from "../state/session";

export function SignIn() {
  const token = signal("");
  const submit = () => void signIn(token());
  return (
    <View class="flex-1 items-center justify-center px-4">
      <View
        class="w-full gap-6 rounded-card border border-border bg-surface p-6 shadow-float dark:shadow-float-dark"
        style={{ maxWidth: 400 }}
      >
        <View class="gap-2">
          <Text class="text-h2 font-semibold tracking-heading text-text">Knowledge Ops</Text>
          <Text class="text-ui text-text-2">Ask what your company knows, and help it know more.</Text>
        </View>
        <Field label="Dev token" value={token()} onChange={(v) => token.set(v)} onSubmit={submit} masked />
        <ErrorLine message={signInError()} />
        <Button label="Sign in" busy={signInBusy()} onPress={submit} />
        <Text class="text-meta text-text-2">
          The token stays in memory only and is gone when the page reloads.
        </Text>
      </View>
    </View>
  );
}
