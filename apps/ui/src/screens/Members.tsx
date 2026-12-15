import { Text, View } from "nsh";
import { Menu, MenuItem, Switch } from "nsh/base";
import type { Member } from "../api";
import {
  absolute,
  act,
  actionsOf,
  addAdmin,
  addBusy,
  addEmail,
  addError,
  addName,
  addSend,
  adding,
  clockUtc,
  closeAdd,
  closeIssued,
  confirmPending,
  confirming,
  copyIssued,
  isMe,
  issued,
  loadMembers,
  memberList,
  memberQuery,
  membersError,
  membersLoading,
  minutesWords,
  openAdd,
  renaming,
  rowBusy,
  rowError,
  saveRename,
  scimManaged,
  SCIM_REASON,
  setRenameText,
  shown,
  submitAdd,
} from "../state/members";
import { go } from "../state/router";
import { can } from "../state/session";
import { narrow, touchMin } from "../state/shell";
import { Avatar } from "../ui/Avatar";
import { Button, FOCUS, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Card, Chip, Empty, Skeleton } from "../ui/Parts";
import { Page } from "../ui/Page";
import { ErrorLine } from "../ui/Text";
import { TC, TT } from "../ui/motion";
import { relative } from "./Ledger";

/** A labelled switch with a line of words under it. */
function SwitchRow(props: { label: string; hint?: string; checked: boolean; onChange: (on: boolean) => void; disabled?: boolean }) {
  return (
    <View class="flex-row items-start gap-4">
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{props.label}</Text>
        <If when={props.hint}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{props.hint ?? ""}</Text>
        </If>
      </View>
      <Switch
        checked={props.checked}
        disabled={props.disabled}
        onChange={({ checked }) => props.onChange(checked)}
        accessibilityLabel={props.label}
        class={`rounded-full ${FOCUS}`}
        trackClass={`h-6 w-10 justify-center rounded-full border border-control bg-surface-2 ${TC()} checked:border-accent-fill checked:bg-accent-fill`}
        thumbClass={`ml-0.5 h-5 w-5 rounded-full bg-text-2 ${TT()} checked:translate-x-4 checked:bg-on-accent`}
      />
    </View>
  );
}

function AddForm() {
  const link = () => memberList()?.magic_link === true;
  return (
    <Card>
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
        Add a member
      </Text>
      <Field label="Email address" value={addEmail()} onChange={(v) => addEmail.set(v)} onSubmit={() => void submitAdd()} placeholder="name@example.com" />
      <Field label="Name" value={addName()} onChange={(v) => addName.set(v)} onSubmit={() => void submitAdd()} placeholder="Optional. The start of the address is used." />
      <SwitchRow label="Admin" hint="Admins manage members, models and who can read what." checked={addAdmin()} onChange={(on) => addAdmin.set(on)} />
      <If when={link()}>
        <SwitchRow
          label="Email them a sign-in link"
          hint="They get a link that works once and lasts 15 minutes."
          checked={addSend()}
          onChange={(on) => addSend.set(on)}
        />
      </If>
      <ErrorLine message={addError()} />
      <View class="flex-row flex-wrap items-center gap-2">
        <Button label="Add to workspace" accessibilityLabel="Add this member" busy={addBusy()} onPress={() => void submitAdd()} />
        <TextButton label="Cancel" accessibilityLabel="Cancel adding a member" onPress={closeAdd} />
      </View>
    </Card>
  );
}

/** What each disabled action says, one line per reason. */
function Reasons(props: { member: Member }) {
  const lines = () => {
    const by = new Map<string, string[]>();
    for (const a of actionsOf(props.member)) {
      if (a.disabled && a.reason !== null) by.set(a.reason, [...(by.get(a.reason) ?? []), a.label]);
    }
    return [...by.entries()].map(([reason, labels]) => `${labels.join(" and ")} off. ${reason}`);
  };
  return (
    <Each of={lines()} key={(l) => l}>
      {(l) => <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{l()}</Text>}
    </Each>
  );
}

