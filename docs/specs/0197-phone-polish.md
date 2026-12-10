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
