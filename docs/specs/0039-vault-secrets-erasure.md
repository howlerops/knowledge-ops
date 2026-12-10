# 0039: Vault: envelope encryption, a persistent secret store, and erasure of sources

- **Wave:** 19
- **Crates:** new `ko-vault`; `ko-graph`; `ko-interview` (ingest only)
- **Depends on:** 0008, 0014, 0038
- **Plan reference:** `docs/PLAN.md` sections 2 (Erasure), 7; HANDOFF "Secrets are in memory", "No erasure"

## Goal

Two gaps closed with one mechanism. Provider keys entered in Settings are lost on restart
because the only secret store is in memory; and the plan's erasure rule (each Source's
content encrypted with its own key, deleting the key makes it unrecoverable, a tombstone
stays in the ledger) is not built: source text sits in the graph in the clear forever,
including in every past commit.

## Files you own

- `crates/vault/**`
- `crates/graph/src/**`, `crates/graph/tests/**`, `crates/graph/AGENTS.md`, `crates/graph/Cargo.toml`
- `crates/interview/src/ingest.rs`, `crates/interview/tests/ingest_*.rs`
- Mechanical edits elsewhere only to keep the workspace compiling (list them).

`ko-vault` is in the lowest layer (it may depend only on `ko-kernel`). Use the `aes-gcm`
crate for encryption and `rand` (OS randomness) for keys and nonces; no hand-written crypto.

## `ko-vault`

```rust
/// Wraps and unwraps data keys. Production implementations call a cloud KMS.
#[async_trait] pub trait Kms: Send + Sync {
    async fn wrap(&self, tenant: TenantId, plaintext_key: &[u8]) -> Result<Vec<u8>, VaultError>;
    async fn unwrap(&self, tenant: TenantId, wrapped: &[u8]) -> Result<Vec<u8>, VaultError>;
}
/// One master key from configuration, per-tenant keys derived from it (HKDF). For single-node
/// and dev use; says so in its docs.
pub struct LocalKms;   // `from_master_key(&[u8; 32])`, `from_env("KO_MASTER_KEY")` (base64), `generate()` for tests

/// Where wrapped keys and ciphertexts live. Implementations: memory, and a directory of files.
#[async_trait] pub trait Blobs: Send + Sync {
    async fn put(&self, tenant: TenantId, name: &str, bytes: &[u8]) -> Result<(), VaultError>;
    async fn get(&self, tenant: TenantId, name: &str) -> Result<Option<Vec<u8>>, VaultError>;
    async fn delete(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError>;
    async fn list(&self, tenant: TenantId, prefix: &str) -> Result<Vec<String>, VaultError>;
}
pub struct MemoryBlobs; pub struct DirBlobs;   // DirBlobs::open(path): one subdirectory per tenant, atomic writes, 0600 files

#[derive(Clone)] pub struct Vault { /* Arc<dyn Kms>, Arc<dyn Blobs> */ }
impl Vault {
    pub fn new(kms: Arc<dyn Kms>, blobs: Arc<dyn Blobs>) -> Self;
    pub fn in_memory() -> Self;                         // LocalKms::generate + MemoryBlobs
    // named secrets (provider keys)
    pub async fn put_secret(&self, tenant: TenantId, name: &str, value: &str) -> Result<(), VaultError>;
    pub async fn get_secret(&self, tenant: TenantId, name: &str) -> Result<Option<String>, VaultError>;
    pub async fn delete_secret(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError>;
    pub async fn has_secret(&self, tenant: TenantId, name: &str) -> Result<bool, VaultError>;
    // content keys (one per source)
    /// Encrypts `plaintext` under a fresh data key, stores the wrapped key under `key_id`,
    /// and returns the ciphertext envelope to store wherever the caller likes.
    pub async fn seal(&self, tenant: TenantId, key_id: &str, plaintext: &[u8]) -> Result<Sealed, VaultError>;
    /// `Ok(None)` when the key has been shredded.
    pub async fn open(&self, tenant: TenantId, key_id: &str, sealed: &Sealed) -> Result<Option<Vec<u8>>, VaultError>;
    /// Deletes the key. Idempotent. After this `open` returns `None` forever.
    pub async fn shred(&self, tenant: TenantId, key_id: &str) -> Result<bool, VaultError>;
    pub async fn is_shredded(&self, tenant: TenantId, key_id: &str) -> Result<bool, VaultError>;
}
pub struct Sealed { pub nonce: Vec<u8>, pub ciphertext: Vec<u8>, pub alg: String }  // serde as base64 strings
```

