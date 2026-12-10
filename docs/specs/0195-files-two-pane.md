# 0195 (code): Files list and detail side by side; content search in the UI

- **Wave:** 108
- **Crates:** none (`apps/ui`)
- **Depends on:** 0191; codes against 0194's route

## Files you own

`apps/ui/**` only.

## What to build

1. **Two panes on desktop**: on the Files screen the list stays loaded on the left and
   the opened file shows on the right (about 40/60, resizable if nsh's Resizable fits),
   driven by the existing router addresses so back/forward and deep links work and
   there is no second history: opening a file keeps the list's filters in the address
   (rework `enterList()` and the address handling as needed; 0191 left this because of
   it). Selected row highlighted; keyboard up/down moves the selection; closing the
   detail returns to the full-width list. On a phone the detail opens as a Sheet (or
   pushed page) over the list, and the list keeps its scroll position and filters.
2. **Content search**: the search field searches names and contents
   (`GET /v1/files?q=...&in=all|name|content`; each hit may carry
   `match: {in: "name"|"content", snippet}`): show the snippet under a content hit with
   the matched words emphasised, and a small Names/Contents/All control. Until the
   server ships it the field must keep working as today (ignore a missing `match`).
   Add it to the mock API.
3. **Erased account**: when any request answers 403 with code `person_erased`, show one
   clear message and sign the person out.
4. Glass look, both modes; tests in the mock suite (and the real suite for what the
   server already supports); screenshots `apps/ui/docs/glass-vault-twopane-*.png`;
   `tsc` clean; web build succeeds. All mock tests pass today (142): keep it so.

## Acceptance

Mock suite and real-server suite pass, `tsc -p apps/ui` clean, the web build with
`/var/tmp/nsh-0.8.0/src/target/release/nsh package App.tsx --target web` succeeds.
