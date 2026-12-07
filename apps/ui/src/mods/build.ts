// Build-time switches of the local mods feature (spec 0120). Plain constants so a build step can set them.

/**
 * The single constant that gates the whole feature (ADR 0015 decision 1). The iOS store build sets it to
 * `false`; see apps/ui/docs/mods.md. With `false` the Settings tab, the marker, the route and the
 * request for the organisation's switch are all unreachable: `state.ts` and the screens check it first.
 */
export const LOCAL_MODS_AVAILABLE = true;

/**
 * There is no engine yet, so the app lists the two hand-written example mods (`examples.ts`) through the
 * stub engine when this is `true`. It is `false` in the repository: the screens have not run in a built
 * app yet (the nsh CLI was not available when spec 0120 was built), so no example mod is offered to people.
 */
export const STUB_EXAMPLE_MODS = false;
