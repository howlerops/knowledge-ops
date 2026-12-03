# 0048: Erasure, voice, admin and Postgres over HTTP; the Omnigraph server at parity

Wave 21. Depends on 0041 (runtime wiring), 0040 (sign-in), 0042 (voice), 0044 (Postgres),
0049 (Slack router).

## Files you own

- `crates/api/**`
- `backends/omnigraph/src/bin/**` and its `Cargo.toml` (the server binary only)
- `apps/ui/src/**`, `apps/ui/tests/**`, `apps/ui/README.md`
- `docs/DEPLOY.md`, `deploy/**` (environment variables only)

## Routes

All under the existing authentication and CSRF rules; every one writes an audit ledger entry.

| Route | Who | What |
|---|---|---|
| `DELETE /v1/sources/{id}` | author, or `Action::Erase` | erase a source; 200 with `{already_erased, retracted_claims}` |
| `POST /v1/people/{id}/erase` | admin (`Action::Erase`) | erase every source a person authored |
| `GET /v1/interviews` | the caller's own; admins see all | list sessions with state, so one can be resumed |
| `POST /v1/interviews/{id}/voice` | the interviewee only | one voice turn: audio in, transcript and interviewer reply (text, optional audio) out |
| `PUT /v1/roles/{role}/clearances` | admin | set a role's label clearances |
| `GET /v1/audit?since=&until=&cursor=` | admin | export ledger entries as JSON lines, paged |
| `POST /v1/admin/reindex` | admin | enqueue `Job::Reindex` |
| `POST /slack/events`, `POST /slack/commands` | Slack signature | mount `ko_slack::router` (spec 0049) when `KO_SLACK_SIGNING_SECRET` is set |

**Voice ordering is a security rule:** check that the caller is the session's interviewee,
the session is open, the content type is in `ko_voice::SUPPORTED_MIME` and the body is at
most `MAX_AUDIO_BYTES` *before* any byte is sent to a speech provider. A regulated tenant
whose speech provider is not covered is refused (use `VoiceSessions::with_regulated`).
Audio is never stored; only the transcript is (owner decision).

## Server binaries

`ko-server` and `ko-server-omnigraph` read the same environment and behave the same:

- `KO_DATABASE_URL`: when set, use `PgRegistry`, `PgMeter`, `PgSessions` and the Postgres job
  queue (write the `JobQueue` adapter over `PgQueue` here), running migrations at start.
  Unset: today's file or memory implementations.
- `KO_VAULT_DIR` plus `KO_MASTER_KEY` (base64): a `DirBlobs` vault with `LocalKms`. Unset in
  a non-dev start (no `KO_DEV_TOKEN`) is a startup error: never run production with secrets
  in memory.
- `KO_EMBEDDINGS_*` (base URL, model, key name): turn the index on.
- `KO_OIDC_*`, `KO_PUBLIC_URL`, model settings, `KO_ALLOW_PRIVATE_MODEL_HOSTS`, region:
  `ko-server-omnigraph` gains everything `ko-server` already reads (it has none of these).
- Quotas: `KO_QUOTA_QUESTIONS_PER_DAY`, `KO_QUOTA_TOKENS_PER_DAY` per tenant, checked against
  the meter before a model call; over quota answers 429 with a plain reason.

Document every variable in `docs/DEPLOY.md` and the Helm values and compose file.

## UI

- Sources: an "Erase" action with a confirmation that says what cannot be undone.
- Settings: role clearances editor (admin); audit export download; "Rebuild search index".
- Interviews: the list comes from `GET /v1/interviews`, with "Resume".
- Voice: file upload of a recorded answer on an interview turn (microphone capture is not
  possible from nsh TSX, ADR 0004); play the returned audio when present.

## Acceptance tests

`crates/api/tests/`: `erase_source_as_author_and_as_admin_and_refused_for_others`,
`erased_text_is_gone_from_answers_and_history`, `voice_refuses_a_stranger_before_transcribing`
(the fake speech provider records zero calls), `voice_turn_round_trip`,
`voice_refuses_oversize_and_unsupported_audio`, `interviews_list_is_scoped`,
`role_clearances_change_what_a_member_can_read`, `audit_export_is_paged_and_admin_only`,
`over_quota_is_429`, `missing_vault_is_a_startup_error_without_a_dev_token`,
`enqueue_failure_is_503`. UI suites: one mock test per new screen element, and one real-server
test each for erase and for resume. Postgres paths are tested only where `KO_TEST_DATABASE_URL`
is set (as in 0044); say in the report whether they ran.
