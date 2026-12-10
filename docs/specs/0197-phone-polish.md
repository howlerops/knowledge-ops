# 0197 (fix): phone polish from the owner's screenshot of Ask

- **Wave:** 109
- **Crates:** none (`apps/ui`)
- **Depends on:** 0195
- **Reference:** `docs/specs/assets/0197-owner-phone-ask.png` (the deployed app in Safari on
  an iPhone, 2026-12-10; the owner: "we have some ux ui polish we need to do")

## Files you own

`apps/ui/**` only.

## What is wrong in the screenshot (fix each; then go through every screen for the same class of defect)

1. **Suggestion chips overflow.** The text of each chip runs past the pill's right edge
   ("...Competitors?", "...Customers?"). A chip must contain its text: size to content
   up to the row width, wrap to two lines or truncate inside the pill beyond that.
   Chips are stacked with ragged widths and centres: on a phone make them a tidy
   full-width list (leading aligned, equal width) or a horizontally scrolling row.
2. **Keyboard hint on a touch device.** "Enter to send · Shift+Enter for a new line · /
   to jump here" is shown on a phone, off-centre and cut off at the right edge. Hide
   keyboard hints when there is no hardware keyboard (coarse pointer / narrow width);
   where shown, they never overflow.
3. **Top bar.** A flat, nearly opaque strip with a hard bottom edge and the title "Ask"
   repeated above a large greeting. It should be glass over the wash with no hard edge,
   and should not repeat the screen name when the screen has its own large heading (the
   compact title appears only once content has scrolled under it).
4. **Browser chrome and safe areas.** The status-bar area is a grey band that does not
   match the page, and there is a band between the tab bar and Safari's toolbar. Set
   `theme-color` (light and dark) to the wash's edge colours, use `viewport-fit=cover`
   and the safe-area insets so the wash runs edge to edge and the tab bar sits the
   right distance above the home indicator/toolbar, in Safari and when installed to
   the home screen. Check what nsh 0.8.0's web packaging lets you set (index.html
   template, manifest) and say what it does not.
5. **Tab bar.** The Conflicts badge overlaps its icon; badge goes top-right of the icon
   without covering it, and large counts ("99+") fit. Tab labels must not touch
   ("Conflicts" and "Interviews" nearly collide): tighten or shorten responsibly.
6. **Composer.** The send button is low-contrast grey when empty and the field looks
   flat; make the disabled and enabled states distinct (accent when there is text), and
   the attach actions ("Upload a file", "From the Vault") read as tappable (44 pt
   targets).
7. **Greeting.** "What would you like to know, Admin?" uses the role-like display name
   and wraps awkwardly. Use the person's first name when there is a real one, otherwise
   no name; balance the wrap.

## Second screenshot: the bottom tab bar (`docs/specs/assets/0197-owner-phone-interviews.png`)

The owner: "More ux ui weirdness on the bottom nav. It's cut off but should be floating
and the padding is all honked." This is the first priority of this item.

8. **The bar does not float.** The page's wash stops in a straight line just under the
   bar and a flat grey band fills the rest down to Safari's toolbar, so the bar looks
   cut off and docked to an edge. The app's root must fill the dynamic viewport
   (`100dvh`, not `100vh` or a measured inner height that goes stale when Safari's
   toolbar shows or hides), the wash and the scrolling content must run under the bar
   to the bottom edge of the page, and the bar must sit above it with a clear, equal
   gap on the left, right and bottom (bottom gap = max(12 px, safe-area inset)), with
   content visibly passing under it. Verify at Safari's two toolbar states (expanded
   and collapsed) by testing several viewport heights (for example 844, 760, 664) and
   resizing while open; and with `viewport-fit=cover` in a standalone (home screen)
   viewport.
9. **Padding inside the bar.** Five equal-width cells; icon and label centred in each
   cell; the selected highlight is the same size in every cell, inset equally from the
   bar's edge on all sides (in the screenshot the highlight is jammed against the left
   end for Ask, and for Interviews the bold label is wider than its highlight and
   touches "Conflicts"). Labels use one weight in both states (use colour, not bold, for
   selection, so widths do not jump), one line, and fit at 320 px width without touching
   (shorten the font size a step before truncating). Equal top and bottom padding
   around icon and label; the bar's corner radius is half its height.
10. **Top bar on this screen**: same defect as item 3 (opaque strip, hard edge, title
    repeated above the large "Interviews" heading).
11. **Interviews form**: "Language" is a free-text field holding "en". Make it a picker
    of the languages the server accepts, showing names ("English"), defaulting to the
    person's language; "Topic" gets a placeholder with an example.

Add a mock-suite test for the bar's geometry at 320, 390 and 430 px widths and at two
heights: equal cell widths, the highlight inside its cell with equal insets, no label
overlapping a neighbour, equal left/right/bottom gaps to the viewport, and the page
background extending to the bottom of the viewport (sample the pixel colours of a
screenshot below the bar: not a flat band different from the wash).

## Third screenshot (`docs/specs/assets/0198-owner-phone-file-text.png`), layout only

12. On a file's detail the text box runs under the tab bar with no bottom inset (the
    last lines are hidden behind the bar and cut by the band below it), and the compact
    top bar is opaque. Same fixes as items 3 and 8; every scrolling screen gets a bottom
    inset equal to the bar's height plus its gap. (Rendering the markdown itself is
    item 0198.)

## Then, the whole app on a phone

Walk every screen at 390x844 and 430x932 in light and dark (Ask empty and with an
answer, a thread, Files list and detail, Conflicts, Interviews, Open questions,
Ontology, Ledger, Memory, Settings, Customise, More sheet, command palette, sign-in)
and fix the same classes of defect: text escaping its container, clipped or colliding
labels, touch targets under 44 pt, desktop-only hints, hard edges under glass bars,
content hidden behind the tab bar, inconsistent spacing. Add a mock-suite test that
fails on overflow: for each main screen at phone width, no text node's box extends
past its nearest pill/card/button ancestor and nothing extends past the viewport width.

## Evidence

Before/after screenshots at phone width for each fixed defect under
`apps/ui/docs/polish-*.png`; Read each yourself and compare with the reference
screenshot. Mock and real suites pass, `tsc` clean, web build succeeds.
