import { effect, keymap, safeArea, Scroll, Text, untracked, View, windowSize } from "nsh";
import type { ViewRef } from "nsh";
import { Button as BaseButton, Sheet } from "nsh/base";
import {
  activeCanary,
  backToNormal,
  canaryBusy,
  canaryError,
  cancelPointing,
  canRequest,
  CATCHER,
  closePanel,
  devOpen,
  hasDevAccess,
  highlighted,
  isEngineer,
  isOperator,
  loadRequests,
  newItems,
  NOTIFICATION_WORDS,
  pointAt,
  pointing,
  POINTING_BAR,
  reloadNeeded,
  reloadNow,
  requests,
  requestsError,
  requestsStatus,
  scope,
  setScope,
  showRequest,
  showTab,
  shownTab,
  syncUnread,
} from "../state/dev";
import { Button, FOCUS, IconButton, TextButton } from "../ui/Button";
import { Icon } from "../ui/Icon";
import { TC } from "../ui/motion";
import { Callout, Skeleton } from "../ui/Parts";
import { DevChoice as Segmented } from "./DevChoice";
import { ErrorLine } from "../ui/Text";
import { NewRequest } from "./DevForm";
import { People } from "./DevPeople";
import { RequestCard } from "./DevRequestCard";

const meta = "text-(length:--fs-meta) leading-(--lh-meta)";
const ui = "text-(length:--fs-ui) leading-(--lh-ui)";

/** Where each card is, so "New" can scroll to it. */
const cards = new Map<string, ViewRef>();

/** What happened since the person last looked (0222 rule 21): a tap scrolls to that request. */
function NewForYou() {
  const jump = (id: string) => {
    showRequest(id);
    const ref = cards.get(id);
    if (ref) ref.reveal({ vertical: "start" });
    else if (isEngineer() && scope() === "mine") setScope("all");
  };
  return (
    <If when={newItems().length > 0}>
      <View class="gap-2" role="group" accessibilityLabel="New">
        <Text class={`${ui} font-semibold text-text`} role="header">
          New
        </Text>
        <Each of={newItems()} key={(n) => n.id}>
          {(n) => (
            <BaseButton
              onPress={() => jump(n().request_id)}
              accessibilityLabel={`${NOTIFICATION_WORDS[n().kind] ?? "Updated"}: ${n().title}`}
              class={`flex-row items-center gap-3 rounded-(--radius-control) bg-accent-soft px-3 py-2 ${TC()} hover:opacity-90 ${FOCUS}`}
              style={{ minHeight: 44 }}
            >
              <View class="min-w-0 flex-1">
                <Text class={`${meta} font-medium text-accent`}>{NOTIFICATION_WORDS[n().kind] ?? "Updated"}</Text>
                <Text class={`${ui} text-text`} style={{ numberOfLines: 2 }}>
                  {n().title}
                </Text>
              </View>
              <Icon name="chevron-right" tone="text-2" size={18} />
            </BaseButton>
          )}
        </Each>
      </View>
    </If>
  );
}

function RequestList() {
  // A request reached from "New" after the list loaded (Everyone's, for an engineer) is scrolled to as well.
  effect(() => {
    const id = highlighted();
    const list = requests();
    if (!id || !list.some((r) => r.id === id)) return;
    untracked(() => setTimeout(() => cards.get(id)?.reveal({ vertical: "start" }), 50));
  });
  const heading = () => (isEngineer() && scope() === "all" ? "Everyone's requests" : "My requests");
  return (
    <View class="gap-3" role="group" accessibilityLabel={heading()}>
      <View class="flex-row items-center gap-2">
        <Text class={`flex-1 ${ui} font-semibold text-text`} role="header">
          {heading()}
        </Text>
        <TextButton label="Refresh" icon="retry" meta onPress={() => void loadRequests()} />
      </View>
      <If when={isEngineer()}>
        <Segmented
          label="Whose requests"
          items={[
            { id: "mine", label: "Mine" },
            { id: "all", label: "Everyone's" },
          ]}
          value={scope()}
          onChange={(id) => setScope(id as "mine" | "all")}
        />
      </If>
      <ErrorLine message={requestsError()} />
      <ErrorLine message={canaryError()} />
      <If when={reloadNeeded()}>
        <Callout tone="warn" icon="retry" title="Reload to finish switching">
          <Text class={`${ui} text-text`}>The switch is made, but this window could not reload itself. Reload the page.</Text>
          <View class="pt-1">
            <TextButton label="Try reloading" onPress={reloadNow} />
          </View>
        </Callout>
      </If>
      <If when={requestsStatus() === "loading" && requests().length === 0}>
        <Skeleton rows={1} />
      </If>
      <If when={requestsStatus() === "ready" && requests().length === 0}>
        <Text class={`${ui} text-text-2`}>{scope() === "all" && isEngineer() ? "Nobody has asked for a change yet." : "You have not asked for a change yet."}</Text>
      </If>
      <Each of={requests()} key={(r) => r.id}>
        {(r) => (
          <View
            ref={(v: ViewRef) => {
              cards.set(r().id, v);
            }}
          >
            <RequestCard r={r()} />
          </View>
        )}
      </Each>
    </View>
  );
}

