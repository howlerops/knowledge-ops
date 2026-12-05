# ko-vault

Envelope encryption, key management, an encrypted secret store and the content vault used for erasure.

Read the root `AGENTS.md` first. Spec: `docs/specs/0039-vault-secrets-erasure.md`.

## Commands

    cargo test -p ko-vault
    cargo clippy -p ko-vault --all-targets -- -D warnings

## Invariants

- Layer: lowest (depends only on `ko-kernel`). It does not implement `ko-control`'s
  `SecretStore`; spec 0041 adapts `put_secret`/`get_secret`/`delete_secret`/`has_secret` in `ko-worker`.
- All cryptography lives in `src/crypto.rs` and uses `aes-gcm` (AES-256-GCM, random 96-bit nonce
  from OS randomness), `hkdf` + `sha2` (per-tenant wrapping keys in `LocalKms`). No hand-written crypto.
- Associated data binds every ciphertext to purpose, tenant and name: `ko-vault/<secret|content>/v1/`
  + tenant uuid + secret name or key id. A ciphertext moved to another tenant or name fails to open.
- Layout in `Blobs` (per tenant): `secret/<name>` (JSON: wrapped data key, nonce, ciphertext),
  `key/<key id>` (wrapped data key of a content key), `shred/<key id>` (marker holding the shred time).
- `shred` writes the marker first, then deletes the key; it is idempotent. `open` returns `Ok(None)`
  for a shredded key and for one that never existed (use `is_shredded` to tell them apart); it returns
  `Err(Decrypt)` when the key exists but the envelope is for another tenant/key id or was altered.
  `seal` refuses a shredded key id (`Shredded`) and reuses the live key of an id it has seen (a retried
  write does not orphan ciphertexts).
- Nothing prints key material or plaintext: `SecretKey`, `LocalKms`, `Sealed`, `Vault`, `MemoryBlobs`
  have hand-written `Debug`; errors are fixed strings. Keys are zeroized on drop.
- `DirBlobs`: one directory per tenant (0700), files 0600, written to a temp file, fsynced and renamed.
  Names are percent-escaped, so a name can never be a path, `.`/`..` or a dot-file.
- `LocalKms` is for single-node and development use: the master key lives in the process and its
  configuration. Production uses a cloud `Kms`. Rotation and re-encryption are out of scope.
