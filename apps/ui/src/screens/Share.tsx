import { Scroll, Text, View, windowSize } from "nsh";
import type { InputRef } from "nsh";
import { Button as BaseButton, Input, Popover, Sheet } from "nsh/base";
import type { ThreadPerson } from "../api";
import { me } from "../state/session";
import { add, busyPerson, closeShare, openShare, query, remove, results, search, searching, shareError, sharing } from "../state/share";
import { current } from "../state/thread";
import { composition } from "../state/composing";
import { Button, FOCUS, IconButton } from "../ui/Button";
import { fieldText, touchMin } from "../state/shell";
import { Icon } from "../ui/Icon";
import { Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";
import { LAYOUT } from "../ui/tokens";
import { TC } from "../ui/motion";

const ROLE_WORDS = { owner: "Owner", participant: "Participant", viewer: "Viewer" } as const;

function Avatar(props: { name: string }) {
  return (
    <View class="h-8 w-8 items-center justify-center rounded-full bg-accent-soft">
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-accent">{(props.name.charAt(0) || "?").toUpperCase()}</Text>
    </View>
  );
}

function Member(props: { person: ThreadPerson; mayRemove: boolean }) {
  const p = () => props.person;
  const name = () => p().display_name ?? p().person;
  const you = () => p().person === me()?.person;
  return (
    <View class="min-h-10 flex-row items-center gap-3 py-1" accessibilityLabel={`${name()}, ${ROLE_WORDS[p().role]}`} role="group">
      <Avatar name={name()} />
      <View class="flex-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
          {you() ? `${name()} (you)` : name()}
        </Text>
      </View>
      <View class={`h-6 items-center justify-center self-center rounded-full px-2 ${p().role === "owner" ? "bg-accent-soft" : "bg-surface-2"}`}>
        <Text class={`text-(length:--fs-meta) leading-(--lh-meta) ${p().role === "owner" ? "text-accent" : "text-text-2"}`}>{ROLE_WORDS[p().role]}</Text>
      </View>
      <If when={props.mayRemove && p().role !== "owner"}>
        <IconButton
          icon="close"
          label={`Remove ${name()}`}
          disabled={busyPerson() !== null}
          onPress={() => void remove(p().person)}
        />
      </If>
    </View>
  );
}

function Result(props: { person: string; name: string }) {
  const busy = () => busyPerson() === props.person;
  const small = (role: "viewer" | "participant", label: string) => (
    <Button
      label={label}
      variant="secondary"
      small
      busy={busy()}
      disabled={busyPerson() !== null}
      accessibilityLabel={`Add ${props.name} as ${role}`}
      onPress={() => void add(props.person, role)}
    />
  );
  return (
    <View class="min-h-12 flex-row items-center gap-3 py-1">
      <Avatar name={props.name} />
      <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
        {props.name}
      </Text>
      {small("viewer", "Viewer")}
      {small("participant", "Participant")}
    </View>
  );
}

/** The panel's content, shared by the popover (wide) and the bottom sheet (phones). */
function PanelContent() {
  let input: InputRef | undefined;
  const ime = composition();
  const owner = () => current()?.role === "owner";
  const people = () => current()?.people ?? [];
  const inThread = () => new Set(people().map((p) => p.person));
  const found = () => results().filter((r) => !inThread().has(r.id));
  return (
    <View class="gap-4 p-4">
      <View class="gap-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          Share this conversation
        </Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
          {owner()
            ? "Viewers can read it. Participants can read it and ask in it. Answers that rely on knowledge someone isn't cleared for stay hidden from them."
            : "Only the person who started this conversation can change who is in it."}
        </Text>
      </View>
      <If when={owner()}>
        <View class="gap-2">
          <View class="h-9 flex-row items-center gap-2 rounded-(--radius-control) border border-control bg-surface px-3 focus-within:border-accent">
            <Icon name="search" tone="text-2" />
            <Input
              ref={input}
              accessibilityLabel="Search people"
              placeholder="Search people"
              value={query()}
              onChange={({ value }) => search(value)}
              onCompositionChange={ime.onCompositionChange}
              class={`min-w-0 flex-1 bg-transparent ${fieldText()} text-text placeholder:text-text-2`}
            />
          </View>
          <View style={{ maxHeight: 220 }}>
            <Scroll>
              <View class="gap-0">
                <If when={searching() && results().length === 0}>
                  <Skeleton rows={1} />
                </If>
                <Each of={found()} key={(r) => r.id}>
                  {(r) => <Result person={r().id} name={r().display_name} />}
                </Each>
                <If when={!searching() && found().length === 0}>
                  <Text class="py-2 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                    {query().trim() === "" ? "No one else to add." : `No one matches "${query().trim()}".`}
                  </Text>
                </If>
              </View>
            </Scroll>
          </View>
        </View>
      </If>
      <View class="gap-1 border-t border-border pt-3">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">In this conversation</Text>
        <Each of={people()} key={(p) => p.person}>
          {(p) => <Member person={p()} mayRemove={owner()} />}
        </Each>
      </View>
      <ErrorLine message={shareError()} />
    </View>
  );
}

/** The Share button of the thread header: a popover under it, or a bottom sheet on a phone. */
export function ShareControl() {
  const narrow = () => windowSize().width < LAYOUT.overlayBelow;
  const owner = () => current()?.role === "owner";
  const label = () => (owner() ? "Share" : "People");
  const trigger = (
    <View
      role="button"
      focusable
      accessibilityLabel={label()}
      class={`h-8 flex-row items-center gap-2 rounded-(--radius-control) border border-control bg-surface px-3 ${TC()} hover:bg-surface-2 ${FOCUS}`}
    >
      <Icon name={owner() ? "share" : "users"} tone="text" />
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{label()}</Text>
    </View>
  );
  return (
    <>
      <If when={!narrow()}>
        <Popover
          open={sharing()}
          onOpenChange={(e) => {
            if (e.open) {
              if (!sharing()) openShare();
            } else closeShare();
          }}
          placement="bottom"
          align="end"
          offset={8}
          trigger={trigger}
          popupClass="w-[400px] rounded-(--radius-card) border border-border bg-surface shadow-float dark:shadow-float-dark"
        >
          <PanelContent />
        </Popover>
      </If>
      <If when={narrow()}>
        <BaseButton
          onPress={openShare}
          accessibilityLabel={label()}
          style={{ minHeight: touchMin(32), minWidth: touchMin(32) }}
          class={`h-8 flex-row items-center gap-2 rounded-(--radius-control) border border-control bg-surface px-3 hover:bg-surface-2 ${FOCUS}`}
        >
          <Icon name={owner() ? "share" : "users"} tone="text" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{label()}</Text>
        </BaseButton>
        <Sheet
          open={sharing()}
          side="bottom"
          onOpenChange={(e) => {
            if (e.open) {
              if (!sharing()) openShare();
            } else closeShare();
          }}
          popupClass="w-full rounded-t-card border-t border-border bg-surface"
          backdropClass="bg-text/40"
        >
          <PanelContent />
        </Sheet>
      </If>
    </>
  );
}
