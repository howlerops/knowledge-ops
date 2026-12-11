import { cleanup, Scroll, Text, View } from "nsh";
import type { JSX } from "nsh";
import { chromeBottom, chromeTop, largeTitles, narrow, titleScroll } from "../state/shell";
import { Column } from "./Parts";

/**
 * A scroll view whose content runs under the floating chrome: it reaches over the header (or navigation bar)
 * and the tab bar, and pads its content by their height so the first and last rows can still be reached.
 * It takes `onScroll` so a page can tell the navigation bar how far a large title has gone.
 */
export function UnderScroll(props: {
  children: JSX.Element;
  class?: string;
  onScroll?: (offset: number) => void;
  /** Called while the end of the content is near the bottom of the view (a screen that pages its list asks for more). */
  onNearEnd?: () => void;
}) {
  return (
    <Scroll
      class={`flex-1 ${props.class ?? ""}`}
      style={{ marginTop: -chromeTop(), marginBottom: -chromeBottom() }}
      contentStyle={{ paddingTop: chromeTop(), paddingBottom: chromeBottom() }}
      onScroll={(e) => {
        props.onScroll?.(e.offset.y);
        if (props.onNearEnd && e.offset.y + e.size.height >= e.contentSize.height - 240) props.onNearEnd();
      }}
    >
      {props.children}
    </Scroll>
  );
}

/** A page title: 34 on a phone (it collapses into the navigation bar as the page scrolls), 28 elsewhere, with one line of description. */
export function PageHeader(props: { title: string; description: string; actions?: JSX.Element; eyebrow?: string }) {
  return (
    <View class={narrow() ? "gap-4" : "flex-row items-start gap-4"}>
      <View class="flex-1 gap-2">
        <If when={props.eyebrow}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text-2">{props.eyebrow ?? ""}</Text>
        </If>
        <Text
          class={`font-bold tracking-heading text-text ${narrow() ? "text-(length:--fs-large) leading-(--lh-large)" : "text-(length:--fs-h1) leading-(--lh-h1) font-semibold"}`}
          role="header"
        >
          {props.title}
        </Text>
        <If when={props.description !== ""}>
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{props.description}</Text>
        </If>
      </View>
      <If when={props.actions}>
        <View class="flex-row flex-wrap items-start gap-2">{props.actions}</View>
      </If>
    </View>
  );
}

/**
 * For a screen that is a header over a long `List` (the list is the scroll view): the same arrangement as a `Page`.
 * Call it once in the screen; give the list its `header` (the title block), `onScroll` and `underChrome()`, so the
 * whole screen scrolls under the bars and keeps clear of the tab bar at its foot.
 */
export function useLargeTitle(): { onScroll: (e: { offset: { y: number } }) => void } {
  largeTitles.update((n) => n + 1);
  titleScroll.set(0);
  cleanup(() => largeTitles.update((n) => n - 1));
  return { onScroll: (e) => titleScroll.set(e.offset.y) };
}

/** Props that make a scroll view or list run under the floating chrome and keep its content clear of it. */
export function underChrome(): { style: Record<string, unknown>; contentStyle: Record<string, unknown> } {
  return {
    style: { marginTop: -chromeTop(), marginBottom: -chromeBottom() },
    contentStyle: { paddingTop: chromeTop(), paddingBottom: chromeBottom() },
  };
}

/** A scrolling page in the reading column, under the glass chrome. */
export function Page(props: {
  title: string;
  description: string;
  actions?: JSX.Element;
  eyebrow?: string;
  /** See `UnderScroll`. */
  onNearEnd?: () => void;
  children: JSX.Element;
}) {
  largeTitles.update((n) => n + 1);
  titleScroll.set(0);
  cleanup(() => largeTitles.update((n) => n - 1));
  return (
    <UnderScroll onScroll={(y) => titleScroll.set(y)} onNearEnd={props.onNearEnd}>
      <Column class="gap-6 pb-12 pt-4">
        <PageHeader title={props.title} description={props.description} actions={props.actions} eyebrow={props.eyebrow} />
        {props.children}
      </Column>
    </UnderScroll>
  );
}
