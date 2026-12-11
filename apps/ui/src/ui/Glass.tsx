import { View, windowSize } from "nsh";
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
          style={{ left: props.inset ?? 22, right: props.inset ?? 22, pointerEvents: "none", maskImage: "linear-gradient(90deg, #0000, #000 18%, #000 82%, #0000)" }}
        />
      </If>
    </View>
  );
}

/**
 * The soft coloured wash behind everything: three blurred pools of colour (`wash-1..3`, tokens with
 * their own alpha) over `bg`, so the glass has something to refract. Drawn once at the root; not in Classic.
 */
/** A pool of colour: the token fills the view, the mask fades it out toward the edge (no hard rim). */
const POOL = "radial-gradient(closest-side, #000, #0000)";

export function Wash() {
  // Pools sized to the window, so a phone gets soft pools and not one flat tint.
  const k = () => Math.min(1, windowSize().width / 1000 + 0.35);
  const pool = (size: number) => Math.round(size * k());
  return (
    <If when={washShown()}>
      <View class="absolute inset-0 overflow-hidden" style={{ pointerEvents: "none" }} accessibilityElementsHidden>
        <View class="absolute bg-wash-1" style={{ maskImage: POOL,  left: -pool(260), top: -pool(300), width: pool(1000), height: pool(1000) }} />
        <View class="absolute bg-wash-2" style={{ maskImage: POOL,  right: -pool(300), top: pool(60), width: pool(900), height: pool(900) }} />
        <View class="absolute bg-wash-3" style={{ maskImage: POOL,  left: pool(120), bottom: -pool(420), width: pool(1000), height: pool(1000) }} />
      </View>
    </If>
  );
}

/**
 * The material as a class string, for the `popupClass` of a Menu, Popover or Sheet (nsh draws those
 * itself, so they take classes, not the `Glass` view). Reads the same tokens; `backdrop-blur-xl` is
 * the class form of the backdrop filter.
 */
export function material(kind: GlassKind = "strong"): string {
  if (solidMaterial()) return "bg-glass-solid border border-glass-border";
  return `${kind === "strong" ? "bg-glass-strong" : "bg-glass"} border border-glass-border backdrop-blur-xl backdrop-saturate-150`;
}

/**
 * What a docked composer sits on: glass that is clear at its top edge and frosted toward the bottom, reaching
 * down under the tab bar to the page's edge (`below`, the height of what hangs under the composer). Messages
 * scrolling beneath blur away into it with no hard edge, and the wash is never covered by a flat band.
 * Put it first in the docked box; it takes no presses.
 */
export function BottomFade(props: { below: number }) {
  return (
    <View class="absolute inset-x-0 top-0" style={{ bottom: -props.below, pointerEvents: "none" }} accessibilityElementsHidden>
      <Glass
        kind="bar"
        class="absolute inset-0 rounded-none border-0"
        highlight={false}
        style={{ pointerEvents: "none", maskImage: "linear-gradient(to bottom, #0000, #000 36px)" }}
      />
    </View>
  );
}