function ActionRow(props: { member: Member }) {
  const m = () => props.member;
  return (
    <View class="flex-row flex-wrap gap-2">
      <Each of={actionsOf(m())} key={(a) => a.id}>
        {(a) => (
          <Button
            label={a().label}
            accessibilityLabel={`${a().label} for ${m().name}`}
            variant="secondary"
            small
            disabled={a().disabled || rowBusy() !== null}
            onPress={() => act(m(), a().id)}
          />
        )}
      </Each>
    </View>
  );
}

/** On a phone the actions are one menu at the end of the row. */
function ActionMenu(props: { member: Member }) {
  const m = () => props.member;
  const trigger = (
    <View
      role="button"
      focusable
      accessibilityLabel={`Actions for ${m().name}`}
      style={{ minWidth: touchMin(32), minHeight: touchMin(32) }}
      class={`h-8 w-8 items-center justify-center rounded-(--radius-control) ${TC()} hover:bg-surface-2 ${FOCUS}`}
    >
      <Icon name="dots" tone="text-2" />
    </View>
  );
  return (
    <Menu
      align="end"
      offset={8}
      trigger={trigger}
      popupClass="w-60 max-w-full rounded-(--radius-card) border border-border bg-surface p-1 shadow-float dark:shadow-float-dark"
    >
      <Each of={actionsOf(m())} key={(a) => a.id}>
        {(a) => (
          <MenuItem
            disabled={a().disabled || rowBusy() !== null}
            accessibilityLabel={`${a().label} for ${m().name}`}
            onSelect={() => act(m(), a().id)}
            class="h-11 flex-row items-center gap-2 rounded-(--radius-control) px-3 hover:bg-surface-2 focus:bg-surface-2 disabled:opacity-50"
          >
            <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
              {a().label}
            </Text>
          </MenuItem>
        )}
      </Each>
    </Menu>
  );
}

/** The link just made for this person: shown once, with a copy button and when it stops working. */
function LinkCard(props: { member: Member }) {
  return (
    <If when={issued()?.id === props.member.id ? issued() : null}>
      {(l) => (
        <View class="gap-3 rounded-(--radius-control) border border-border bg-surface-2 p-3" role="group" accessibilityLabel="Sign-in link">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">Sign-in link for {l().name}</Text>
          <Field label="Sign-in link" hideLabel value={absolute(l().url)} onChange={() => undefined} disabled />
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
            It works once. It stops working {minutesWords(l().seconds)} ({clockUtc(l().expires_at)}). This is the only time it is shown. Send it only to {l().name}.
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button label="Copy link" icon="copy" small onPress={() => void copyIssued()} />
            <TextButton label="Done" accessibilityLabel="Done with the link" onPress={closeIssued} />
          </View>
        </View>
      )}
    </If>
  );
}

function Confirm(props: { member: Member }) {
  const c = () => (confirming()?.id === props.member.id ? confirming() : null);
  const words = () =>
    c()?.change === "admin"
      ? "This is you. Remove your own admin role?"
      : "This is you. Deactivate your own account? You will be signed out.";
  return (
    <If when={c()}>
      <View class="gap-2 rounded-(--radius-control) border border-warn/40 bg-warn-soft p-3" role="group" accessibilityLabel="Confirm a change to your own account">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{words()}</Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button label="Yes, change it" small variant="secondary" busy={rowBusy() === props.member.id} onPress={() => confirmPending(props.member)} />
          <TextButton label="Cancel" accessibilityLabel="Cancel the change" onPress={() => confirming.set(null)} />
        </View>
      </View>
    </If>
  );
}

function RenameRow(props: { member: Member }) {
  const r = () => (renaming()?.id === props.member.id ? renaming() : null);
  return (
    <If when={r()}>
      {(rr) => (
        <View class="gap-2">
          <Field
            label={`New name for ${props.member.name}`}
            hideLabel
            value={rr().text}
            onChange={setRenameText}
            onSubmit={() => void saveRename(props.member)}
          />
          <View class="flex-row flex-wrap items-center gap-2">
            <Button label="Save name" small busy={rowBusy() === props.member.id} onPress={() => void saveRename(props.member)} />
            <TextButton label="Cancel" accessibilityLabel="Cancel renaming" onPress={() => renaming.set(null)} />
          </View>
        </View>
      )}
    </If>
  );
}

