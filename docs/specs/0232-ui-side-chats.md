# 0232: UI for side chats

- **Wave:** 121
- **Crate:** `apps/ui`
- **Depends on:** 0231, 0230
- **Plan reference:** `docs/adr/0023-chat-forks-side-chats-and-runs.md` rule 4

## Goal

Open a side chat on any turn, talk there without crowding the main conversation, and bring the
outcome back in one tap.

## Files you own

`apps/ui/src/screens/Ask.tsx`, `apps/ui/src/screens/SidePanel.tsx` (new),
`apps/ui/src/state/thread.ts`, `apps/ui/src/state/sides.ts` (new), `apps/ui/src/state/router.ts`
(the `side` query only), `apps/ui/src/api/client.ts`, `apps/ui/src/api/types.ts`,
`apps/ui/tests/mock-api.mjs`, `apps/ui/tests/sides.test.mjs` (new), `apps/ui/tests/run.mjs`,
`apps/ui/docs/sides-*.png`, this spec, `work/items/0232.toml`.

## Behaviour

1. **Open.** The turn's More menu (0228) gains **Side chat** for owners and participants. It
   opens the side panel at once (the side is created on the first question, or immediately when
   opened from an existing side's chip). Address: `/t/<parent>?side=<id>`; reload restores it.
2. **Panel.** Desktop: a panel beside the chat, the same width rules as the document panel
   (spec 0212), which it replaces while open. Phone: a full-height sheet over the conversation,
   reaching under Safari's bars as the other sheets do. The top quotes the anchor turn's question
   and the first two lines of its answer; then the side's turns; then its own composer, with
   Stop. Its answers are runs (0230): closing the panel keeps them going.
3. **Chip.** Under an anchor turn in the main conversation: "Side chat · N" (N its visible turns;
   "Side chat" when empty; a spinner while it answers). Tapping opens the panel.
4. **Bring back.** The panel's header has **Bring back to the main chat** (disabled until the side
   has an answer). It posts the summary turn; the main conversation shows it as a card "From a
   side chat" with the text and an **Open side chat** link; the panel stays open.
5. **Viewers** see chips and can open and read side chats; the composer and Bring back are hidden.
6. No regressions; light and dark, phone and desktop.

## Acceptance tests

`apps/ui/tests/sides.test.mjs`: `ui_side_chat_opens_on_a_turn_and_answers`,
`ui_side_chip_shows_count_and_reopens`, `ui_side_answer_keeps_running_when_closed`,
`ui_bring_back_posts_a_card_in_the_main_chat`, `ui_side_address_survives_reload`,
`ui_viewer_reads_side_but_cannot_ask`, `ui_sides_phone_light_and_dark_screens`.

## Out of scope

Side chats inside side chats.
