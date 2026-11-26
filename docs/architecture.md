# Architecture and implementation boundaries

`src/api.rs` exposes the console and `/api/v1`, protected-resource metadata, OAuth browser routes, and the official `rmcp` Streamable HTTP transport at `/mcp`. `src/service.rs` contains the common authorization and application operations for REST and MCP. The worker’s only provider coupling is `src/provider.rs`.

```mermaid
flowchart LR
  Browser[React console] --> API[Axum API + rmcp]
  Agent[OAuth MCP clients] --> API
  Browser --> KC[Keycloak + Google]
  Agent --> KC
  API --> PG[(PostgreSQL)]
  Worker[Rust account actors] --> PG
  Worker --> SQLite[(Per-account protocol SQLite)]
  Worker --> WA[WhatsApp linked device]
```

## Isolation and identity

API transactions set `app.owner_id` locally and every record query also carries explicit owner/account predicates. Composite foreign keys prevent cross-account message/media/source relationships. Forced PostgreSQL row policies cover tenant data; the API role has neither superuser nor BYPASSRLS privileges. The worker has a separate BYPASSRLS role for account supervision and retention. Credential lookup functions expose only the owner of a high-entropy session hash or the principal of a live API-key hash.

The `wa:read` scope explicitly includes Keycloak’s subject mapper so resource-bound access tokens identify the same user across clients. OIDC access tokens require RS256 signatures, the configured issuer, exact `/mcp` audience, and expiry. MCP also requires `wa:read`; direct sending needs `wa:send` and the current database grant. OAuth grants are bound to both client ID and Keycloak session ID: revoking one session cannot be undone by authorizing a new session for the same client. Revocation blocks subsequent requests and cancels queued operations. In-flight network work cannot be recalled. Personal keys have their own read-only grants and store only hashes.

The browser keeps opaque, HttpOnly, SameSite=Lax session cookies (Secure on HTTPS). Server-side encrypted tokens support refresh; introspection checks the identity session. PKCE, state-cookie binding, single-use authorization state, and ID-token nonce checks protect login. Browser mutations additionally require matching Origin and CSRF token. MCP accepts bearer authentication only.

The console’s Keycloak grant is a separate browser-controlled grant. It begins read-only as well. Each Google subject maps to one private workspace; linking requires explicit whole-account consent and an expected E.164 phone. The beta cap is three active accounts per workspace.

## Provider and recovery

`WaProvider` covers sending, enumeration, history, downloads, avatars, and Channel polling. `RustProvider` supplies the pinned SDK adapter. Expected phone validation occurs before ingestion; a saved or paired identity mismatch stops the actor. QR and pairing-code payloads are encrypted in PostgreSQL and only disclosed by owner-authenticated, expiring SSE responses.

An account owns a dedicated PostgreSQL session advisory lock. A separate monitor checks that exact connection and desired state every second with a two-second timeout, even while the actor does network work. Cancellation interrupts actor operations, blocks durability-hook writes, shuts down the protocol bot, then releases the lock. Process death releases the lock; a replacement converts dispatching sends to unknown and resumes safe jobs. The SDK’s own protocol retry machinery can resend the same protocol frame; the application never schedules a replacement operation.

The provider’s inbound durability hook commits application rows before acknowledging encrypted direct/group messages. Individual commits are idempotent; a partially committed batch can replay safely. The history capture hook decodes bounded chunks and persists projected messages before the history receipt. The SDK does not guarantee indefinite history replay. Channel/PDO event paths lack the same ACK gate; replayable Channel polling and explicit gaps are used instead.

Contacts arrive from history and full-sync contact actions; joined groups and followed Channels are enumerated from the protocol. No selected-chat filter is applied. Authenticated LID/phone mappings are applied before projecting history. Unresolved LIDs generate explicit account gaps and are not guessed. The sender is stored separately from the conversation and normalized through authenticated aliases to keep live/history deduplication consistent.

## Data and retention

Messages are unique by owner, account, source, sender, and protocol ID. Search uses a PostgreSQL full-text GIN index; names and phone identifiers have separate lookup indexes. Pages default to 50 and cap at 100, with encrypted source/account-bound cursors. Message order uses timestamp plus UUID. The result includes a history limitation even when no page is truncated.

Raw QR codes, message bodies, media content, and credentials are excluded from application logs. Application media bytes and protocol descriptors use XChaCha20-Poly1305. Session tokens use the same authenticated vault. Message/search tables and protocol SQLite rely on operator-provided encrypted volumes. SQLx’s PostgreSQL components are pinned behind a small facade because its optional SQLite driver conflicts with the provider’s native SQLite version; no alternate database engine is used.

A retention sweep runs every minute. Queries already exclude expired records, so sweep delay does not disclose content. Media deletion clears referencing messages, and deletion tombstones block later history replay. Queued outbox bodies are purged when dispatch starts and on queue-exit paths; unsent intents cancel after 24 hours while keyed fingerprints/operation metadata remain for reconciliation. Account deletion cancels the actor, removes its protocol directory, then cascades application rows. Workspace deletion revokes connections and deletes linked-account data; the minimal OIDC-subject mapping remains so revoked credentials cannot recreate access.

Channel polling uses 50-message pages, a maximum of 20 pages per turn, a persisted continuation cursor after each ingested page, and a checkpoint advanced only after catch-up reaches its boundary. Restarts can replay committed pages safely. Direct/group backfill uses the oldest persisted, non-deleted source-bound protocol anchor and requests exactly 50 messages. A successful request dispatch is not proof the phone returned history; job results say so explicitly.

## Keycloak compatibility adapter

Keycloak 26.8.1’s stock CIMD executor rejected the extra `token_endpoint_auth_methods_supported` field in Codex’s published client metadata during local validation. The small Java SPI under `deploy/keycloak/compat` changes only deserialization of extensible client metadata to tolerate unknown fields. It inherits URL, domain, redirect, client-authentication, grant, resource, and consent validation, and keeps Keycloak’s bounded HTTP fetch and cache handling. A typed-field negative test runs when the custom Keycloak image builds. No Java code is used for WhatsApp or the application backend.

Upstream still labels CIMD/resource indicators experimental; the exact image and provider revision are pinned. See the [Keycloak MCP guide](https://www.keycloak.org/securing-apps/mcp-authz-server). Remove the adapter only after rerunning the live metadata checks with a release that handles these documents correctly.

## Workspace trial

A workspace receives one 168-hour free trial beginning at its first successful expected-number connection. Restricted database triggers own the start time. Owner-scoped `workspace_access` rows are read-only to runtime API/worker roles; future paid boundaries require a trusted billing writer. The API/MCP and worker enforce expiry; controls, send-status reconciliation, unlink/deletion and logout remain available. See [trial/payment boundaries](trial-and-payments.md) for the $10/account/month offer and pending Stripe integration.
