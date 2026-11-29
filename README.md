# Whatsup

Rust WhatsApp MCP service and private multi-user web console. The API and worker are separate processes. The React console is served by the API; Keycloak brokers Google login; PostgreSQL stores tenant-scoped application data; each linked number has its own protocol SQLite directory.

This is an implemented beta candidate, **not a verified hosted release**. Local checks and the unpaired WhatsApp network probe are recorded in [verification](docs/verification.md). Google brokering, real linked-account traffic, and the named client matrix still require deployment credentials and dedicated accounts. No existing personal WhatsApp session was opened or reused.

## Run

1. Copy `.env.example` to `.env`, set mode `0600`, and supply the domain, Google OAuth credentials, database passwords, and a 32-byte hexadecimal `ENCRYPTION_KEY` (`openssl rand -hex 32`). Use URL-safe database passwords, for example generated hexadecimal values.
2. Provision encrypted persistent host directories at `POSTGRES_DATA_DIR` and `PROTOCOL_DATA_DIR`. Set the protocol directory owner to UID/GID `10001:10001`, mode `0700`. Compose binds these directories; it does not provide filesystem encryption.
3. Add the Google callback `https://<AUTH_DOMAIN>/realms/whatsup/broker/google/endpoint` to your Google OAuth application. Configure DNS for both domains and permit TCP 80/443 to Caddy.
4. Start `docker compose up -d --build`. The migration and database-grant jobs finish before the API/worker start.
5. Load the environment into an operator shell and run `KEYCLOAK_ADMIN_URL=https://<AUTH_DOMAIN> python3 scripts/bootstrap-keycloak.py`. This permits anonymous public-client DCR under the realm’s PKCE/consent policies. The Keycloak administration endpoint needs the configured bootstrap administrator.
6. Open `https://<DOMAIN>`, sign in, link a number, and add `https://<DOMAIN>/mcp` in your client. Connections begin read-only. Enable sending for a specific connection in the console.

[Website preview](docs/landing.png) · [Operations and restore](docs/operations.md) · [Client setup](docs/clients.md) · [REST examples](docs/rest.md) · [Architecture](docs/architecture.md) · [Port provenance](references/provenance.json)

## Development and checks

Rust 1.98.1, Node 24.16.0, PostgreSQL 16, and Docker are used here. Set `DATABASE_URL` to a migrated database and the remaining environment from `.env.example`; run `cargo run --bin migrate` as the database administrator, apply `deploy/grants.sql`, then use the separate API/worker roles for their respective processes. Start `cargo run --bin api`, `cargo run --bin worker`, and `npm --prefix web run dev`. Vite proxies `/api` and `/auth` to port 8080. For browser OAuth development, use `PUBLIC_URL=http://localhost:5173`, register that exact console callback, and configure the same resource URL in Keycloak.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
# Include the database tests against a disposable, administrator-owned database:
TEST_DATABASE_URL=postgres://postgres:password@localhost:5432/whatsup_test \
  cargo test --locked --all-targets -- --include-ignored --test-threads=1
npm --prefix web ci
npm --prefix web run build
cd web && npx playwright install chromium && npm test
```

`cargo run --bin probe` performs an unpaired network handshake, reports only receipt of a QR and its expiry, then deletes its temporary protocol store. It never displays the QR, pairs, or sends a message. It is optional and is not run by CI.

The pinned provider is `oxidezap/whatsapp-rust@135e1aebf9d62c06da17ae4516a90554a472c60e`. [`references/mechanic-helper`](references/mechanic-helper) is a read-only behavioral snapshot, including uncommitted source additions; the Go runtime is not part of Whatsup. `python3 scripts/verify-provenance.py` verifies its hashes.

## Boundaries

V1 reads personal chats, groups, followed Channels, available history, media, avatars, and receipts. Only direct text/media sending is exposed. Group/Channel publishing, joining/following, calls, SIP, official Business Cloud API and team sharing are excluded. A seven-day workspace trial is implemented; live payment processing remains unconfigured.

History is available-only, retained for at most 90 days from its message timestamp. Source identity is separate from the sender. LIDs require authenticated mappings. View-once content is skipped; disappearing-message expiry and incoming deletion tombstones prevent content from returning during replay. Media uses durable encrypted descriptors and bounded on-demand downloads.

Sending is a durable outbox operation. Persisted idempotency keys cannot be reused with another payload. Dispatch starts only with a current sending grant. An actual server ACK is distinct from delivery/read. A timeout or crash after dispatch leaves `unknown`; there is no automatic replacement send.

The local pilot is bounded to 20 active accounts globally and three per workspace. New grants remain read-only. Queued sends expire after 24 hours; their content is purged when dispatch begins while keyed fingerprints preserve retries. Process admission, authentication/SSE concurrency, ordinary job queues, and workspace media caches have positive configurable limits in `.env.example`. See [pilot upgrade and limits](docs/operations.md#pilot-hardening-and-upgrade) before migrating an existing installation.

For a complete repeatable local verification, set a disposable administrator-owned `TEST_DATABASE_URL` and run `scripts/verify-local.sh`. This runs the migration-upgrade and 20-account simulations, an encrypted synthetic restore drill, and dummy-credential container smoke checks. Reports and frontend output stay in ignored `artifacts/`; built local images remain available. It does not pair devices, send real messages, install timers, or publish anything.

The [minimal AWS infrastructure and scaling-notification plan](docs/aws-minimal-infrastructure.md) starts with two small EC2 instances and managed PostgreSQL. It includes staged resizing, CloudWatch/SNS alert definitions and host-agent configuration examples in `deploy/aws/`; these are planning artifacts, not an installed cloud deployment.

A [7-day free trial](docs/trial-and-payments.md) starts with the first successful number connection, with no card or automatic charge. The published paid offer is **$10 per linked WhatsApp account/month** (up to three). Optional Stripe test checkout and a customer portal are implemented and disabled by default; live charging, verified payment entitlements, seat reconciliation, and provider-backed acceptance remain pending. Trial expiry pauses sync/activity while account controls remain available.

## Bluegrain catalog listing

[`.bluegrain/product.json`](.bluegrain/product.json) supplies the shared Bluegrain
catalog card and product page. See [the contribution notes](.bluegrain/README.md)
for validation and the website import process. The bundle contains plain-text
product data and vector logos; website-owned templates render both views.
