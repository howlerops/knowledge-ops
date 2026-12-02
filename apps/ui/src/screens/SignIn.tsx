import { signal, Text, View } from "nsh";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { ErrorLine, Heading, Muted } from "../ui/Text";
import { signIn, signInBusy, signInError } from "../state/session";

export function SignIn() {
  const token = signal("");
  const submit = () => void signIn(token());
  return (
    <View class="max-w-md gap-3 p-4">
      <Heading>Sign in</Heading>
      <Muted>Paste a development token. It is kept in memory only and is gone when the page reloads.</Muted>
      <Field label="Dev token" value={token()} onChange={(v) => token.set(v)} onSubmit={submit} masked />
      <ErrorLine message={signInError()} />
      <View class="flex-row">
        <Button label="Sign in" onPress={submit} busy={signInBusy()} />
      </View>
    </View>
  );
}
