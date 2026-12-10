import { Text, View } from "nsh";
import type { RoleClearances } from "../api";
import {
  auditError,
  auditFrom,
  auditResult,
  auditUntil,
  canDownload,
  clearanceDrafts,
  copyAudit,
  copyNotice,
  downloadAudit,
  draftFor,
  exportAudit,
  exporting,
  loadRoles,
  nameChanged,
  nameError,
  nameNotice,
  nameText,
  parseLabels,
  rebuildError,
  rebuildIndex,
  rebuildNotice,
  rebuilding,
  roleError,
  roleNotice,
  roles,
  rolesError,
  saveClearances,
  saveName,
  savingName,
  savingRole,
  setDraft,
  setNameDraft,
} from "../state/admin";
import { erasureList, erasuresError, loadErasures, purgeSentence, retentionSentence, whatOf } from "../state/erasures";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { Card, Chip, Skeleton } from "../ui/Parts";
import { ErrorLine } from "../ui/Text";

function SectionTitle(props: { title: string; description: string }) {
  return (
    <View class="gap-1 px-1">
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text" role="header">
        {props.title}
      </Text>
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{props.description}</Text>
    </View>
  );
}

function Notice(props: { text: string | null }) {
  return (
    <If when={props.text}>
      {(t) => (
        <View class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="check" tone="ok" />
          </View>
          <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{t()}</Text>
        </View>
      )}
    </If>
  );
}

/** One role: what it is cleared for now, a box to change it, and a save that says what happened. */
function RoleCard(props: { role: RoleClearances }) {
  const r = () => props.role;
  const changed = () => clearanceDrafts()[r().name] !== undefined && parseLabels(draftFor(r())).join(",") !== r().clearances.join(",");
  return (
    <Card>
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{r().name}</Text>
        <If
          when={r().clearances.length > 0}
          else={<Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Cleared for no sensitive labels</Text>}
        >
          <Each of={r().clearances} key={(c) => c}>
            {(c) => <Chip label={c()} icon="lock" tone="warn" />}
          </Each>
        </If>
      </View>
      <Field
        label={`Clearances for ${r().name}`}
        value={draftFor(r())}
        onChange={(v) => setDraft(r().name, v)}
        onSubmit={() => void saveClearances(r())}
        placeholder="confidential, hr"
      />
      <ErrorLine message={roleError()?.role === r().name ? (roleError()?.text ?? null) : null} />
      <Notice text={roleNotice()?.role === r().name ? (roleNotice()?.text ?? null) : null} />
      <View class="flex-row">
        <Button
          label="Save clearances"
          accessibilityLabel={`Save clearances for ${r().name}`}
          variant="secondary"
          small
          disabled={!changed()}
          busy={savingRole() === r().name}
          onPress={() => void saveClearances(r())}
        />
      </View>
    </Card>
  );
}

/** The workspace's display name (admins only: the page that holds it is the admin page, and the server checks the role too). */
export function WorkspaceName() {
  return (
    <View class="gap-3">
      <SectionTitle title="Workspace" description="The name shown at the top of every screen for everyone in the workspace." />
      <Card>
        <Field label="Workspace name" value={nameText()} onChange={setNameDraft} onSubmit={() => void saveName()} placeholder="Northwind" />
        <ErrorLine message={nameError()} />
        <Notice text={nameNotice()} />
        <View class="flex-row">
          <Button label="Save name" accessibilityLabel="Save workspace name" variant="secondary" small disabled={!nameChanged()} busy={savingName()} onPress={() => void saveName()} />
        </View>
      </Card>
    </View>
  );
}

export function Clearances() {
  void loadRoles();
  return (
    <View class="gap-3">
      <SectionTitle
        title="Who can read what"
        description="Each role is cleared for some sensitive labels. Separate labels with commas. A change applies to everyone holding the role from their next request."
      />
      <ErrorLine message={rolesError()} />
      <If when={roles() === null && rolesError() === null}>
        <Skeleton rows={2} />
      </If>
      <Each of={roles() ?? []} key={(r) => r.name}>
        {(r) => <RoleCard role={r()} />}
      </Each>
    </View>
  );
}

