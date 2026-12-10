# 0031: UI redesign: a chat-first experience

- **Wave:** 11
- **Kind:** code (TSX, no Rust crate)
- **Depends on:** 0029
- **Plan reference:** `docs/PLAN.md` section 6.1; owner feedback of 2026-12-02 ("the UI/UX is
  rough; mimic best-in-class chat experiences")

## Goal

Spec 0029 delivered working screens with no design, and it shows: a tab bar, a form, grey
lines of text. This spec replaces the presentation with a chat-first product in the manner
of the best answer engines and assistants: a calm reading column, a composer that is the
centre of the empty state and docks to the bottom once a conversation starts, progress that
shows the work and then gets out of the way, numbered citations that open the evidence
beside the answer, and a sidebar for everything else.

It follows the conventions those products share. It does **not** copy any product's name,
logo, colours, illustrations or wording: the visual identity below is this product's own.

The typed API client, routing and behaviour from 0029 stay. This is a redesign of what is
rendered, plus a small number of new interactions.

## Files you own

- `apps/ui/**`
- `docs/adr/0008-ui-build-notes.md` (append what you learn)

If something here cannot be done in nsh's web target (a hover card, a sticky element, a
transition, a media query, dark mode), do not fake it and do not silently drop it: build the
nearest honest equivalent and list it in your report with what you tried.

## 1. Design tokens

Define once (CSS variables or nsh's theme mechanism) and use everywhere; no literal colours
or sizes in screens.

| Token | Light | Dark |
|---|---|---|
| `bg` (page) | `#FAFAFB` | `#101114` |
| `surface` (cards, composer, panels) | `#FFFFFF` | `#17191D` |
| `surface-2` (hover, user bubbles, chips) | `#F2F3F5` | `#1F2227` |
| `border` | `#E3E5E9` | `#2C3037` |
| `text` | `#16181D` | `#E8EAEE` |
| `text-2` (secondary) | `#5F6672` | `#9AA1AD` |
| `accent` | `#3B4CCA` | `#8E9BFF` |
| `accent-soft` (selected, citation chips) | `#ECEEFB` | `#1E2240` |
| `on-accent` | `#FFFFFF` | `#0E1020` |
| `warn` / `warn-soft` | `#9A5B00` / `#FFF4DE` | `#E3AE55` / `#2B2314` |
| `danger` / `danger-soft` | `#B3261E` / `#FDECEA` | `#F2857D` / `#2E1917` |
| `ok` | `#1E7A4C` | `#6CC495` |

Dark follows the system preference. Check contrast: body text at least 7:1 on `bg`,
secondary text at least 4.5:1, accent on `surface` at least 4.5:1.

- **Type:** the system UI font stack. Sizes: 13 (meta, chips), 15 (controls, sidebar),
  16 with line-height 1.65 (answer prose), 20 semibold (a follow-up question), 28 semibold
  with slightly tight tracking (the first question, the empty-state greeting). Numbers in
  chips and meters use tabular figures. Commit ids use the monospace stack at 13.
- **Space:** a 4-based scale (4, 8, 12, 16, 24, 32, 48). Reading column max width 760;
  composer max width 760; sidebar 264; evidence panel 400.
- **Shape:** radius 8 controls, 12 cards, 18 composer, full for chips and the send button.
  Hairline (1px) borders do the separating. Shadow only on the composer and floating
  panels: `0 1px 2px rgba(0,0,0,.04), 0 8px 24px rgba(0,0,0,.06)` (stronger in dark).
- **Motion:** 120 ms fade-and-rise for new rows, 180 ms slide for panels, a 1.2 s soft pulse
  for the active step. None when the system asks for reduced motion.
- **Focus:** a visible 2px `accent` ring on every interactive element; nothing is
  mouse-only.

## 2. Shell

```
┌──────────────┬───────────────────────────────────────────┬──────────────┐
│ sidebar 264  │              main (centred column 760)    │ evidence 400 │
│              │                                           │ (when open)  │
└──────────────┴───────────────────────────────────────────┴──────────────┘
```

**Sidebar** (`surface`, right hairline): the tenant name as a wordmark in text; a primary
"New question" button; navigation rows with an icon and label: Ask, Interviews, Conflicts
(with a count badge when there are open ones), Open questions, Ontology, Ledger; a "Recent"
section listing this session's threads by their first question (in memory; newest first;
selecting one restores it); at the bottom the person's name and roles with a menu holding
"Sign out". A collapse control hides it to a 56px icon rail. Below 900px wide it is an
overlay opened from a menu button in a slim top bar.

