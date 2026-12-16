# 0228: UI for Branch from here, New chat from here, and Edit a question

- **Wave:** 119
- **Crate:** `apps/ui`
- **Depends on:** 0227 (the routes it calls)
- **Plan reference:** `docs/adr/0023-chat-forks-side-chats-and-runs.md`

## Goal

On phone and desktop, every finished turn offers **Branch from here** and **New chat from
here**, and the person's own question offers **Edit**, which asks the edited question in a new
branch (the original conversation stays as it was, as in other chat apps). A forked conversation
says where it came from and links back; the original lists its branches; Recent marks them.

## Files you own

`apps/ui/src/screens/Ask.tsx`, `apps/ui/src/screens/ThreadMenu.tsx`,
`apps/ui/src/screens/Forks.tsx` (new), `apps/ui/src/state/thread.ts`,
`apps/ui/src/state/forks.ts` (new), `apps/ui/src/api/client.ts`, `apps/ui/src/api/types.ts`,
`apps/ui/src/shell/Chrome.tsx` (Recent rows only), `apps/ui/src/ui/Icon.tsx` (new icons only),
`apps/ui/tests/mock-api.mjs`, `apps/ui/tests/ui.test.mjs`, `apps/ui/tests/forks.test.mjs` (new),
`apps/ui/tests/run.mjs` (to run the new file), `apps/ui/docs/forks-*.png`, this spec,
`work/items/0228.toml`.

## Public API (contract)

`api` gains:

```ts
forkThread(thread: string, turn: string, mode: "branch" | "split"):
  Promise<ThreadSummary & { origin: ThreadOrigin; carried: number; left_out: number }>;
```

Types (`api/types.ts`): `ThreadOrigin = { kind: "branch" | "split" | "side"; parent: string;
turn: string; at_index: number; parent_title: string | null }`; `ThreadDetail` gains
`origin: ThreadOrigin | null`, `carried: string | null`, `forks: { id: string; title: string;
kind: "branch" | "split"; updated_at: string }[]`; `ThreadSummary` gains
`origin_kind: "branch" | "split" | null` and `parent_title: string | null`. All optional-safe:
a server without them (older mock) reads as `null`/`[]`.

## Behaviour

1. **Where the actions are.** A visible turn whose status is done (not working, not hidden, and
   stored: it has a server id) gets a **More** icon button (label "More actions", the `dots`
   icon) at the end of its existing action row (beside Copy answer and Ask again). It opens a
   `Menu` with **Branch from here** and **New chat from here**. The menu works for viewers too.
   Touch targets are `touchMin()` as elsewhere. While any answer in the thread is working, the
   items are disabled.
2. **Branch from here** calls `forkThread(thread, turn.serverId, "branch")`, then opens the new
   thread (`go` to `/t/<id>`, which loads it from the server, so the copies come from there). While
   waiting the menu item shows a busy state; a failure shows the existing error line under the
   turn ("Couldn't branch. Try again."). `left_out > 0` shows a one-line note at the top of the
   branch, once: "N earlier messages you can't see weren't copied."
3. **New chat from here** does the same with `"split"`; the new thread opens empty with a
   **Carried over** card above the composer's empty state: "Starts from a summary of
   ‹parent title›" and the summary text collapsed to three lines with Show more. A `422
   nothing_to_carry` shows "There's nothing here you can carry over."
4. **Edit.** The person's own question (asker null or the signed-in person) in a done turn shows
   an **Edit** text button (desktop on hover/focus, phone always visible under the bubble, as the
   existing per-turn controls behave). It turns the bubble into a text field with Cancel and
   **Ask in a branch**. Ask in a branch: if the turn's index is 0, open a new empty Ask with the
   edited text sent as its first question; otherwise fork as a Branch at the turn **before** it
   (the previous visible stored turn), open the branch, and ask the edited text there. The
   original thread is not changed. Empty text disables the button.
5. **Origin line.** A thread with `origin` shows under the header title one line: "Branched from
   ‹parent title›" or "New chat from ‹parent title›", the title a link that opens the parent; when
   `parent_title` is null: "Branched from a conversation you can't open" (no link). A thread with
   an empty title shows "Branch of ‹parent title›" / "From ‹parent title›" in the header and in
   Recent until its first question names it.
6. **Forks list.** The header's ⋯ menu gains **Branches (N)** when `forks.length > 0`; it opens a
   sheet (phone) / popover list (desktop) of the forks, newest first, each with a kind glyph,
   title (rule 5 fallback) and relative time; tapping opens it.
7. **Recent.** Rows with `origin_kind` show a small fork glyph before the title (new `fork` icon,
   tone text-2, accessible label "Branch" or "New chat from another") and use rule 5's fallback
   title. Nothing else in Recent changes.
8. **No regressions.** Ask, Stop, Try again, Ask again, captures, ratings, corrections, the doc
   panel, network recovery (spec 0219) and the phone edge fades behave as before. Light and dark,
   phone (390×844) and desktop.

## Acceptance tests

`apps/ui/tests/forks.test.mjs` against `mock-api.mjs` (the mock implements `/fork` with the same
shapes as spec 0227: branch copies turns up to the chosen one, split returns `carried` text):

- `ui_branch_from_here_opens_a_branch_with_the_turns_up_to_it` (1, 2, 5)
- `ui_branch_leaves_the_original_unchanged` (2)
- `ui_new_chat_from_here_shows_the_carried_summary` (3)
- `ui_nothing_to_carry_says_so` (3)
- `ui_edit_asks_in_a_branch_and_keeps_the_original` (4)
- `ui_edit_of_the_first_question_starts_a_new_chat` (4)
- `ui_origin_line_links_to_the_parent` (5)
- `ui_branches_menu_lists_forks` (6)
- `ui_recent_marks_forks` (7)
- `ui_viewer_can_branch` (1)
- `ui_forks_phone_light_and_dark_screens` (screenshots `apps/ui/docs/forks-*.png`, no overflow
  per `overflow.mjs`, touch targets ≥ 44 pt on the phone)

The existing `ui.test.mjs` suite passes unchanged.

## Out of scope

Side chats, running answers in the background (0229/0230). Version arrows (‹ 2/3 ›) inside one
conversation: edits open a branch instead.
