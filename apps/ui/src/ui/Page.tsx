import { Scroll, Text, View } from "nsh";
import type { JSX } from "nsh";
import { Column } from "./Parts";

/** A page title (28 semibold) with one line of description in `text-2`. */
export function PageHeader(props: { title: string; description: string; actions?: JSX.Element; eyebrow?: string }) {
  return (
    <View class="flex-row items-start gap-4">
      <View class="flex-1 gap-2">
        <If when={props.eyebrow}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">{props.eyebrow ?? ""}</Text>
        </If>
        <Text class="text-(length:--fs-h1) leading-(--lh-h1) font-semibold tracking-heading text-text" role="header">
          {props.title}
        </Text>
        <If when={props.description !== ""}>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{props.description}</Text>
        </If>
      </View>
      {props.actions}
    </View>
  );
}

/** A scrolling page in the reading column. */
export function Page(props: {
  title: string;
  description: string;
  actions?: JSX.Element;
  eyebrow?: string;
  children: JSX.Element;
}) {
  return (
    <Scroll class="flex-1">
      <Column class="gap-6 pb-12 pt-8">
        <PageHeader title={props.title} description={props.description} actions={props.actions} eyebrow={props.eyebrow} />
        {props.children}
      </Column>
    </Scroll>
  );
}
