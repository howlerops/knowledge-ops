import { effect, Overlay, platform, safeArea, signal, Text, untracked, View } from "nsh";
import { Toast, ToastManager, ToastStack } from "nsh/base";
import type { ToastEntry } from "nsh/base";
import { material } from "./Glass";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import { reduced } from "./motion";
import { chromeBottom, touchMin } from "../state/shell";
import { online } from "../state/net";

// Toasts (spec 0191): the result of a save, an upload, a rename or an erase, shown for a few seconds
// over the content. nsh's unstyled `ToastManager` keeps them and their lifecycle, `ToastStack` lays them
// out, `Toast` is each one's root (alert role, swipe to dismiss); the look is the glass material.
// With a pointer they are cards in the bottom right corner, on a phone capsules above the tab bar.

export type ToastKind = "success" | "error" | "info";

export interface ToastContent {
  title: string;
  description?: string;
  kind?: ToastKind;
  /** Milliseconds it stays (default 4000, errors 7000). */
  duration?: number;
  /** One button on the toast (spec 0230: "Open"); pressing it also dismisses the toast. */
  action?: { label: string; onPress: () => void };
  /** A toast with the same tag replaces an earlier one still shown (one at a time of that kind). */
  tag?: string;
}

const LIMIT = 3;
const TICK = 100;
const manager = new ToastManager();
const shown = signal<ToastEntry[]>([]);
const expanded = signal(false);
const contents = signal<Record<string, ToastContent>>({});
let ticking: ReturnType<typeof setInterval> | undefined;
let count = 0;
/** Toasts a newer one of the same tag replaced: they leave at once, with no exit animation. */
const replaced = new Set<string>();

function visible(): ToastEntry[] {
  return manager.visible(LIMIT).filter((e) => !replaced.has(e.id));
}

function tick(): void {
  const advanced = manager.advance(expanded());
  for (const gone of advanced.removed) {
    const { [gone.id]: _drop, ...rest } = contents();
    contents.set(rest);
    replaced.delete(gone.id);
  }
  if (advanced.changed) shown.set(visible());
  if (manager.isEmpty() && ticking !== undefined) {
    clearInterval(ticking);
    ticking = undefined;
  }
}

/** Shows a toast. The words are the screen reader's too (the toast has the alert role). */
export function toast(content: ToastContent): void {
  if (content.tag !== undefined) {
    // The latest replaces an earlier one of the same kind.
    for (const [old, c] of Object.entries(contents()))
      if (c.tag === content.tag && !replaced.has(old)) {
        manager.dismiss(old);
        replaced.add(old);
      }
  }
  const id = `toast-${++count}`;
  contents.set({ ...contents(), [id]: content });
  manager.push(id, id, { timeout: content.duration ?? (content.kind === "error" ? 7000 : 4000) });
  shown.set(visible());
  ticking ??= setInterval(tick, TICK);
}

function dismiss(id: string): void {
  manager.dismiss(id);
  shown.set(visible());
  ticking ??= setInterval(tick, TICK);
}

const ICON: Record<ToastKind, { icon: IconName; tone: "ok" | "danger" | "accent" }> = {
  success: { icon: "check", tone: "ok" },
  error: { icon: "alert", tone: "danger" },
  info: { icon: "help", tone: "accent" },
};

function Item(props: { entry: ToastEntry }) {
  const content = () => contents()[props.entry.id] ?? { title: "" };
  const kind = () => ICON[content().kind ?? "info"];
  const pointer = platform.desktop;
  return (
    <Toast
      transitionStatus={props.entry.status}
      accessibilityLabel={[content().title, content().description].filter(Boolean).join(". ")}
      onDismissRequest={() => dismiss(props.entry.id)}
      class={`flex-row items-center gap-3 px-4 py-3 shadow-float dark:shadow-float-dark ${material("strong")} ${
        pointer ? "rounded-(--radius-card)" : "rounded-(--radius-pill)"
      } ${reduced() ? "" : "transition-all duration-200 ease-out"}`}
      startingClass="opacity-0 translate-y-4"
      endingClass="opacity-0 scale-95"
      swipingClass="transition-none"
      swipeDirection={pointer ? "right" : "down"}
    >
      <Icon name={kind().icon} tone={kind().tone} size={20} />
      <View class="flex-1 gap-0.5">
        <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{content().title}</Text>
        <If when={content().description}>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{content().description}</Text>
        </If>
      </View>
      <If when={content().action}>
        {(a) => (
          <View
            role="button"
            focusable
            accessibilityLabel={a().label}
            onPress={() => {
              dismiss(props.entry.id);
              a().onPress();
            }}
            style={{ minWidth: touchMin(28), minHeight: touchMin(28) }}
            class="h-7 items-center justify-center rounded-full bg-accent-soft px-3 hover:bg-accent/20"
          >
            <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-accent">{a().label}</Text>
          </View>
        )}
      </If>
      <View
        role="button"
        focusable
        accessibilityLabel="Dismiss"
        onPress={() => dismiss(props.entry.id)}
        style={{ minWidth: touchMin(28), minHeight: touchMin(28) }}
        class="h-7 w-7 items-center justify-center rounded-full hover:bg-text/10"
      >
        <Icon name="close" tone="text-2" size={16} />
      </View>
    </Toast>
  );
}

/** Where toasts show, once, at the root. */
export function Toaster() {
  const pointer = platform.desktop;
  return (
    <Overlay
      style={{
        pointerEvents: "box-none",
        left: 0,
        right: 0,
        bottom: 0,
        paddingHorizontal: 16,
        paddingTop: 16,
        paddingBottom: pointer ? Math.round(safeArea().bottom) + 16 : chromeBottom() + 4,
        alignItems: pointer ? "flex-end" : "center",
      }}
    >
      {/* Spec 0219: while the device has no network, one calm line says so above the toasts. */}
      <If when={!online()}>
        <View
          role="alert"
          accessibilityLabel="You're offline. Changes will need a connection."
          class={`mb-2 flex-row items-center gap-2 rounded-(--radius-pill) px-4 py-2 shadow-float dark:shadow-float-dark ${material("strong")}`}
        >
          <Icon name="alert" tone="warn" />
          <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">You're offline. Changes will need a connection.</Text>
        </View>
      </If>
      <ToastStack
        placement={pointer ? "bottomRight" : "bottomCenter"}
        style={pointer ? { width: 360, maxWidth: "100%" } : { width: "100%", maxWidth: 480 }}
        onExpandedChange={({ expanded: open }) => expanded.set(open)}
        onCancel={() => {
          const newest = shown().filter((e) => e.status !== "ending").at(-1);
          if (newest) dismiss(newest.id);
        }}
      >
        <Each of={shown()} key={(e: ToastEntry) => e.id}>
          {(entry) => <Item entry={entry()} />}
        </Each>
      </ToastStack>
    </Overlay>
  );
}

/**
 * Says what a save, an upload, a rename or a rebuild did, as a toast, the moment its words appear in the
 * state that holds them (it replaces the inline "saved" line). Draws nothing itself.
 */
export function Notified(props: { text: string | null | undefined; kind?: ToastKind }) {
  let last: string | null = null;
  effect(() => {
    const t = props.text ?? null;
    if (t !== null && t !== last) untracked(() => toast({ title: t, kind: props.kind ?? "success" }));
    last = t;
  });
  return <></>;
}
