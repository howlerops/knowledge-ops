# 0207 (code): the app draws answer blocks and edits versioned Vault documents

- **Wave:** 112
- **Crates:** none (`apps/ui`)
- **Depends on:** 0203, 0205, 0206

Draft; the lead completes it when 0203, 0205 and 0206 have landed.

1. Answer blocks (0206) drawn natively: sortable table that scrolls sideways inside its
   card on a phone, charts (bar, line, area, pie) with a legend, values on touch, light
   and dark, and a "show as table" switch; figures; steps. Each block has a menu: copy,
   save to the Vault.
2. "Save to the Vault" on an answer, a block, or a selection: makes a 0205 document
   (Markdown, table or chart), with a name suggested from the question, placement and
   sharing chosen in the 0203 share control, and a link back to the thread.
3. A document view like Claude's artifacts: beside the chat on desktop, a full sheet on a
   phone; block editor for Markdown, grid editor for tables, data and options for charts;
   save makes a version (409 shows the other person's version and offers to keep either);
   a version list with author, time and note, view any version, compare with the
   current one, restore. "Ask about this" and "ask for a change" from the document start
   a chat turn whose result can be saved as the next version.
4. Mock API, tests on phone and desktop, the 0203 overflow check on every new surface.
