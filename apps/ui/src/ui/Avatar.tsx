import { Avatar as BaseAvatar } from "nsh/base";

/** A person's avatar: nsh's `Avatar` with the initials on a soft accent tint (no pictures: `/v1` has none). Decorative: the name is always written next to it. */
export function Avatar(props: { name: string; size?: number }) {
  const px = () => props.size ?? 32;
  return (
    <BaseAvatar
      name={props.name}
      accessibilityLabel=""
      class="rounded-full"
      style={{ width: px(), height: px() }}
      fallbackClass="items-center justify-center rounded-full bg-accent/15 text-(length:--fs-ui) leading-(--lh-ui) font-semibold text-accent"
    />
  );
}
