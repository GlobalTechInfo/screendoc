# Remote storage and team sharing: evaluation

**Status:** evaluation only. No remote-storage code exists in screendoc, and
none should be written until the designs below are reviewed. This document
is the written threat model, key-management design, access-control model
and operating-cost assessment that SDOC-043 requires before any
implementation.

## Product guardrails

Any future remote feature must keep these invariants:

- Local recording stays fully functional without an account, API key or
  network access.
- Remote storage is opt-in per session; nothing is uploaded implicitly.
- Encryption and key ownership are explicit: the user's key encrypts the
  data, and the server never receives a usable key.
- Access control is enforced server-side, never only in a client.
- Share links support revocation and expiration.
- Audit logs never contain terminal contents.
- No hosted service or API key is required for the core workflow.

## Use cases considered

1. A developer backs up encrypted recordings to their own storage.
2. A team shares a recorded guide with reviewers through expiring links.
3. CI uploads recorded artifacts for a pull request review.

Use case 3 is already served by ordinary CI artifacts (see
`docs/ci.md`) and needs nothing new. Cases 1 and 2 are what a remote
subsystem would enable.

## Threat model

**Assets:** terminal content (may contain secrets), session metadata,
the user's key, share links, and server-side audit records.

**Actors:** the user, team members with access, the service operator, a
network attacker, and an attacker holding a stolen link or token.

| Threat | Mitigation |
|---|---|
| Server or operator reads recordings | Client-side encryption; the server stores ciphertext only |
| Stolen share link | Short expiry (enforced server-side for retrieval; already-downloaded copies cannot be recalled), revocable tokens, optional passphrase, access limited to one session |
| Stolen user token | Token scoped to an account, revocable, short-lived, auditable |
| Link guessing or enumeration | 128-bit random share ids, rate limiting |
| Metadata leakage | Encrypt names and titles too; the server sees sizes and timestamps only |
| Tampering or deletion on the server | Authenticated records (the `SDOC2ENC` model) plus per-object content hashes in a signed manifest |
| Traffic analysis | TLS, no content-dependent sizes beyond record granularity |
| Supply-chain compromise of the client upload path | The upload path is opt-in and isolated; local sessions are unaffected |
| Replay of old uploads | Per-object ids and versioned manifests |

**Out of scope:** an attacker with both ciphertext and the user's key
(equivalent to local compromise today).

## Key-management design

- **Key ownership:** the existing `~/.screendoc/key` stays the root key.
  A share is encrypted with the session key, then wrapped for recipients.
- **Sharing a session:** derive a per-share content key, encrypt the
  payload, and wrap the content key for each recipient (public-key
  wrapping, e.g. X25519 + HKDF + AES-GCM, or a passphrase-derived key for
  link sharing with scrypt/Argon2id).
- **Server knowledge:** the server holds only wrapped keys and
  ciphertext; it cannot decrypt.
- **Revocation:** deleting the share removes the wrapped keys; already
  downloaded ciphertext cannot be recalled (documented limitation, like
  any shared file).
- **Expiration:** enforced by the server for retrieval and by the link's
  own wrapped-key lifetime.
- **Backup responsibility:** losing `~/.screendoc/key` loses access, as
  today; no key escrow.
- **Libraries only:** no custom cryptography; use audited crates for
  X25519, HKDF, Argon2id and AEAD.

## Access-control model

- Accounts with a per-account token (hashed at rest) and optional SSO.
- Roles per share: `owner` (create/revoke), `viewer` (download).
- Share links are capabilities: unguessable ids, optional passphrase,
  expiry, download limits, revocable by the owner.
- Server-side enforcement on every request; the client is never trusted
  to filter.
- Audit log records: who, when, which session id (opaque), action. Never
  terminal content, titles or commands.
- Rate limits and abuse controls on upload and download.

## Operating-cost assessment

Rough per-session sizes: a 5-minute recording is typically 1–10 MB of
cast text (encrypted ~ the same); rendered videos are 10–100× larger.

| Item | Assumption | Rough cost driver |
|---|---|---|
| Object storage | 2 GB per active user, growing | ~$0.02/GB-month |
| Bandwidth | 4× storage per month (uploads + downloads) | egress dominates |
| Compute | key wrapping, auth, audit | negligible per request |
| Database | accounts, shares, audit | small |
| Operations | on-call, backups, TLS, abuse handling | the dominant cost |

Conclusion: storage is cheap; egress, operations and abuse handling are
not. A self-hostable single-binary server would keep operations small for
teams that already run infrastructure.

## Recommendation

**Defer implementation.** Rationale:

- The local-first product covers the documented workflows, and CI artifact
  upload already covers automation.
- Sharing today works with any file transport (the self-contained HTML
  player, Markdown, cast, or video) plus the user's existing storage.
- A remote subsystem adds a server, accounts, abuse handling and a key
  ceremony, all of which must be designed and reviewed first.

Prerequisites before implementation starts: reviewed versions of this
document's key-management and access-control sections, a concrete server
deployment story (self-hosted first), and tests for revocation and expiry.