export function AuditExport() {
  return (
    <View class="gap-3">
      <SectionTitle
        title="Audit export"
        description="Every administrative action, one JSON line per entry, newest first. Leave the dates empty for everything. Each export is itself recorded."
      />
      <Card>
        <View class="gap-4">
          <Field label="From (date, optional)" value={auditFrom()} onChange={(v) => auditFrom.set(v)} placeholder="2026-12-01" />
          <Field label="Until (date, optional)" value={auditUntil()} onChange={(v) => auditUntil.set(v)} placeholder="2026-12-31" />
        </View>
        <ErrorLine message={auditError()} />
        <View class="flex-row flex-wrap items-center gap-2">
          <Button label="Export audit log" icon="book" busy={exporting()} onPress={() => void exportAudit()} />
          <If when={canDownload()}>
            <Button label="Download as file" variant="secondary" icon="share" onPress={() => void downloadAudit()} />
          </If>
        </View>
        <If when={auditResult()}>
          {(r) => (
            <View class="gap-2" role="group" accessibilityLabel="Audit export">
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">
                {`${r().lines.length} ${r().lines.length === 1 ? "entry" : "entries"} exported${r().truncated ? " (stopped at 50,000; narrow the dates for the rest)" : ""}.`}
              </Text>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                This app cannot save a file by itself, so copy the export and paste it where you keep it.
                {canDownload() ? " Or download it as a file." : ""}
              </Text>
              <View class="flex-row items-center gap-2">
                <Button label="Copy export" variant="secondary" small icon="copy" onPress={() => void copyAudit()} />
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{copyNotice() ?? ""}</Text>
              </View>
            </View>
          )}
        </If>
      </Card>
    </View>
  );
}

export function SearchIndex() {
  return (
    <View class="gap-3">
      <SectionTitle
        title="Search"
        description="Search is built from what the company knows. Rebuild it if answers seem to miss things that are recorded, for example after a restore."
      />
      <Card>
        <ErrorLine message={rebuildError()} />
        <Notice text={rebuildNotice()} />
        <View class="flex-row">
          <Button label="Rebuild search index" variant="secondary" icon="retry" busy={rebuilding()} onPress={() => void rebuildIndex()} />
        </View>
      </Card>
    </View>
  );
}

export function Erasures() {
  void loadErasures();
  return (
    <View class="gap-3">
      <SectionTitle
        title="Erasures"
        description="What has been erased, and whether it is gone from stored history too. Ids and dates only; the erased text is never shown."
      />
      <ErrorLine message={erasuresError()} />
      <If when={erasureList() === null && erasuresError() === null}>
        <Skeleton />
      </If>
      <If when={erasureList()}>
        {(l) => (
          <Card>
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{retentionSentence(l().purge_days)}</Text>
            <If when={l().erasures.length === 0}>
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">Nothing has been erased.</Text>
            </If>
            <If when={l().erasures.length > 0}>
              <View class="gap-2" role="table" accessibilityLabel="Erasures">
                <View class="flex-row gap-3" role="row">
                  <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-text-2" role="columnheader">
                    Erased
                  </Text>
                  <Text class="flex-[2] text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-text-2" role="columnheader">
                    Stored history
                  </Text>
                </View>
                <Each of={l().erasures} key={(r) => r.commit}>
                  {(r) => (
                    <View class="flex-row gap-3" role="row">
                      <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" role="cell">
                        {whatOf(r())}
                      </Text>
                      <Text class="flex-[2] text-(length:--fs-ui) leading-(--lh-ui) text-text" role="cell">
                        {purgeSentence(r().purge)}
                      </Text>
                    </View>
                  )}
                </Each>
              </View>
            </If>
          </Card>
        )}
      </If>
    </View>
  );
}
