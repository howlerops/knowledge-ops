import { Text, View } from "nsh";
import { BlockEditor } from "../ui/BlockEditor";
import {
  closeCorrection,
  correctionFor,
  editCorrection,
  openCorrection,
  submitCorrection,
  canAsk,
} from "../state/thread";
import { Button, LockToggle, TextButton } from "../ui/Button";
import { Field } from "../ui/Field";
import { Icon } from "../ui/Icon";
import { ErrorLine } from "../ui/Text";

export const THANKS = "Thanks. This is now an open disagreement for the owner to settle.";

/** "This is wrong" on a source card or an evidence block. It expands the form; it never opens a dialog. */
export function WrongButton(props: { turn: number; index: number; where: "cards" | "panel" }) {
  const c = () => correctionFor(props.turn, props.index);
  return (
    <If when={canAsk()}>
      <If
        when={!c().done}
        else={
          <View class="h-8 flex-row items-center gap-1 px-2" accessibilityLabel={`Source ${props.index}: disagreement opened`}>
            <Icon name="check" tone="ok" />
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Disagreement opened</Text>
          </View>
        }
      >
        <TextButton
          label="This is wrong"
          accessibilityLabel={
            props.where === "panel" ? `This is wrong: source ${props.index}, in the evidence panel` : `This is wrong: source ${props.index}`
          }
          meta
          onPress={() => (c().open === props.where ? closeCorrection(props.turn, props.index) : openCorrection(props.turn, props.index, props.where))}
        />
      </If>
    </If>
  );
}

/** The inline form: what is right, a confidential toggle, Submit. Then the plain thanks. */
export function CorrectionForm(props: { turn: number; index: number; where: "cards" | "panel"; statement: string }) {
  const c = () => correctionFor(props.turn, props.index);
  return (
    <>
      <If when={c().open === props.where}>
        <View
          class="gap-3 rounded-(--radius-card) border border-border bg-surface-2 p-3"
          role="group"
          accessibilityLabel={`Correct source ${props.index}`}
        >
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 2 }}>
            {`Source ${props.index}: ${props.statement}`}
          </Text>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">What is right instead?</Text>
          <BlockEditor
            label={`What is right instead of source ${props.index}`}
            size="compact"
            placeholder="Say what you know to be true."
            value={c().text}
            onChange={(v) => editCorrection(props.turn, props.index, { text: v })}
          />
          <View class="flex-row flex-wrap items-center gap-2">
            <LockToggle
              on={c().confidential}
              onChange={(on) => editCorrection(props.turn, props.index, { confidential: on })}
              accessibilityLabel={`Correction for source ${props.index} is confidential`}
            />
            <View class="flex-1" />
            <TextButton label="Cancel" accessibilityLabel={`Cancel correction of source ${props.index}`} onPress={() => closeCorrection(props.turn, props.index)} />
            <Button
              label="Submit"
              small
              accessibilityLabel={`Submit correction of source ${props.index}`}
              busy={c().busy}
              disabled={c().text.trim() === ""}
              onPress={() => void submitCorrection(props.turn, props.index)}
            />
          </View>
          <ErrorLine message={c().error} />
        </View>
      </If>
      <If when={c().done && c().open === null}>
        <View class="flex-row items-start gap-2">
          <View class="pt-0.5">
            <Icon name="check" tone="ok" />
          </View>
          <View class="flex-1 gap-0.5">
            <If when={props.where === "cards"}>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">{`Source ${props.index}`}</Text>
            </If>
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{THANKS}</Text>
          </View>
        </View>
      </If>
    </>
  );
}
