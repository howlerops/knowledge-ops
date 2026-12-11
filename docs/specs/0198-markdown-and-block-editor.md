# 0198 (code): markdown shown properly; block editing where text is edited

- **Wave:** 109
- **Crates:** none (`apps/ui`)
- **Depends on:** 0197
- **Reference:** `docs/specs/assets/0198-owner-phone-file-text.png` (a markdown file's text
  shown raw in a monospace box). The owner: "we should properly show markdown and ideally
  use the editor from the nsh gallery for a block style editing experience if possible
  anywhere we show text like this".

## Files you own

`apps/ui/**` only. No server change in this item: where editing needs a route that does
not exist, build the viewing side, and list exactly what the server would need (route,
body, semantics) in your report.

## Study first

The gallery's "Block editor" app and the `RichEditor`, `Editor` and `TextView` elements
(live at https://nsh.dev/play/gallery/index.html, source under
`/var/tmp/nsh-0.8.0/src/examples/gallery` and `examples/nsh-gallery-ui`; skills under
`/var/tmp/nsh-0.8.0/src/skills/`). Use what nsh 0.8.0 ships; do not write a markdown
parser or an editor from scratch if nsh has one, and do not add npm dependencies (the
app has none) unless nsh offers nothing: say what you found.

## What to build

1. **One rendered-text component** used everywhere the app shows prose that may be
   markdown: the text read from a file (the screenshot), answers and thread messages,
   interview questions and transcripts, memory entries, claim and source text in
   evidence panels, ledger entries, ontology descriptions. Headings, emphasis, lists,
   links (opened safely: no script URLs, external links marked), block quotes, code
   spans and blocks, tables (scroll sideways on a phone, do not break the layout),
   horizontal rules. Plain text with no markdown still reads well (paragraphs kept).
   Never interpret raw HTML in the text. Non-markdown files (CSV, plain text, code)
   keep a suitable view: a table for CSV when small, monospace for code.
   Citations and highlights that the app already overlays on answer text must keep
   working on rendered text.
2. **Raw/rendered toggle and copy** on file text; long documents stay fast (virtualise
   or page: a 1 MB markdown file must not freeze a phone).
3. **Block-style editing** with nsh's RichEditor/block editor wherever the app already
   lets a person write or edit prose: the ask composer stays a simple field, but
   memory entries, corrections, capture/save text, interview replies (optional: say
   why if not), ontology descriptions and customisation text get the block editor
   when the text is longer than a line, with markdown as the stored form (round-trip
   tested: what is loaded, edited and saved is valid markdown and unchanged where the
   person did not edit). Slash menu or toolbar for block types as the gallery shows,
   working by touch on a phone (44 pt targets, the toolbar above the keyboard).
4. **Editing a file's text**: if the server has a route that saves a new version of a
   file's text, use it (Edit on a markdown or text file opens the block editor; saving
   makes a new version; say how it interacts with extraction and erasure). If there is
   no such route, do not fake it: show the file read-only and specify the route in your
   report.
5. Glass look in light and dark, phone and desktop; tests in the mock suite for
   rendering (each construct, the no-HTML rule, link safety, a large file) and for the
   editor round trip; screenshots `apps/ui/docs/markdown-*.png` and `editor-*.png`
   that you have read yourself.

## Acceptance

Mock suite and real-server suite pass, `tsc -p apps/ui` clean, the web build succeeds.
