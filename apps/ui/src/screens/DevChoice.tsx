import { Scroll, Text } from "nsh";
import { Tab, Tabs } from "nsh/base";
import { FOCUS } from "../ui/Button";
import { TC } from "../ui/motion";
import type { SegmentItem } from "../ui/Tabs";
import { touchMin } from "../state/shell";

/**
 * The dev panel's segmented choices (whose requests, the panel's parts, a person's role): the shared
 * `Segmented` look, but each choice is at least 44 points tall on a touch screen so a finger hits it.
 */
export function DevChoice(props: { label: string; items: SegmentItem[]; value: string; onChange: (id: string) => void }) {
  return (
    <Scroll horizontal scrollbar={false} class="max-w-full flex-none self-start">
      <Tabs
        accessibilityLabel={props.label}
        class="flex-row gap-1 rounded-(--radius-pill) border border-control bg-text/8 p-1"
        indicatorClass="inset-y-1 rounded-(--radius-pill) bg-surface shadow-float dark:shadow-float-dark"
      >
        <Each of={props.items} key={(i) => i.id}>
          {(item) => (
            <Tab
              selected={props.value === item().id}
              onPress={() => props.onChange(item().id)}
              accessibilityLabel={item().label}
              class={`group h-8 items-center justify-center rounded-(--radius-pill) px-4 ${TC()} ${FOCUS}`}
              style={{ minHeight: touchMin(), height: touchMin() }}
            >
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text-2 group-selected:text-text">{item().label}</Text>
            </Tab>
          )}
        </Each>
      </Tabs>
    </Scroll>
  );
}