Rows a person cannot use (ledger and branches return 403 to members) stay visible but, after
the first 403, show a lock icon and the screen explains who can see it. Nothing fails
silently.

## 3. Ask

**Empty state.** Vertically centred in the main area: a greeting in the 28 style
("What would you like to know, Ann?", using the first name from `/v1/me`), then the
composer, then up to four suggestion chips. Suggestions are real: built from the tenant's
ontology types (`GET /v1/ontology`: "What do we know about our Customers?") and, when
there are open conflicts, "What do people disagree about?". No ontology means no chips
rather than invented ones.

**Composer.** A `surface` card with the composer radius and shadow: a multi-line text area
that grows with content up to 8 lines then scrolls, placeholder "Ask anything about the
company…", and a circular send button at the bottom right (accent when there is text,
disabled otherwise; becomes a stop button while a stream is running, which aborts the
fetch). Enter sends; Shift+Enter inserts a newline; Enter during IME composition never
sends. Under it, one line of 13 `text-2` hint text the first time only. `/` focuses the
composer from anywhere.

**After the first question** the composer docks to the bottom of the main area, centred on
the reading column, over a short fade of `bg` so text scrolls under it. The thread scrolls;
new content keeps the view pinned to the bottom unless the person has scrolled up, in which
case a small "Jump to latest" pill appears.

**A turn** is, top to bottom:

1. *The question* as a heading: 28 for the first in a thread, 20 for later ones. No bubble.
2. *The work block.* The acknowledgement from the server as the first line, in body text
   (it is written for this person; give it room). Under it one row per tool step as it
   arrives: a 16px status mark (pulsing dot while it is the latest step, check when a later
   event has arrived) and a human label, with the server's detail in `text-2`:

   | tool | label |
   |---|---|
   | `search` | Searching what's recorded |
   | `load_pack` | Reading the summary |
   | `walk_graph` | Following connections |
   | `check_conflicts` | Checking for disagreements |
   | `compose` | Writing the answer |

   When the terminal event arrives the rows collapse into one summary line in `text-2`
   ("Searched, read 1 summary, checked for disagreements · 4.2 s") with a chevron that
   expands them again. The acknowledgement stays visible above the summary.
3. *The answer* in the prose style, fading in. Markers like `[2]` in the text render as
   citation chips: 13px tabular number in an `accent-soft` pill, focusable. Activating a
   chip opens the evidence panel scrolled to that citation; hovering or focusing it
   highlights the matching source card.
4. *Callouts,* when they apply, as bordered boxes with an icon:
   - open conflicts: `warn` style, "People disagree about this", one line on what the
     disagreement is, and a link to that conflict;
   - `unanswered`: neutral style, "I couldn't answer that from what's recorded" and, when
     the server queued it, "It's been added to the questions to ask people" with a link;
   - `clarify`: the assistant's question in prose, and the composer takes focus;
   - an error mid-stream: `danger` style with the message, everything that already arrived
     stays, and a "Try again" button re-asks.
5. *Sources.* A row of up to four source cards (then "+N more" which opens the panel):
   each card is `surface` with a hairline border and shows the citation number, the
   statement clamped to two lines, a confidence meter (a 4px bar filled to the probability,
   `ok` at 75% and above, `accent` from 40%, `warn` below) with the percentage, and a small
   tag "fact" or "view" (for perceptions).
6. *Footer line:* overall confidence as words with the number available on hover or focus
   ("High confidence" at 0.75 and above, "Medium" from 0.45, "Low" below), then quiet icon
   buttons: Copy answer, Ask again.

**Evidence panel** (right, `surface`, left hairline, slides in; a full-height sheet over the
content below 1100px): header "Evidence" with the count and a close button (Esc closes,
focus returns to the chip). One block per citation: number, the full statement, the meter
and percentage, the kind, the number of underlying sources, and "Part of an open
disagreement" with a link when it is. The active citation has an `accent` left rule.

**Context across turns.** Each request also sends `history`: the previous turns of the
thread as `[{ question, answer }]`, newest last, at most three. The server ignores the
field today (spec 0032 will use it); sending it now means the UI needs no change later.
Until then say nothing false: do not label follow-ups as "in context".

## 4. Interviews

