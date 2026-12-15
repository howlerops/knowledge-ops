// Who may use the dev panel (spec 0223): the operator adds a person by workspace and email as a Shaper or an
// Engineer, sets their monthly builds, changes or removes them, and reads every change. People set in the server
// settings are shown with no controls.

import { signal, Text, View } from "nsh";
import type { DevAccessEntry, DevRole } from "../api";
import {
  accessError,
  addPerson,
  BAD_RUNS,
  changePerson,
  changes,
  changeWords,
  parseRuns,
  people,
  peopleError,
  peopleStatus,
  removePerson,
  ROLE_LINES,
  ROLE_WORDS,
} from "../state/dev";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { Chip, Skeleton } from "../ui/Parts";
import { DevChoice as Segmented } from "./DevChoice";
import { ErrorLine } from "../ui/Text";

const meta = "text-(length:--fs-meta) leading-(--lh-meta)";
const ui = "text-(length:--fs-ui) leading-(--lh-ui)";
const ROLES = [
  { id: "shaper", label: "Shaper" },
  { id: "engineer", label: "Engineer" },
];

function RolePicker(props: { value: DevRole; onChange: (r: DevRole) => void }) {
  return (
    <View class="gap-2">
      <Text class={`${meta} font-medium text-text-2`}>Role</Text>
      <Segmented label="Role" items={ROLES} value={props.value} onChange={(id) => props.onChange(id as DevRole)} />
      <Text class={`${meta} ${props.value === "shaper" ? "text-text" : "text-text-2"}`}>{ROLE_LINES.shaper}</Text>
      <Text class={`${meta} ${props.value === "engineer" ? "text-text" : "text-text-2"}`}>{ROLE_LINES.engineer}</Text>
    </View>
  );
}

function AddPerson() {
  const open = signal(false);
  const slug = signal("");
  const email = signal("");
  const role = signal<DevRole>("shaper");
  const runs = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);
  const reset = () => {
    slug.set("");
    email.set("");
    role.set("shaper");
    runs.set("");
    error.set(null);
  };
  const add = async () => {
    const s = slug().trim();
    const e = email().trim();
    if (s === "") return error.set("That workspace does not exist.");
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(e)) return error.set("That email address does not look right.");
    const n = parseRuns(runs());
    if (n === "bad") return error.set(BAD_RUNS);
    busy.set(true);
    error.set(null);
    try {
      await addPerson({ tenant_slug: s, email: e, role: role(), monthly_runs: n });
      reset();
      open.set(false);
    } catch (err) {
      error.set(accessError(err));
    } finally {
      busy.set(false);
    }
  };
  return (
    <If
      when={open()}
      else={
        <View class="flex-row">
          <Button label="Add a person" icon="plus" onPress={() => open.set(true)} />
        </View>
      }
    >
      <View class="gap-4 rounded-(--radius-card) border border-border p-3" role="group" accessibilityLabel="Add a person">
        <Field label="Workspace" value={slug()} onChange={(v) => slug.set(v)} placeholder="The workspace's short name" />
        <Field label="Email" value={email()} onChange={(v) => email.set(v)} placeholder="name@example.com" />
        <RolePicker value={role()} onChange={(r) => role.set(r)} />
        <Field label="Monthly builds" value={runs()} onChange={(v) => runs.set(v)} placeholder={`Empty for the default (${people()?.default_monthly_runs ?? 10})`} />
        <ErrorLine message={error()} />
        <View class="flex-row flex-wrap gap-2">
          <Button label="Add" busy={busy()} accessibilityLabel="Add this person" onPress={() => void add()} />
          <Button
            label="Cancel"
            variant="secondary"
            accessibilityLabel="Cancel adding"
            onPress={() => {
              reset();
              open.set(false);
            }}
          />
        </View>
      </View>
    </If>
  );
}

