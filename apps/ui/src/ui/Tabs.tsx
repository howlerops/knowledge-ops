import { Scroll, Text } from "nsh";
import { Tab, Tabs } from "nsh/base";
import { FOCUS } from "./Button";
import { TC } from "./motion";

export interface SegmentItem {
  id: string;
  label: string;
}

/**
 * Sub-views as one segmented control: nsh's `Tabs` with a capsule indicator that slides to the selected tab
 * (the arrow keys move between tabs, Home and End jump). On a tinted track with a hairline, like iOS's
 * segmented picker; every colour is a theme token.
 */
export function Segmented(props: {
  label: string;
  items: SegmentItem[];
  value: string;
  onChange: (id: string) => void;
}) {
  // On a narrow screen a row of tabs wider than the screen scrolls along; it never runs past the edge.
  return (
    <Scroll horizontal scrollbar={false} class="max-w-full flex-none self-start">
    <Tabs
      accessibilityLabel={props.label}
      class="flex-row gap-1 rounded-(--radius-pill) border border-glass-border bg-text/8 p-1"
      indicatorClass="inset-y-1 rounded-(--radius-pill) bg-surface shadow-float dark:shadow-float-dark"
    >
      <Each of={props.items} key={(i) => i.id}>
        {(item) => (
          <Tab
            selected={props.value === item().id}
            onPress={() => props.onChange(item().id)}
            accessibilityLabel={item().label}
            class={`group h-8 items-center justify-center rounded-(--radius-pill) px-4 ${TC()} ${FOCUS}`}
          >
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text-2 group-selected:text-text">{item().label}</Text>
          </Tab>
        )}
      </Each>
    </Tabs>
    </Scroll>
  );
}