The same thread and composer, as a conversation: the interviewer's messages as assistant
prose under a small "Interviewer" label; the person's replies as right-aligned bubbles
(`surface-2`, radius 16, max 80% of the column). Each reply shows a quiet "Saved" tick once
the server has accepted it. The composer has a lock toggle at its left: when on, the
composer border turns `warn` and a line reads "Only people cleared for confidential
knowledge will see this reply"; the sent bubble carries a small lock. The header shows the
topic and a "Finish" button; finishing shows a closing card ("Thanks. What you said is being
added to what the company knows.") and offers a new interview. Starting one is a compact
card: topic, language, start.

## 5. The other screens

All use the reading column, a 28 page title with a one-line description in `text-2`, and
designed empty, loading (skeleton rows, not spinners) and error states.

- **Conflicts.** One card per conflict: the summary as the card title; the two statements
  side by side (stacked under 700px) as panels with their meters; under each a "This one
  is right" button. Choosing reveals, inside the card, a note field and "Confirm"; "Both
  can be true" is a secondary action with the same note step. After resolving, the card
  becomes a single resolved line with an undo-free plain confirmation. A 403 explains that
  a lead or the area's owner decides.
- **Open questions.** Ranked rows: the question, a tag when it came from a disagreement,
  and "Answer this" which starts an interview with that topic.
- **Ontology.** Two panes: types and relations in a list, the selected type's properties
  and description beside it. When an `ontology/*` branch exists, a banner "A proposed
  change is waiting for review" opens the diff: added lines on an `ok`-tinted row, removed
  on `danger`-tinted, changed on `warn`-tinted, monospace; a primary "Merge" and a note of
  who may merge. The propose form is a secondary action behind a button.
- **Ledger.** Rows: relative time (absolute on hover or focus), an actor chip with an icon
  by kind (person, agent, connector, skill, system), a cause chip, the message, and the
  short commit id in monospace. Virtualised.
- **Sign in.** A centred card: wordmark, one line on what this is, the token field, a
  button. Errors inline.

## 6. Icons

Draw a small set of simple line icons as inline SVG (16 or 20px, 1.5px stroke, round caps,
`currentColor`): send, stop, plus, menu, chevrons, close, check, dot, lock, copy, retry,
search, book (summary), branch (connections), scale (disagreement), pen (compose), person,
bot, plug, spark, gear. No emoji as icons, no icon font, nothing fetched from the network.

## 7. Test data

Make the mock API worth looking at: a tenant "Northwind", a multi-paragraph answer with
four citations (three facts and one view, varied probabilities), an open conflict, an
unanswerable question, a clarifying case, several ledger commits of different actor kinds,
an ontology with five types and one waiting proposal, and a slow stream (400 ms between
events) so progress is visible.

## Acceptance

- The 0029 behaviours still hold: every existing Playwright check passes, updated only
  where its selectors changed.
- New checks, in `apps/ui/tests/`:
  - `ui_empty_state_composer_centred_then_docked`
  - `ui_enter_sends_shift_enter_newline`
  - `ui_stop_button_aborts_stream`
  - `ui_steps_collapse_to_summary_and_expand`
  - `ui_citation_chip_opens_evidence_at_that_citation_and_esc_restores_focus`
  - `ui_sources_overflow_opens_panel`
  - `ui_conflict_callout_links_to_conflict`
  - `ui_unanswered_and_clarify_states`
  - `ui_stream_error_keeps_content_and_retry_works`
  - `ui_history_sent_with_follow_up` (the request body carries the previous turn)
  - `ui_suggestions_come_from_ontology`
  - `ui_sidebar_collapse_recents_and_locked_rows`
  - `ui_interview_bubbles_confidential_lock_and_saved_tick`
  - `ui_conflict_resolve_two_step_confirm`
  - `ui_keyboard_only_ask_and_open_evidence` (no pointer events)
  - `ui_mobile_layout_sidebar_overlay_and_evidence_sheet` (390 by 844)
  - `ui_dark_mode_tokens_applied` (emulate the dark colour scheme; check computed colours)
- Screenshots under `apps/ui/docs/` at deviceScaleFactor 2, replacing the old ones:
  `ask-empty.png`, `ask-working.png`, `ask-answered.png`, `ask-evidence.png`,
  `ask-disagreement.png`, `interview.png`, `conflicts.png`, `ontology-proposal.png`,
  `ledger.png`, `ask-answered-dark.png`, `ask-answered-mobile.png` (emulating a phone by
  name, without setting deviceScaleFactor).
- **Look at every screenshot yourself with the Read tool and iterate until each one is
  something you would show a customer.** Check alignment, spacing rhythm, text clipping,
  contrast in dark mode, and that nothing overlaps at the phone size. Say in your report
  what you changed after looking.
- `apps/ui/README.md` documents the tokens file and the component inventory.

## Out of scope

Conversation memory on the server (spec 0032), feedback buttons (no API), attachments, model
or mode pickers (the product has one mode), voice, skills and connector screens, a logo.
