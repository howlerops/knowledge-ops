// Settings > Local mods (spec 0120): the list with a switch per mod, the kill switch, the approval
// warning, what each mod drew, what was left out, what was refused. And the persistent marker.

import { Scroll, Text, View } from "nsh";
import { Switch } from "nsh/base";
import { go } from "../state/router";
import { Button, FOCUS } from "../ui/Button";
import { Callout, Card, Chip, Column, Empty } from "../ui/Parts";
import { TC, TT } from "../ui/motion";
import { LOCAL_MODS_AVAILABLE } from "./build";
import { describeCapability } from "./capabilities";
import type { ModView } from "./manager";
import { blockedMessage } from "./policy";
import { ModTree } from "./render";
import { cancelReview, confirmReview, killMods, modsSnapshot, pressInMod, resumeMods, reviewMod, reviewing, runMod, toggleMod } from "./state";

const META = "text-(length:--fs-meta) leading-(--lh-meta) text-text-2";
const UI = "text-(length:--fs-ui) leading-(--lh-ui)";

/** The strip at the top of the app while any local mod is running. Nothing at all when none is. */
export function LocalModsMarker() {
  return (
    <If when={LOCAL_MODS_AVAILABLE && modsSnapshot().anyRunning}>
      <View class="flex-row items-center gap-3 border-b border-border bg-accent-soft px-4 py-1" role="group" accessibilityLabel="Local mods on">
        <Text class={`flex-1 ${META} font-medium text-accent`}>Local mods on</Text>
        <Button label="Manage" small variant="ghost" onPress={() => go({ screen: "settings", branch: null, section: "mods" })} />
      </View>
    </If>
  );
}

function Warning() {
  return (
    <If when={reviewing()}>
      {(r) => (
        <Callout tone="warn" icon="alert" title={r().warning.title}>
          <View class="gap-3">
            <Text class={`${UI} font-medium text-text`}>{r().warning.subject}</Text>
            <Each of={r().warning.paragraphs}>{(p) => <Text class={`${UI} text-text`}>{p()}</Text>}</Each>
            <Text class={`${UI} font-medium text-text`}>What it declares (the most it can do through the app):</Text>
            <Each of={r().warning.limit}>{(l) => <Text class={`${UI} text-text`}>{`- ${l()}`}</Text>}</Each>
            <If when={r().warning.added.length > 0}>
              <Text class={`${UI} font-medium text-warn`}>New since you last approved it:</Text>
              <Each of={r().warning.added}>{(l) => <Text class={`${UI} text-warn`}>{`- ${l()}`}</Text>}</Each>
            </If>
            <View class="flex-row gap-2">
              <Button label={r().warning.actions.cancel} variant="secondary" onPress={cancelReview} />
              <Button label={r().warning.actions.load} onPress={() => void confirmReview()} />
            </View>
          </View>
        </Callout>
      )}
    </If>
  );
}

function ModSwitch(props: { mod: ModView }) {
  return (
    <Switch
      checked={props.mod.enabled}
      onChange={({ checked }) => void toggleMod(props.mod.key, checked)}
      accessibilityLabel={`${props.mod.title} on or off`}
      class={`rounded-full ${FOCUS}`}
      trackClass={`h-6 w-10 justify-center rounded-full border border-control bg-surface-2 ${TC()} checked:border-accent-fill checked:bg-accent-fill`}
      thumbClass={`ml-0.5 h-5 w-5 rounded-full bg-text-2 ${TT()} checked:translate-x-4 checked:bg-on-accent`}
    />
  );
}

