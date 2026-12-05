# 0051: The upload vault: files as evidence

Wave 22. Owner request (2026-12-03): "a vault for uploading items. These items can have
perceptions on them and can be uploaded into interviews, chats, etc. as supplementary
evidence and data."

Until now knowledge enters by interview, chat capture or connector. This adds the third
"hard data" path: a person hands the system a file. Part A (this spec's first half) is the
library and worker; part B (after spec 0048 lands) is HTTP and UI.

## Naming

The product name is **Vault** (what people see). The crate is `ko-files`, because `ko-vault`
already means the encryption layer. In code say "item" or "file", never "vault", for this
feature.

## Decisions taken by the lead (the owner may overrule; each is one line to change)

1. **An item is a `Document` plus `Source`s.** No parallel store: an uploaded file is a
   kernel `Document` (`connector: None`, `uri: "upload:<item id>"`) whose extracted text is
   one or more `Source`s. Everything that already works on sources then works on uploads:
   sealing, erasure, citations, ingest, conflicts, beliefs, packs, the index.
2. **The original bytes are kept, sealed.** Stored through `ko_vault::Vault` under the
   tenant's key (key id `file:<item id>`), never in the graph. Erasing the item shreds the
   bytes and every source of it. Limit 25 MB per file (configurable).
3. **Where an item lives decides who sees it** (labels and scopes as for any knowledge):
   - uploaded to the Vault: the uploader picks personal, a team, or company; default
     **personal** until they share it (least surprise);
   - uploaded into an interview: company scope, like the interview's own knowledge (0023);
   - uploaded into a chat thread: visible to the thread's readers only; it becomes company
     knowledge only through the existing one-click "save" (owner decision in 0032).
   The uploader may add sensitivity labels at upload; a label can be added later, and removed
   only by someone cleared for it.
4. **Evidence, not gospel.** Claims extracted from a file are facts *attributed to the
   document* (asserted by the document, uploaded by the person), and enter beliefs with the
   reliability of a document source, like connector documents. A file that disagrees with
   what people said raises a conflict in the normal way.
5. **Perceptions on an item.** Anyone who can read an item can add a perception about it
   ("this price list is out of date", "section 3 was never agreed"). It is stored as a
   `ClaimKind::Perception` claim whose subject is the Document, attributed to its author,
   with the author's choice of scope (default: the item's scope). Perceptions are shown with
   the item, are cited as views, never as facts, and lower or raise nothing by themselves;
   but a perception of the form "X is wrong/outdated" is offered to the conflict engine as a
   candidate against the claims drawn from that item.
6. **Formats in v1:** plain text, Markdown, CSV, JSON, HTML (text only), PDF (text layer),
   DOCX, and audio (transcribed with the tenant's speech-to-text provider; refused for a
   regulated tenant whose provider is not covered). Images and scanned PDFs are stored and
   attachable but give no text in v1 (`extraction: none`, said plainly in the UI); OCR and
   image description are a later spec. Anything else is stored as an opaque attachment.
7. **Content is checked, not trusted.** The type is decided from magic bytes, not the file
   name or the declared type. Archives are not unpacked. A parser failure or a parser running
   past its limits (time, output size 5 MB of text, DOCX/zip expansion ratio) marks the item
   `extraction: failed` with a plain reason; it never fails the upload or the worker.
   Extracted text is data: the extraction prompt already treats source text as quoted
   material, and a test must show that an instruction inside a file is not followed.
8. **Duplicates.** The same bytes uploaded twice into the same scope by anyone return the
   existing item (content hash kept as a keyed HMAC under the tenant key, so the hash does
   not reveal content across tenants or after erasure).
