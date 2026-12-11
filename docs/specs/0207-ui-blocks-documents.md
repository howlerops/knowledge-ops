# 0207 (code): the app draws answer blocks and edits versioned Vault documents

- **Wave:** 112
- **Crates:** none (`apps/ui`)
- **Depends on:** 0203, 0205, 0206

## Files you own

`apps/ui/**`.

## Read first

`crates/answer/AGENTS.md` ("Blocks (spec 0206)" and "Voice"), `docs/specs/0206-answer-blocks.md`
(the wire format), `crates/answer/src/blocks.rs` (types and limits to mirror),
`docs/evals/0206-answer-blocks.md` (real examples), `crates/api/AGENTS.md` (the section on
documents and versions, spec 0205), `docs/adr/0021-vault-documents-and-versions.md`,
`apps/ui/README.md` (spec 0203: text measuring, the overflow check, `AudiencePicker`).

The owner's words: "add in AGUI style components too. Like tables, charts, etc. and allow
generation of vault items directly from chats etc. they should be editable versioned too
like Claude does".

## What to build

1. **Blocks in answers.** Parse the answer text into Markdown and `ko:` blocks (mirror
   `parse_blocks`; an invalid or unknown fence is not shown as code: show nothing for it).
   Draw each natively, in the glass look, light and dark:
   - `table`: header, typed cells (numbers right-aligned, money and percent formatted with
     the unit), tap a header to sort, sideways scroll inside its card on a phone with the
     first column held, citation chips at the row end.
   - `chart`: bar, line, area, pie, drawn by the app (no chart library from a CDN; a
     small dependency bundled with the build is allowed if nsh can draw it, otherwise
     draw with views or SVG). Title, axis labels with units, legend, value shown on
     touch or hover, a "Table" switch that shows the same data as a table, colours that
     hold in both themes and are told apart without colour alone (labels or patterns).
   - `figures`: up to four tiles (label, value with unit, change). `steps`: numbered list
     with detail.
   - Every block: title, note, citation chips that open the same evidence as text
     citations, and a menu: Copy (Markdown fallback text), Save to the Vault.
   - While an answer streams, a block not yet closed shows a quiet placeholder of its
     type, never raw JSON.
2. **Save to the Vault from chat.** On an answer ("Save to the Vault" in its menu: the
   whole answer as a Markdown document, blocks written as their fallback Markdown) and on
   a block (table → `table` document as CSV, chart → `chart` document holding the block
   JSON, figures and steps → Markdown). A small sheet: name (suggested from the
   question), where it goes (personal or a team, with the 0203 `AudiencePicker`), an
   optional note. `POST /v1/files/documents` with `origin: {thread, message}`. After
   saving, the answer shows a chip linking to the document. "New document" in the Vault
   makes an empty Markdown, table or chart document the same way.
3. **Document view, like Claude's artifacts.** Opening a written document (or an
   editable text upload) shows it beside the chat or the Vault list on desktop and as a
   full sheet on a phone:
   - Markdown: the block editor of spec 0198, now saving. Table: a grid editor (edit
     cells, add and remove rows and columns, paste from a spreadsheet, column type).
     Chart: the drawn chart with its data in the grid editor and the kind, title and
     units as fields; the drawing updates as you edit.
   - Save is explicit ("Save version", optional note) and sends `base_version`; unsaved
     changes are marked and kept if the sheet is closed by accident (per-viewer draft in
     memory or local storage, wrapped in try/catch). 409 `version_conflict`: show that
     someone saved version n meanwhile, with "See their version", "Save mine as the next
     version" (re-send on the new base), "Discard mine".
   - Versions: a list (number, author, time, note, size, current), open any version
     read-only, compare it with the current one (changed lines or cells marked), restore
     (makes a new version). 410 `version_gone` says the version is no longer kept.
   - `editable: false` shows why (binary file, or not the owner or an admin).
   - Provenance: "Made from a chat" with a link to the thread when `origin` is present.
   - "Ask about this" starts a chat turn with the document attached (the existing
     attach-from-the-Vault path). "Ask for a change" does the same with the instruction,
     and the answer offers "Save as the next version" (Markdown answer → document text;
     a block of the document's kind → its table or chart).
4. **Mock API and tests** for all of it on phone and desktop: each block type drawn,
   sorted table, chart-to-table switch, streamed partial block, invalid fence hidden,
   save answer and block to the Vault, new document, edit and save, 409 flow, versions
   list, compare, restore, not editable, provenance. The 0203 overflow check runs on
   every new surface at 320, 375, 393 and 430 wide. Real-server test: create a document
   from an answer, edit it twice, restore version 1.
5. Screenshots of each block type, the save sheet, the document view (phone and
   desktop), the version list and the conflict state in `apps/ui/docs/`.

## Acceptance

`npx tsc -p .` clean, web build ok, `node apps/ui/tests/run.mjs` and
`node apps/ui/tests/run-real.mjs` pass, `scripts/adlc lane 0207 --owned-only`. If a
server route is missing or wrong for any of this, do not change the server: report it
exactly (route, what you needed) and build the UI against what exists.