/** While pointing: the next tap on the app is caught here, not passed on, and what is under it is recorded. */
function PointingBar() {
  keymap.bind("escape", cancelPointing, { scope: "app", when: "always" });
  return (
    <View class="absolute inset-0">
      <View role="button" onPress={(e) => pointAt(e.pagePosition.x, e.pagePosition.y)} accessibilityLabel={CATCHER} class="absolute inset-0 bg-accent/5" />
      <View
        class="absolute inset-x-3 flex-row items-center gap-3 rounded-(--radius-card) border border-border bg-surface px-4 py-2 shadow-float dark:shadow-float-dark"
        style={{ bottom: Math.max(12, Math.round(safeArea().bottom) + 12) }}
        role="group"
        accessibilityLabel={POINTING_BAR}
      >
        <Icon name="search" tone="accent" />
        <Text class={`min-w-0 flex-1 ${ui} text-text`}>Tap the part of the app you mean.</Text>
        <Button label="Cancel" variant="secondary" small accessibilityLabel="Cancel pointing" onPress={cancelPointing} />
      </View>
    </View>
  );
}

/** The dev panel: a sheet at the right, opened from the shell's dev button. Only people with dev access get it. */
export function DevPanel() {
  effect(syncUnread);
  const width = () => Math.min(460, windowSize().width);
  const heading = () => (shownTab() === "people" ? "Who can use the dev panel" : "Request a change");
  return (
    <If when={hasDevAccess()}>
      <If when={pointing()}>
        <PointingBar />
      </If>
      <Sheet
        open={devOpen()}
        side="right"
        onOpenChange={(e) => {
          if (!e.open) closePanel();
        }}
        popupClass="h-full"
        backdropClass="bg-text/40"
      >
        <View class="h-full border-l border-border bg-surface" style={{ width: width() }} role="region" accessibilityLabel="Dev panel">
          <View class="h-14 flex-row items-center gap-2 border-b border-border pl-4 pr-2">
            <Text class={`flex-1 ${ui} font-semibold text-text`} role="header" style={{ numberOfLines: 1 }}>
              {heading()}
            </Text>
            <IconButton icon="close" label="Close dev panel" onPress={closePanel} />
          </View>
          <Scroll class="flex-1">
            <View class="gap-6 p-4 pb-12">
              <If when={isOperator() && canRequest()}>
                <Segmented
                  label="Dev panel parts"
                  items={[
                    { id: "requests", label: "Requests" },
                    { id: "people", label: "People" },
                  ]}
                  value={shownTab()}
                  onChange={(id) => showTab(id as "requests" | "people")}
                />
              </If>
              <If when={shownTab() === "requests"} else={<People />}>
                <NewForYou />
                <NewRequest />
                <RequestList />
              </If>
            </View>
          </Scroll>
        </View>
      </Sheet>
    </If>
  );
}

/** The way back, always on screen while a canary build runs. */
export function CanaryBanner() {
  return (
    <If when={activeCanary()}>
      {(id) => (
        <View
          class="flex-row flex-wrap items-center gap-x-3 gap-y-1 border-b border-warn/40 bg-warn-soft px-4 py-2"
          role="group"
          accessibilityLabel="Test build in use"
        >
          <Icon name="alert" tone="warn" />
          <Text class={`min-w-40 flex-1 ${ui} text-warn`}>
            {`You are trying a test build (${id()}). Only you see it. Everyone else has the normal app.`}
          </Text>
          <Button label="Back to normal" small variant="secondary" busy={canaryBusy() === "normal"} onPress={() => void backToNormal()} />
        </View>
      )}
    </If>
  );
}