function Entry(props: { e: DevAccessEntry }) {
  const e = () => props.e;
  const mode = signal<"view" | "change" | "remove">("view");
  const role = signal<DevRole>("shaper");
  const runs = signal("");
  const busy = signal(false);
  const error = signal<string | null>(null);
  const limit = () => e().monthly_runs ?? people()?.default_monthly_runs ?? 0;
  const builds = () => (limit() === 0 ? "Builds are off" : `Builds this month: ${e().runs_this_month} of ${limit()}`);
  const settings = () => e().source === "server_settings";

  const startChange = () => {
    role.set(e().role);
    runs.set(e().monthly_runs === null ? "" : String(e().monthly_runs));
    error.set(null);
    mode.set("change");
  };
  const save = async () => {
    const n = parseRuns(runs());
    if (n === "bad") return error.set(BAD_RUNS);
    const body: { role?: DevRole; monthly_runs?: number | null } = {};
    if (role() !== e().role) body.role = role();
    if (n !== e().monthly_runs) body.monthly_runs = n;
    if (Object.keys(body).length === 0) return mode.set("view");
    busy.set(true);
    error.set(null);
    try {
      await changePerson(e().id, body);
      mode.set("view");
    } catch (err) {
      error.set(accessError(err));
    } finally {
      busy.set(false);
    }
  };
  const remove = async () => {
    busy.set(true);
    error.set(null);
    try {
      await removePerson(e().id);
    } catch (err) {
      error.set(accessError(err));
      mode.set("view");
    } finally {
      busy.set(false);
    }
  };

  return (
    <View class="gap-2 rounded-(--radius-card) border border-border bg-surface p-3" role="group" accessibilityLabel={`Person: ${e().email}`}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class={`min-w-32 flex-1 ${ui} font-medium text-text`} style={{ numberOfLines: 1 }}>
          {e().email}
        </Text>
        <Chip label={ROLE_WORDS[e().role] ?? e().role} tone={e().role === "engineer" ? "accent" : "neutral"} />
      </View>
      <Text class={`${meta} text-text-2`}>{`Workspace: ${e().tenant_slug}`}</Text>
      <Text class={`${meta} ${limit() === 0 ? "text-warn" : "text-text-2"}`}>{builds()}</Text>
      <If when={settings()}>
        <Text class={`${meta} text-text-2`}>Set in the server settings. Change it there.</Text>
      </If>
      <If when={!settings()}>
        <If when={mode() === "view"}>
          <View class="flex-row flex-wrap gap-2">
            <Button label="Change" small variant="secondary" accessibilityLabel={`Change ${e().email}`} onPress={startChange} />
            <Button label="Remove" small variant="secondary" accessibilityLabel={`Remove ${e().email}`} onPress={() => mode.set("remove")} />
          </View>
        </If>
        <If when={mode() === "change"}>
          <View class="gap-3 pt-1">
            <RolePicker value={role()} onChange={(r) => role.set(r)} />
            <Field label="Monthly builds" value={runs()} onChange={(v) => runs.set(v)} placeholder={`Empty for the default (${people()?.default_monthly_runs ?? 10})`} />
            <View class="flex-row flex-wrap gap-2">
              <Button label="Save" small busy={busy()} accessibilityLabel={`Save ${e().email}`} onPress={() => void save()} />
              <Button label="Cancel" small variant="secondary" accessibilityLabel={`Cancel changing ${e().email}`} onPress={() => mode.set("view")} />
            </View>
          </View>
        </If>
        <If when={mode() === "remove"}>
          <View class="gap-2 rounded-(--radius-control) bg-warn-soft p-3" role="alertdialog" accessibilityLabel={`Remove ${e().email}?`}>
            <Text class={`${ui} text-text`}>{`Remove ${e().email}? They will no longer see the dev panel.`}</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button label="Remove" small busy={busy()} accessibilityLabel={`Yes, remove ${e().email}`} onPress={() => void remove()} />
              <Button label="Keep" small variant="secondary" accessibilityLabel={`Keep ${e().email}`} onPress={() => mode.set("view")} />
            </View>
          </View>
        </If>
      </If>
      <ErrorLine message={error()} />
    </View>
  );
}

/** The People tab. */
export function People() {
  return (
    <View class="gap-4" role="group" accessibilityLabel="People">
      <Text class={`${ui} text-text-2`}>These people can use the dev panel. Shapers describe changes and try them; engineers can also allow bigger changes and review everyone's requests.</Text>
      <If when={people()}>
        {(list) => <Text class={`${ui} text-text`}>{`Everyone has used ${list().everyone_used} of ${list().everyone_monthly_runs} builds this month.`}</Text>}
      </If>
      <AddPerson />
      <ErrorLine message={peopleError()} />
      <If when={peopleStatus() === "loading" && people() === null}>
        <Skeleton rows={2} />
      </If>
      <View class="gap-3" role="list" accessibilityLabel="People who can use the dev panel">
        <Each of={people()?.people ?? []} key={(p) => p.id}>
          {(p) => <Entry e={p()} />}
        </Each>
      </View>
      <View class="gap-2" role="group" accessibilityLabel="Changes">
        <Text class={`${ui} font-semibold text-text`} role="header">
          Changes
        </Text>
        <If when={peopleStatus() === "ready" && changes().length === 0}>
          <Text class={`${meta} text-text-2`}>Nobody has changed the list in the app yet.</Text>
        </If>
        <Each of={changes()} key={(c) => c.id}>
          {(c) => <Text class={`${meta} text-text`}>{changeWords(c())}</Text>}
        </Each>
      </View>
    </View>
  );
}
