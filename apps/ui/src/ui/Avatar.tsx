import { Avatar as BaseAvatar, AvatarGroup } from "nsh/base";
import type { JSX } from "nsh";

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

/** The first few people of a conversation, overlapping, with a count for the rest. */
export function People(props: { names: string[]; label: string }) {
  const first = (): JSX.Element[] => props.names.map((n) => <Avatar name={n} size={24} />);
  return (
    <AvatarGroup
      limit={3}
      total={props.names.length}
      accessibilityLabel={props.label}
      class="flex-row -space-x-1.5"
      overflowClass="h-6 min-w-6 items-center justify-center rounded-full bg-surface-2 px-1"
      overflow={<></>}
    >
      {first()}
    </AvatarGroup>
  );
}
