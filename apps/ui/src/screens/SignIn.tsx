import { signal, Text, View } from "nsh";
import { Button, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Glass } from "../ui/Glass";
import { ErrorLine } from "../ui/Text";
import {
  authConfig,
  cancelWaiting,
  sessionChecking,
  signIn,
  signInBusy,
  signInError,
  signInWithProvider,
  waitingForProvider,
} from "../state/session";

export function SignIn() {
  const token = signal("");
  const submit = () => void signIn(token());
  const config = () => authConfig();
  return (
    <View class="flex-1 items-center justify-center px-4">
      <Glass
        kind="strong"
        class="w-full gap-6 rounded-(--radius-card) p-6 shadow-float dark:shadow-float-dark"
        style={{ maxWidth: 400 }}
        inset={24}
      >
        <View class="gap-2">
          <Text class="text-(length:--fs-h2) leading-(--lh-h2) font-semibold tracking-heading text-text">Knowledge Ops</Text>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Ask what your company knows, and help it know more.</Text>
        </View>
        <If when={!sessionChecking()} else={<Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Checking your session...</Text>}>
          <If
            when={!waitingForProvider()}
            else={
              <View class="gap-3">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Finish signing in in the window that opened.</Text>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">This page continues by itself when you are done.</Text>
                <TextButton label="Cancel" onPress={cancelWaiting} />
              </View>
            }
          >
            <ErrorLine message={signInError()} />
            <If when={config()?.oidc}>
              <Button label={`Continue with ${config()?.provider_name ?? "your identity provider"}`} onPress={() => void signInWithProvider()} />
            </If>
            <If when={config()?.oidc && config()?.dev_tokens}>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">or use a development token</Text>
            </If>
            <If when={config()?.dev_tokens}>
              <View class="gap-6">
                <Field label="Dev token" value={token()} onChange={(v) => token.set(v)} onSubmit={submit} masked />
                <Button
                  label="Sign in"
                  variant={config()?.oidc ? "secondary" : "primary"}
                  busy={signInBusy()}
                  onPress={submit}
                />
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                  The token stays in memory only and is gone when the page reloads.
                </Text>
              </View>
            </If>
            <If when={config() !== null && !config()?.oidc && !config()?.dev_tokens}>
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Sign-in is not set up on this server. Ask your administrator.</Text>
            </If>
          </If>
        </If>
      </Glass>
    </View>
  );
}