Rules: AES-256-GCM with a random 96-bit nonce per seal and the tenant id and key id as
associated data (a ciphertext moved to another tenant or key id fails to open); secrets
are sealed the same way under their own data keys; nothing implements `Debug` or
`Serialize` in a way that shows key material or plaintext; errors never contain plaintext;
`shred` leaves a small marker so "shredded" is distinguishable from "never existed"; a
tenant can never read another's blobs. `ko-vault` sits below `ko-control`, so it does not
implement `ko-control`'s `SecretStore` trait itself: it exposes the four secret methods
above, and spec 0041 adapts them to `SecretStore` in `ko-worker`.

## `ko-graph`: sources are stored sealed

- `Graph` gains an optional vault: `Graph::with_vault(self, vault: Vault) -> Self`. Without
  one behaviour is unchanged (existing tests keep passing).
- With a vault, `Tx::add_source` stores `SourceContent::Sealed { sealed, language }` (a new
  kernel-compatible representation: add the variant in `ko-kernel` as a mechanical,
  serde-compatible addition) under key id `source:<source id>`; the plaintext never enters
  the store, so it is in no commit.
- Reading a source through `View` or the system path returns it **opened**: `Inline` when
  the key exists, `Shredded { at }` when it does not. Callers above the graph never see
  `Sealed`. Add `Graph::open_source(ctx, at, id)` for system callers (ingest).
- `Graph::erase_source(ctx, id, now) -> Result<Erasure, GraphError>`: requires
  `Action::Erase` (admins by default policy) or the source's own author; shreds the key;
  writes one commit on `main` that sets the source to `Shredded { at }`, marks every claim
  whose **only** remaining sources are shredded as `Retracted`, removes nothing else, and
  records the actor and cause. Returns the affected claim ids so the caller can settle
  beliefs and packs. Idempotent.
- `Graph::erase_person(ctx, person, now)`: erases every source authored by that person
  (same rule), and returns the totals. The Person node stays (the directory entry is not
  knowledge); note this in `AGENTS.md`.
- Search never indexes source text (already true); assert it with a test.

## `ko-interview` ingest

Reads sources through `Graph::open_source`; a shredded source is skipped as before.

## Acceptance tests

`ko-vault`: seal/open round trip; wrong tenant, wrong key id and tampered ciphertext fail;
shred makes open return `None` and is idempotent; shredded versus never-existed; secrets
CRUD and tenant isolation; `DirBlobs` survives reopen and uses 0600 files; `LocalKms` with a
different master key cannot open; nothing sensitive in `Debug` or errors.

`ko-graph`: `sealed_source_plaintext_is_in_no_commit` (scan every node in every commit of
the tenant's history through the raw store for the plaintext); `view_reads_source_opened`;
`erase_source_shreds_retracts_only_orphaned_claims_and_is_idempotent` (a claim with a
second, living source stays Active); `erase_requires_permission_or_authorship`;
`erased_text_unreadable_at_old_commits` (time travel to before the erasure returns
`Shredded`, not the text: the property an append-only ledger otherwise cannot have);
`erase_person`; `graph_without_vault_unchanged`.

`ko-interview`: `ingest_reads_sealed_sources`, `ingest_skips_erased_sources`.

Workspace fmt, clippy, tests green (three demos); `backends/omnigraph` builds and passes.

## Out of scope

API endpoints and worker wiring (spec 0041), a cloud KMS implementation, erasing chat
threads and memories (they are deleted from the head today; sealing them is a follow-up),
re-encryption and key rotation.
