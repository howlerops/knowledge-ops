import { Text, View } from "nsh";
import type { JSX } from "nsh";
import { Progress } from "nsh/base";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import type { Tone } from "./tokens";
import { LAYOUT } from "./tokens";
import { PULSE } from "./motion";

/** Meter colour by probability: `ok` from 75%, `accent` from 40%, `warn` below. */
export function meterClass(p: number): string {
  return p >= 0.75 ? "bg-ok" : p >= 0.4 ? "bg-accent" : "bg-warn";
}

export const percent = (p: number) => `${Math.round(p * 100)}%`;

/** A 6px bar filled to the probability, with the percentage in tabular figures: nsh's `Progress` (a progressbar for screen readers). */
export function Meter(props: { value: number; label?: string }) {
  return (
    <Progress
      value={Math.round(props.value * 100)}
      accessibilityLabel={props.label ?? `${percent(props.value)} probability`}
      class="flex-row items-center gap-2"
      trackClass="h-1.5 flex-1 overflow-hidden rounded-full bg-text/10"
      indicatorClass={`h-1.5 rounded-full ${meterClass(props.value)}`}
    >
      <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ fontVariant: ["tabular-nums"] }}>
        {percent(props.value)}
      </Text>
    </Progress>
  );
}

/** A small pill for a kind, a cause or a tag. */
export function Chip(props: { label: string; icon?: IconName; tone?: "neutral" | "accent" | "warn"; mono?: boolean }) {
  const tone = () => props.tone ?? "neutral";
  const box = () =>
    tone() === "accent" ? "bg-accent-soft" : tone() === "warn" ? "bg-warn-soft" : "bg-surface-2";
  const text = () => (tone() === "accent" ? "text-accent" : tone() === "warn" ? "text-warn" : "text-text-2");
  const iconTone = (): Tone => (tone() === "accent" ? "accent" : tone() === "warn" ? "warn" : "text-2");
  return (
    <View class={`h-6 flex-row items-center gap-1 self-start rounded-full px-2 ${box()}`}>
      <If when={props.icon}>{(n) => <Icon name={n()} tone={iconTone()} />}</If>
      <Text class={`text-(length:--fs-meta) leading-(--lh-meta) ${text()} ${props.mono ? "font-mono" : ""}`}>{props.label}</Text>
    </View>
  );
}

/** A bordered box with an icon: `warn`, `danger` or `neutral`. */
export function Callout(props: {
  tone: "warn" | "danger" | "neutral";
  icon: IconName;
  title: string;
  children?: JSX.Element;
}) {
  const box = () =>
    props.tone === "warn"
      ? "border-warn/40 bg-warn-soft"
      : props.tone === "danger"
        ? "border-danger/40 bg-danger-soft"
        : "border-border bg-surface";
  const title = () => (props.tone === "warn" ? "text-warn" : props.tone === "danger" ? "text-danger" : "text-text");
  const tone = (): Tone => (props.tone === "neutral" ? "text-2" : props.tone);
  return (
    <View class={`flex-row items-start gap-3 rounded-(--radius-card) border p-4 ${box()}`} role="group" accessibilityLabel={props.title}>
      <View class="pt-0.5">
        <Icon name={props.icon} tone={tone()} size={20} />
      </View>
      <View class="min-w-0 flex-1 gap-1">
        <Text class={`text-(length:--fs-ui) leading-(--lh-ui) font-semibold ${title()}`}>{props.title}</Text>
        {props.children}
      </View>
    </View>
  );
}

/** A card with the one padding every card uses. */
export function Card(props: { children: JSX.Element; class?: string }) {
  return <View class={`gap-4 rounded-(--radius-card) border border-border bg-surface p-4 ${props.class ?? ""}`}>{props.children}</View>;
}

/** Placeholder rows for loading states (never a spinner). */
export function Skeleton(props: { rows?: number; height?: number }) {
  const rows = () => Array.from({ length: props.rows ?? 3 }, (_, i) => i);
  return (
    <View class="gap-3" accessibilityLabel="Loading" accessibilityState={{ busy: true }}>
      <Each of={rows()}>
        {(i) => (
          <View class="gap-2 rounded-(--radius-card) border border-border bg-surface p-4">
            <View class={`h-3 rounded-full bg-surface-2 ${PULSE()}`} style={{ width: `${70 - (i() % 3) * 15}%` }} />
            <View class={`h-3 w-full rounded-full bg-surface-2 ${PULSE()}`} />
            <View class={`h-3 rounded-full bg-surface-2 ${PULSE()}`} style={{ width: "45%" }} />
          </View>
        )}
      </Each>
    </View>
  );
}

/** A designed empty state: an icon, a line, and what to do about it. */
export function Empty(props: { icon: IconName; title: string; children?: JSX.Element }) {
  return (
    <View class="items-center gap-2 rounded-(--radius-card) border border-dashed border-border px-6 py-12">
      <View class="mb-2 h-10 w-10 items-center justify-center rounded-full bg-surface-2">
        <Icon name={props.icon} tone="text-2" size={20} />
      </View>
      <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-text">{props.title}</Text>
      <View class="max-w-[420px] items-center">{props.children}</View>
    </View>
  );
}

/** The reading column: centred, 760 wide at most, one gutter either side. */
export function Column(props: { children: JSX.Element; class?: string }) {
  return (
    <View class={`w-full self-center px-4 ${props.class ?? ""}`} style={{ maxWidth: LAYOUT.column + 32 }}>
      {props.children}
    </View>
  );
}
