import { signal, Text, View } from "nsh";
import { Button, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Glass } from "../ui/Glass";
import { Callout } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import {
  authConfig,
  cancelWaiting,
  emailBusy,
  emailError,
  emailPhase,
  emailText,
  finishBusy,
  finishError,
  finishLink,
  leaveLanding,
  linkExpired,
  linkLanding,
  resendIn,
  sendLink,
  sessionChecking,
  signIn,
  signInBusy,
  signInError,
  signInWithProvider,
  tokenOpen,
  useDifferentAddress,
  waitingForProvider,
} from "../state/session";

/** The link in the address bar: one "Sign in" button, and never a sign-in without the person pressing it. */
function Landing() {
  return (
    <View class="gap-4">
      <View class="gap-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          Sign in to Knowledge Ops
        </Text>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
          You opened a sign-in link. Press the button to sign in on this device. The link works once.
        </Text>
      </View>
      <ErrorLine message={finishError()} />
      <Button label="Sign in" busy={finishBusy()} onPress={() => void finishLink()} />
      <TextButton label="Not now" accessibilityLabel="Not now, use another way to sign in" onPress={leaveLanding} />
    </View>
  );
}

/** "Check your email": the same words for any address. */
function CheckEmail() {
  const wait = () => resendIn();
  return (
    <View class="gap-4">
      <View class="gap-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          Check your email
        </Text>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
          If that address belongs to a member of a workspace, a sign-in link is on its way. It lasts 15 minutes and works once.
          Look in your spam folder too.
        </Text>
      </View>
      <ErrorLine message={emailError()} />
      <View class="gap-2">
        <Button label="Send again" variant="secondary" busy={emailBusy()} disabled={wait() > 0} onPress={() => void sendLink()} />
        <If when={wait() > 0}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">You can ask for another in {wait()} seconds.</Text>
        </If>
      </View>
      <TextButton label="Use a different address" onPress={useDifferentAddress} />
    </View>
  );
}

function EmailForm() {
  const submit = () => void sendLink();
  return (
    <View class="gap-4">
      <Field label="Email address" value={emailText()} onChange={(v) => emailText.set(v)} onSubmit={submit} placeholder="name@example.com" />
      <ErrorLine message={emailError()} />
      <Button label="Email me a sign-in link" busy={emailBusy()} onPress={submit} />
    </View>
  );
}

export function SignIn() {
  const token = signal("");
  const submit = () => void signIn(token());
  const config = () => authConfig();
  const magic = () => config()?.magic_link === true;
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
            when={!waitingForProvider() && !linkLanding()}
            else={
              <If when={linkLanding()} else={
                <View class="gap-3">
                  <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">Finish signing in in the window that opened.</Text>
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">This page continues by itself when you are done.</Text>
                  <TextButton label="Cancel" onPress={cancelWaiting} />
                </View>
              }>
                <Landing />
              </If>
            }
          >
            <ErrorLine message={signInError()} />
            <If when={linkExpired()}>
              <Callout tone="warn" icon="alert" title="This link has been used or has expired">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
                  {magic() ? "Ask for a new one below." : "Ask your administrator for a new one."}
                </Text>
              </Callout>
            </If>
            <If when={magic()}>
              <If when={emailPhase() === "form"} else={<CheckEmail />}>
                <EmailForm />
              </If>
            </If>
            <If when={emailPhase() === "form" || !magic()}>
              <If when={config()?.oidc}>
                <Button
                  label={`Continue with ${config()?.provider_name ?? "your identity provider"}`}
                  variant={magic() ? "secondary" : "primary"}
                  onPress={() => void signInWithProvider()}
                />
              </If>
              <If when={config()?.oidc && config()?.dev_tokens && !magic()}>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">or use a development token</Text>
              </If>
              <If when={config()?.dev_tokens && magic()}>
                <TextButton
                  label="Sign in with a token"
                  icon={tokenOpen() ? "chevron-down" : "chevron-right"}
                  onPress={() => tokenOpen.update((o) => !o)}
                />
              </If>
              <If when={config()?.dev_tokens && (!magic() || tokenOpen())}>
                <View class="gap-6">
                  <Field label="Dev token" value={token()} onChange={(v) => token.set(v)} onSubmit={submit} masked />
                  <Button
                    label="Sign in"
                    variant={config()?.oidc || magic() ? "secondary" : "primary"}
                    busy={signInBusy()}
                    onPress={submit}
                  />
                  <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                    The token stays in memory only and is gone when the page reloads.
                  </Text>
                </View>
              </If>
              <If when={config() !== null && !config()?.oidc && !config()?.dev_tokens && !magic()}>
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Sign-in is not set up on this server. Ask your administrator.</Text>
              </If>
            </If>
          </If>
        </If>
      </Glass>
    </View>
  );
}