9. **Attachments.** An item can be attached to an interview (the interviewer is told a file
   was shared and may ask about it; its text is ingested with the session), to a chat thread
   or a single turn (the answer engine may read and cite it for that thread, within the
   asker's access), and to a conflict as evidence for a side. Attaching never widens who can
   read the item: a reader of the thread who may not read the item sees "an attachment you
   don't have access to".

## Part A: `ko-files` and the worker

### Files you own

- `crates/files/**` (skeleton exists; layer: beside `interview` and `answer`, so it may
  depend on kernel, store, policy, models, vault, graph, ontology, index)
- `crates/worker/src/{worker.rs,tenant.rs,queue.rs,runtime.rs,lib.rs,error.rs}`,
  `crates/worker/tests/files.rs`, `crates/worker/Cargo.toml`
- `crates/answer/src/**` only for item 5 of the API below (thread attachments as extra
  reading); additive.

Kernel: prefer no change. If a typed field is unavoidable, add it with `#[serde(default)]`
and report it; do not add enum variants that other crates match exhaustively.

### Public API (`ko-files`)

    pub struct Files                      // new(graph: Graph, vault: Arc<Vault>), with_stt(..), with_limits(..)
    pub struct Upload { name, declared_mime, bytes, placement: Placement, labels, now }
    pub enum Placement { Personal, Team(TeamId), Company, Interview(InterviewId), Thread(ThreadId) }
    pub struct Item { id, document, title, mime, size, uploader, placement, labels,
                      extraction: Extraction, sources: Vec<SourceId>, uploaded_at }
    pub enum Extraction { Pending, Done { chars, parts }, None { why }, Failed { why } }

    Files::upload(ctx, Upload) -> Result<Uploaded { item, duplicate: bool }, FilesError>
    Files::extract(sys_ctx, item) -> Result<Extracted, FilesError>   // idempotent; writes Sources
    Files::get / list(ctx, filter) / download(ctx, id) -> bytes      // download re-checks access
    Files::perceive(ctx, item, text, scope, now) -> Result<ClaimId, FilesError>
    Files::perceptions(ctx, item) -> Vec<..>
    Files::attach(ctx, item, Target) / detach / attachments(ctx, Target)  // Target: Interview, Thread, Turn, Conflict
    Files::share(ctx, item, Placement)    // personal -> team or company; never narrows silently
    Files::relabel(ctx, item, labels)
    Files::erase(ctx, item, now)          // uploader or Action::Erase; shreds bytes and sources

Every function takes a `&TenantCtx`. All reads go through views; nothing bypasses policy.

### Worker

- `Job::ExtractFile { tenant, item }`: run `extract`, then enqueue the normal ingest of the
  new sources when the placement is Company, Team or Interview. Personal and Thread items
  are extracted and indexed for their readers but **not** turned into company claims until
  shared or saved.
- `TenantRuntime::upload_file(..)` = `Files::upload` + enqueue `ExtractFile`.
- Share, relabel and erase settle beliefs and packs through the existing jobs.
- Metering: bytes stored and transcription seconds are metered.

### Acceptance tests

`crates/files/tests/`: `upload_stores_sealed_bytes_and_no_plaintext_in_any_commit`,
`type_is_decided_from_content_not_name`, `extracts_text_md_csv_json_html_pdf_docx`
(small fixtures checked in under `crates/files/testdata/`, made by hand or by script, not
downloaded), `scanned_pdf_and_image_are_stored_with_no_text`,
`oversize_and_zip_bomb_docx_are_refused_or_failed_without_panic`,
`audio_is_transcribed_and_refused_for_uncovered_regulated_tenant`,
`duplicate_upload_returns_the_same_item_in_scope_only`,
`personal_item_is_invisible_to_others_until_shared`,
`labels_restrict_readers_and_download`, `perception_is_a_view_attributed_to_its_author`,
`attachment_never_widens_access`, `erase_shreds_bytes_sources_and_retracts_claims`,
`two_tenants_same_bytes_do_not_meet`.
`crates/worker/tests/files.rs`: `company_upload_becomes_cited_knowledge`,
`personal_upload_makes_no_company_claims_until_shared`,
`thread_attachment_is_read_for_that_thread_only`,
`file_contradicting_an_interview_raises_a_conflict`,
`instruction_inside_a_file_is_not_followed` (scripted model sees it as quoted text; the
test asserts the prompt framing and that no action or claim follows from the instruction),
`interview_attachment_is_ingested_with_the_session`.

## Part B: HTTP and UI (after 0048; a separate work item 0052 will own `crates/api`, `apps/ui`)

Routes: `POST /v1/files` (multipart), `GET /v1/files`, `GET /v1/files/{id}`,
`GET /v1/files/{id}/content`, `POST /v1/files/{id}/perceptions`, `POST /v1/files/{id}/share`,
`PUT /v1/files/{id}/labels`, `DELETE /v1/files/{id}`, and `attachments` on thread ask,
interview reply and conflict evidence. MCP: `list_files`, `read_file`, `attach_file`.
UI: a **Vault** screen (list, filters, upload, item page with extracted text, perceptions,
where it is attached, who can see it); an attach control in the chat composer and the
interview reply box; attachments shown as chips on turns and as numbered sources in the
evidence panel. Slack: a file shared with the bot in a direct message is uploaded as
Personal and attached to that conversation.

## Out of scope

OCR, image understanding, spreadsheets beyond CSV, slides, virus scanning (documented as a
deployment hook: `KO_UPLOAD_SCAN_URL`), versioned re-uploads of the same item, folders.
