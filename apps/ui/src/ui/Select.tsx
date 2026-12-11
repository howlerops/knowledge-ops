import { Scroll, Text, View } from "nsh";
import { Menu, MenuItem } from "nsh/base";
import { FOCUS } from "./Button";
import { Icon } from "./Icon";
import { material } from "./Glass";
import { touchMin } from "../state/shell";

export interface SelectItem {
  value: string;
  label: string;
}

/**
 * A labelled select: it looks like a field (the same height and shape) and shows the chosen item's name; pressing
 * it opens a menu of the items, the chosen one ticked. For a short closed list, where a free-text box would let
 * a person type something the server has no use for.
 */
export function Select(props: {
  label: string;
  items: SelectItem[];
  value: string;
  onChange: (value: string) => void;
}) {
  const chosen = () => props.items.find((i) => i.value === props.value);
  return (
    <View class="gap-2">
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">{props.label}</Text>
      <Menu
        offset={6}
        popupClass={`w-72 max-w-full rounded-(--radius-card) p-1 shadow-float dark:shadow-float-dark ${material("strong")}`}
        trigger={
          <View
            class={`h-(--control-h) flex-row items-center gap-2 rounded-(--radius-pill) border border-control bg-surface px-4 ${FOCUS}`}
            style={{ minHeight: touchMin() }}
            role="button"
            focusable
            accessibilityLabel={props.label}
            accessibilityValue={{ text: chosen()?.label ?? props.value }}
          >
            <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
              {chosen()?.label ?? props.value}
            </Text>
            <Icon name="chevron-down" tone="text-2" />
          </View>
        }
      >
        <Scroll style={{ maxHeight: 320 }}>
          <Each of={props.items} key={(i) => i.value}>
            {(i) => (
              <MenuItem
                onSelect={() => props.onChange(i().value)}
                class="h-11 flex-row items-center gap-2 rounded-(--radius-pill) px-3 hover:bg-text/10 focus:bg-text/10"
              >
                <Text class="min-w-0 flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text" style={{ numberOfLines: 1 }}>
                  {i().label}
                </Text>
                <If when={i().value === props.value}>
                  <Icon name="check" tone="accent" />
                </If>
              </MenuItem>
            )}
          </Each>
        </Scroll>
      </Menu>
    </View>
  );
}
