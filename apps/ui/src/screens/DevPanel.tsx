import { openUrl, Scroll, Text, View, windowSize } from "nsh";
import { BlockEditor } from "../ui/BlockEditor";
import { Sheet, Switch } from "nsh/base";
import type { DevRequest, DevStatus } from "../api";
import {
  activeCanary,
  backToNormal,
  cancelRequest,
  canaryBusy,
  canaryError,
  CARRIES,
  closePanel,
  currentRoute,
  description,
  devOpen,
  fileError,
  fileRequest,
  filed,
  filing,
  hasDevAccess,
  loadRequests,
  NO_SCREENSHOT,
  reloadNeeded,
  reloadNow,
  requests,
  requestsError,
  requestsStatus,
  title,
  tryBuild,
} from "../state/dev";
import { Button, IconButton, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Callout, Chip, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";

const STATUS: Record<DevStatus, { label: string; tone: "neutral" | "accent" | "warn" }> = {
  queued: { label: "Waiting to start", tone: "neutral" },
  dispatched: { label: "Sent to CI", tone: "accent" },
  failed: { label: "Failed", tone: "warn" },
  cancelled: { label: "Cancelled", tone: "neutral" },
  opened: { label: "Pull request open", tone: "accent" },
  check_failed: { label: "Checks failed", tone: "warn" },
  refused: { label: "Refused", tone: "warn" },
};

const when = (iso: string): string => iso.slice(0, 16).replace("T", " ");
const safeLink = (u: string | null): string | null => (u !== null && /^https:\/\/[^\s]+$/.test(u) ? u : null);

function RequestRow(props: { r: DevRequest }) {
  const r = () => props.r;
  const st = () => STATUS[r().status] ?? { label: r().status, tone: "neutral" as const };
  const live = () => r().status === "queued" || r().status === "dispatched";
  return (
    <View class="gap-2 rounded-(--radius-card) border border-border bg-surface p-3" role="group" accessibilityLabel={`Request: ${r().title}`}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="min-w-32 flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{r().title}</Text>
        <Chip label={st().label} tone={st().tone} />
      </View>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 3 }}>
        {r().description}
      </Text>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`${when(r().created_at)}${r().route ? ` · ${r().route}` : ""}${r().branch ? ` · ${r().branch}` : ""}`}</Text>
      <If when={r().reason}>
        {(why) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-warn">{why()}</Text>}
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={safeLink(r().pull_request_url)}>
          {(u) => (
            <Button
              label="Open pull request"
              icon="branch"
              variant="secondary"
              small
              accessibilityLabel={`Open the pull request for ${r().title}`}
              onPress={() => void openUrl(u()).catch(() => undefined)}
            />
          )}
        </If>
        <If when={r().canary_id}>
          {(id) => (
            <If
              when={activeCanary() === id()}
              else={
                <Button
                  label="Try this build"
                  small
                  busy={canaryBusy() === id()}
                  accessibilityLabel={`Try this build: ${r().title}`}
                  onPress={() => void tryBuild(id())}
                />
              }
            >
              <Button
                label="Back to normal"
                small
                variant="secondary"
                busy={canaryBusy() === "normal"}
                accessibilityLabel={`Back to normal: ${r().title}`}
                onPress={() => void backToNormal()}
              />
            </If>
          )}
        </If>
        <If when={live()}>
          <TextButton label="Cancel request" meta accessibilityLabel={`Cancel request: ${r().title}`} onPress={() => void cancelRequest(r().id)} />
        </If>
      </View>
    </View>
  );
}

function Form() {
  return (
    <View class="gap-4" role="group" accessibilityLabel="Describe a change">
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
        Describe a change to this app. A coding agent works on it in a branch and opens a pull request that a person reviews. Nothing changes for anyone else until it is merged.
      </Text>
      <Field label="Title" value={title()} onChange={(v) => title.set(v)} placeholder="Short name for the change" />
      <BlockEditor label="What should change" value={description()} onChange={(v) => description.set(v)} placeholder="What you see now, and what you want instead" />
      <View class="gap-2 rounded-(--radius-control) bg-surface-2 p-3" role="group" accessibilityLabel="What is sent">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text">What is sent</Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{CARRIES}</Text>
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{`This page: ${currentRoute()}`}</Text>
        <View class="flex-row items-center gap-3 pt-1">
          <Switch
            checked={false}
            disabled
            accessibilityLabel="Attach a screenshot (not available)"
            class="rounded-full opacity-60"
            trackClass="h-6 w-10 justify-center rounded-full border border-border bg-surface-2 checked:bg-accent-fill"
            thumbClass="ml-0.5 h-5 w-5 rounded-full bg-text-2 checked:translate-x-4"
          />
          <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{NO_SCREENSHOT}</Text>
        </View>
      </View>
      <ErrorLine message={fileError()} />
      <If when={filed()}>
        {(f) => (
          <View class="flex-row items-start gap-2">
            <View class="pt-0.5">
              <Icon name="check" tone="ok" />
            </View>
            <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{f()}</Text>
          </View>
        )}
      </If>
      <View class="flex-row">
        <Button label="Send request" busy={filing()} onPress={() => void fileRequest()} />
      </View>
    </View>
  );
}

function Mine() {
  return (
    <View class="gap-3" role="group" accessibilityLabel="My requests">
      <View class="flex-row items-center gap-2">
        <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
          My requests
        </Text>
        <TextButton label="Refresh" icon="retry" meta onPress={() => void loadRequests()} />
      </View>
      <ErrorLine message={requestsError()} />
      <ErrorLine message={canaryError()} />
      <If when={reloadNeeded()}>
        <Callout tone="warn" icon="retry" title="Reload to finish switching">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">The switch is made, but this window could not reload itself. Reload the page.</Text>
          <View class="pt-1">
            <TextButton label="Try reloading" onPress={reloadNow} />
          </View>
        </Callout>
      </If>
      <If when={requestsStatus() === "loading" && requests().length === 0}>
        <Skeleton rows={1} />
      </If>
      <If when={requestsStatus() === "ready" && requests().length === 0}>
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">You have not asked for a change yet.</Text>
      </If>
      <Each of={requests()} key={(r) => r.id}>
        {(r) => <RequestRow r={r()} />}
      </Each>
    </View>
  );
}

/** The dev panel: a sheet at the right, opened from the shell's dev button. Only people with dev access get it. */
export function DevPanel() {
  const width = () => Math.min(460, windowSize().width);
  return (
    <If when={hasDevAccess()}>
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
            <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
              Request a change
            </Text>
            <IconButton icon="close" label="Close dev panel" onPress={closePanel} />
          </View>
          <Scroll class="flex-1">
            <View class="gap-6 p-4 pb-12">
              <Form />
              <Mine />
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
          <Text class="min-w-40 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-warn">
            {`You are trying a test build (${id()}). Only you see it. Everyone else has the normal app.`}
          </Text>
          <Button label="Back to normal" small variant="secondary" busy={canaryBusy() === "normal"} onPress={() => void backToNormal()} />
        </View>
      )}
    </If>
  );
}
