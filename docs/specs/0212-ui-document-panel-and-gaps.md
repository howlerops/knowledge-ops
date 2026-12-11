# 0212 (code): document panel beside the chat, saved chips that last, sources kept, real blocks

- **Wave:** 113
- **Crates:** none (`apps/ui`)
- **Depends on:** 0207, 0209, 0211

## Files you own

`apps/ui/**`.

## What to build (each is a gap the owner asked to close; leave none)

1. **Panel beside the chat.** On desktop (and a tablet in landscape) a document opened
   from a chat (the "Saved in the Vault" chip, "Save as the next version", a document
   attached to the thread) opens in a panel to the right of the conversation, as Claude
   shows artifacts: the chat stays usable and scrolls on its own, the panel has the
   document's name, version, kind, the editor or drawing, Save version, Versions,
   compare and restore, "Open in the Vault", and close; the divider can be dragged and
   its width is remembered per viewer; the address bar reflects the open document
   (`/ask/<thread>?doc=<id>`), so reload and back/forward work. "Ask for a change" in the
   panel sends the turn in the same thread and, when the answer arrives, offers "Save as
   the next version" in the panel, with the change shown as a compare before saving. On
   a phone it stays a full sheet over the chat. One document component serves the Vault
   page and the panel: do not fork it.
2. **Saved chips that last.** On opening a thread, `GET /v1/files?origin_thread=<id>`
   (spec 0211) and show "Saved in the Vault: name" on each answer whose message id
   matches, after a reload and on another device. Drop the session-memory list. A
   document erased or no longer readable shows no chip.
3. **Sources kept.** A chart saved to the Vault keeps what it cites: the saved JSON
   carries its `cite` arrays and a `sources` list (for each cited number: the claim or
   source id the answer's citation points to, and its label), and the document view
   draws the chips and opens the same evidence, also in a later session. A saved table
   keeps a trailing "Sources" column holding the labels, and a Markdown save keeps a
   "Sources" list at the end with the labels the `[n]` marks refer to. Editing the data
   keeps the sources of untouched rows or series and marks edited ones as "edited, not
   from a source".
4. **Blocks against the real server.** Real-server tests using the scripted questions
   documented in `crates/api/examples/ko-server-scripted` (spec 0211): each block type
   drawn from a real answer, the rejected-number answer shows only its lead sentence,
   the third block shows as Markdown, save a real chart and a real table to the Vault,
   reload, the chip is there, open it in the panel, edit, save a version, sources still
   open evidence.
5. The 0203 overflow check on the panel at desktop widths 1024, 1280 and 1440 with the
   panel at its narrowest and widest, and on the phone sheet. Screenshots in
   `apps/ui/docs/` (`panel-*.png`).

## Acceptance

`npx tsc -p .` clean, web build ok, both suites pass, `scripts/adlc lane 0212 --owned-only`.
Anything in this list that cannot be built: stop and report why before finishing the
rest; do not ship it as a noted gap.