function Row(props: { member: Member }) {
  const m = () => props.member;
  const seen = () => (m().last_sign_in === null ? "Never signed in" : `Last sign-in ${relative(m().last_sign_in ?? "")}`);
  return (
    <Card class="gap-3" >
      <View class="flex-row items-start gap-3">
        <Avatar name={m().name} size={36} />
        <View class="min-w-0 flex-1 gap-1">
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" style={{ numberOfLines: 1 }}>
            {m().name}
          </Text>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 1 }}>
            {m().email ?? "No email address"}
          </Text>
          <View class="flex-row flex-wrap items-center gap-2 pt-1">
            <If when={m().admin}>
              <Chip label="Admin" tone="accent" />
            </If>
            <If when={m().pending && m().active}>
              <Chip label="Pending" />
            </If>
            <If when={!m().active}>
              <Chip label="Deactivated" tone="warn" />
            </If>
            <If when={isMe(m())}>
              <Chip label="You" />
            </If>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{seen()}</Text>
          </View>
        </View>
        <If when={narrow()}>
          <ActionMenu member={m()} />
        </If>
      </View>
      <If when={!narrow()}>
        <ActionRow member={m()} />
      </If>
      <Reasons member={m()} />
      <RenameRow member={m()} />
      <Confirm member={m()} />
      <ErrorLine message={rowError()?.id === m().id ? (rowError()?.text ?? null) : null} />
      <LinkCard member={m()} />
    </Card>
  );
}

/** Settings > Members (spec 0208): who is in the workspace, who administers it, and how a person gets in. Admins only. */
export function Members() {
  if (can("admin")) void loadMembers();
  const count = () => shown().length;
  return (
    <Page
      eyebrow="Settings"
      title="Members"
      description="People who can sign in to this workspace, and who administers it."
      actions={
        <If when={can("admin") && memberList() !== null && !adding()}>
          <Button label="Add member" icon="plus" variant="secondary" disabled={scimManaged()} onPress={openAdd} />
        </If>
      }
    >
      <If
        when={can("admin") && membersError() !== "Only admins can see or change members."}
        else={
          <Empty icon="lock" title="This page isn't available">
            <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Only workspace admins can see or change members.</Text>
            <View class="mt-4">
              <Button label="Back to Ask" variant="secondary" onPress={() => go({ screen: "ask", branch: null })} />
            </View>
          </Empty>
        }
      >
        <If when={scimManaged()}>
          <View class="flex-row items-start gap-2 px-1">
            <View class="pt-0.5">
              <Icon name="lock" tone="text-2" />
            </View>
            <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
              Your identity provider adds, renames and deactivates people. {SCIM_REASON}
            </Text>
          </View>
        </If>
        <If when={adding()}>
          <AddForm />
        </If>
        <If when={memberList() !== null}>
          <Field label="Search members" hideLabel value={memberQuery()} onChange={(v) => memberQuery.set(v)} placeholder="Search by name or email" />
        </If>
        <ErrorLine message={membersError()} onRetry={() => void loadMembers()} />
        <If when={memberList() === null && membersError() === null}>
          <Skeleton rows={3} />
        </If>
        <If when={memberList() !== null && count() === 0}>
          <Empty icon="users" title={memberQuery().trim() === "" ? "No members yet" : "No one matches"}>
            <Text class="text-center text-(length:--fs-ui) leading-(--lh-ui) text-text-2">
              {memberQuery().trim() === "" ? "Add the first person with Add member." : "Try a different name or address."}
            </Text>
          </Empty>
        </If>
        <Each of={shown()} key={(m) => m.id}>
          {(m) => <Row member={m()} />}
        </Each>
        <If when={membersLoading() && memberList() !== null}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Updating...</Text>
        </If>
      </If>
    </Page>
  );
}
