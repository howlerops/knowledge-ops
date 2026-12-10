import { View } from "nsh";
import type { JSX } from "nsh";
import type { AccessibilityRole } from "nsh/base";
import { solidMaterial, washShown } from "./looks";

/** Backdrop filter of the material: a strong blur and a lift in saturation, as iOS draws it. */
export const BLUR = "blur(28px) saturate(1.8)";

export type GlassKind =
  /** Bars, the sidebar, the tab bar: the standard material. */
  | "bar"
  /** Menus, sheets, palettes: more tint, so text on them stays legible whatever is behind. */
  | "strong";

/**
 * The glass material (spec 0191): a translucent tinted fill, a hairline border and a soft highlight on
 * the top edge, over a blurred backdrop. All colours are theme tokens (`glass`, `glass-strong`,
 * `glass-border`, `glass-hi`), so a customised or Classic theme changes them. Where the blur is not
 * drawn, or less transparency is asked for, the fill is the opaque `glass-solid` token instead.
 *
 * Give it the shape (`rounded-*`, size, position) with `class`; it brings the material.
 */
export function Glass(props: {
  kind?: GlassKind;
  class?: string;
  style?: Record<string, unknown>;
  children?: JSX.Element;
  role?: string;
  accessibilityLabel?: string;
  /** The soft highlight along the top edge (default on). */
  highlight?: boolean;
  /** Inset of the highlight from the corners, in points (match the corner radius). */
  inset?: number;
}) {
  const fill = () => (solidMaterial() ? "bg-glass-solid" : props.kind === "strong" ? "bg-glass-strong" : "bg-glass");
  return (
    <View
      role={props.role as AccessibilityRole}
      accessibilityLabel={props.accessibilityLabel}
      ios={{ backdropMaterial: props.kind === "strong" ? "thick" : "regular" }}
      class={`${fill()} border border-glass-border ${props.class ?? ""}`}
      style={{
        ...(solidMaterial() ? {} : { backdropFilter: BLUR, glassEffect: "regular" as const }),
        borderCurve: "continuous" as const,
        ...(props.style ?? {}),
      }}
    >
      {props.children}
      <If when={washShown() && !solidMaterial() && props.highlight !== false}>
        <View
          class="absolute top-0 h-px bg-glass-hi"
          style={{ left: props.inset ?? 16, right: props.inset ?? 16, pointerEvents: "none" }}
        />
      </If>
    </View>
  );
}

/**
 * The soft coloured wash behind everything: three blurred pools of colour (`wash-1..3`, tokens with
 * their own alpha) over `bg`, so the glass has something to refract. Drawn once at the root; not in Classic.
 */
export function Wash() {
  return (
    <If when={washShown()}>
      <View class="absolute inset-0 overflow-hidden" style={{ pointerEvents: "none" }} accessibilityElementsHidden>
        <View class="absolute bg-radial from-wash-1 to-transparent" style={{ left: -260, top: -300, width: 900, height: 900, borderRadius: 450 }} />
        <View class="absolute bg-radial from-wash-2 to-transparent" style={{ right: -300, top: 40, width: 820, height: 820, borderRadius: 410 }} />
        <View class="absolute bg-radial from-wash-3 to-transparent" style={{ left: 160, bottom: -420, width: 880, height: 880, borderRadius: 440 }} />
      </View>
    </If>
  );
}
