# 0203 (fix): phone layout: nothing leaves its box, share picker, step lines

- **Wave:** 111
- **Crates:** none (`apps/ui`)
- **Depends on:** 0197, 0198, 0202

## Files you own

`apps/ui/**`.

## Evidence

The owner's iPhone screenshots (Safari, 393 pt wide) are in `docs/feedback/2026-12-11-phone/`
(1 to 6). Read every one before you start. Their words: "Buttons with improper padding.
Buttons out of place, things going out of their containers, unreadable text, bad CTA for
the sharing function (should be a popover or something more modern)".

## What is wrong (each must be fixed, and the cause found, not covered up)

1. **Text is wider than its box on the real phone** (2, 5, 6, also 1 and 4): paragraphs
   run past the right edge of cards and of the page, and button labels touch or pass the
   right end of their pill ("Check saved statements again", "Share with the … team").
   This does not show in Chromium at the same width, so the text is being measured
   narrower than iOS Safari draws it. Find why (candidates: the font used to measure is
   not the font drawn, the web font loads after measuring, `-webkit-text-size-adjust`,
   letter spacing, measuring before the layout width is known) in the nsh 0.8.0 source
   at `/var/tmp/nsh-0.8.0/src` and in `apps/ui`, and fix it where the cause is (app,
   `host.js`, or a documented workaround). No WebKit is installed here: show the cause
   by reasoning from the source plus a Chromium reproduction that forces the same
   condition (for example a different or late-loading font, or a text size adjustment),
   and make the layout hold under that condition. State plainly in your report what you
   could not prove without an iPhone.
2. **Conflicts card (5):** "This one is right" hangs out of the bottom of its statement
   box, there is a large empty gap above it, and the long statement passes the right
   edge. The buttons belong inside the box with even spacing.
3. **Ask answer (1):** citation chips cover the ends of words ("clo", "fi", "commo") and
   lines pass the right edge. Chips must sit after the word with a small gap and wrap
   with the text.
4. **Ask callout (2):** the "People disagree about this" text passes the right edge of
   its card; the "See the disagreement" link has its chevron jammed against the text.
5. **Ask progress steps (3):** every line shows the title and the detail run together
   ("Reading the summaryLoading the summary for Tallyworks"). Show one line a step: the
   title, then the specific part of the detail in a quieter colour on its own line or
   after a separator, never the same words twice ("Writing the answer" once).
6. **Sharing a file (4):** a column of "Share with the X team" pills. Replace it with one
   "Share" control that opens a popover on desktop and a bottom sheet on a phone: a
   searchable list of teams (and "Everyone") with a check on those it is shared with,
   tap to share or stop sharing, with the current audience shown as chips beside the
   control. Same API calls as today. Use the same control wherever else the app shares
   with teams, if it does.
7. Then sweep every screen at 320, 375, 393 and 430 wide under the forced condition from
   item 1 and fix any other text or button that leaves its box. Add a test helper that
   fails when any visible text node's box passes the right edge of its nearest card or
   of the viewport, and run it on every screen in the mock suite.

## Acceptance

`npx tsc -p .` clean, web build ok, `node apps/ui/tests/run.mjs` and
`node apps/ui/tests/run-real.mjs` pass with the new overflow check on every screen,
before and after screenshots at 393 wide for items 2 to 6 in `apps/ui/docs/`,
`scripts/adlc lane 0203 --owned-only`.