function ModCard(props: { mod: ModView }) {
  const m = () => props.mod;
  const refused = () => m().audit.filter((a) => a.outcome === "refused");
  return (
    <Card>
      <View class="flex-row items-start gap-3">
        <View class="flex-1 gap-1">
          <Text class={`${UI} font-semibold text-text`}>{m().title}</Text>
          <If when={m().manifest}>
            {(mf) => <Text class={META}>{`${mf().name} ${mf().version} by ${mf().author}, a ${mf().place}`}</Text>}
          </If>
        </View>
        <If when={m().status !== "invalid" && m().status !== "needs_approval"}>
          <ModSwitch mod={m()} />
        </If>
      </View>
      <If when={m().status === "invalid"}>
        <Callout tone="danger" icon="alert" title="This mod's mod.json is refused">
          <Each of={m().errors}>{(e) => <Text class={`${UI} text-text`}>{e()}</Text>}</Each>
        </Callout>
      </If>
      <If when={m().manifest}>
        {(mf) => (
          <View class="gap-1">
            <Text class={META}>It declares (the limit of what it can do through the app):</Text>
            <If when={mf().capabilities.length === 0} else={<Each of={mf().capabilities}>{(c) => <Text class={`${UI} text-text`}>{`- ${describeCapability(c())}`}</Text>}</Each>}>
              <Text class={`${UI} text-text`}>- Nothing. It can only draw in its own panel.</Text>
            </If>
          </View>
        )}
      </If>
      <If when={m().status === "needs_approval"}>
        <View class="flex-row items-center gap-3">
          <Chip label={m().approval?.kind === "grown" ? "Asks for more" : "Not loaded yet"} tone="warn" />
          <Button label={m().approval?.kind === "grown" ? "Review the new list" : "Review and load"} accessibilityLabel={`Review ${m().title}`} onPress={() => reviewMod(m().key)} />
        </View>
      </If>
      <If when={m().error}>
        {(e) => (
          <Callout tone="danger" icon="alert" title="This mod has an error (only you see this)">
            <Text class={`${UI} text-text`}>{e()}</Text>
          </Callout>
        )}
      </If>
      <If when={m().issues.length > 0}>
        <View class="gap-1">
          <Text class={META}>Left out of what it drew:</Text>
          <Each of={m().issues}>{(i) => <Text class={META}>{`${i().path}: ${i().message}`}</Text>}</Each>
        </View>
      </If>
      <If when={refused().length > 0}>
        <View class="gap-1" accessibilityLabel="Refused calls">
          <Text class={`${META} font-medium text-warn`}>{`${refused().length} call(s) refused (they never reached the app):`}</Text>
          <Each of={refused().slice(-3)}>{(a) => <Text class={META}>{`${a().fn}: ${a().code}`}</Text>}</Each>
        </View>
      </If>
      <If when={m().status === "running" && m().manifest?.place === "command"}>
        <Button label="Run" accessibilityLabel={`Run ${m().title}`} variant="secondary" onPress={() => void runMod(m().key)} />
      </If>
      <If when={m().tree}>
        {(t) => (
          <View class="gap-2 rounded-(--radius-control) border border-border p-3" accessibilityLabel={`Panel of ${m().title}`}>
            <ModTree tree={t()} onEvent={(id, v) => void pressInMod(m().key, id, v)} />
          </View>
        )}
      </If>
    </Card>
  );
}

/** The body of Settings > Local mods. */
export function ModsScreen() {
  const s = () => modsSnapshot();
  return (
    <Scroll class="flex-1">
      <Column class="gap-4 pb-12 pt-6">
        <View class="gap-2">
          <Text class="text-(length:--fs-h2) leading-(--lh-h2) font-semibold text-text" role="header">Local mods</Text>
          <Text class={`${UI} text-text-2`}>
            Small programs that change how this app looks or works on this device. Each one can use only what it declares and you approved.
          </Text>
        </View>
        <If when={blockedMessage(s().blocked)} else={null}>
          {(msg) => (
            <Callout tone={s().blocked === "org_off" ? "warn" : "neutral"} icon="alert" title={s().blocked === "killed" ? "Local mods are off on this device" : "Local mods are not available"}>
              <Text class={`${UI} text-text`}>{msg()}</Text>
            </Callout>
          )}
        </If>
        <If when={s().visible}>
          <View class="flex-row items-center gap-3">
            <If
              when={s().killed}
              else={<Button label="Turn all local mods off" variant="secondary" accessibilityLabel="Turn all local mods off" onPress={() => void killMods()} />}
            >
              <Button label="Turn local mods back on" accessibilityLabel="Turn local mods back on" onPress={() => void resumeMods()} />
            </If>
          </View>
          <If when={s().storageError}>
            {(e) => <Text class={`${UI} text-warn`}>{e()}</Text>}
          </If>
          <Warning />
          <If when={s().mods.length > 0} else={<Empty icon="panel" title="No local mods found">{<Text class={`${UI} text-text-2`}>Nothing is installed on this device.</Text>}</Empty>}>
            <Each of={s().mods} key={(m) => m.key}>{(m) => <ModCard mod={m()} />}</Each>
          </If>
        </If>
      </Column>
    </Scroll>
  );
}
