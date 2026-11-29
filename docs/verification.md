# Verification record

## Release-readiness follow-up — 2026-11-28 local / 2026-11-29 UTC

The repository is now public. A fresh [main workflow](https://github.com/bluegrain-private/mcp-whatsup/actions/runs/46217979025) started its jobs, so the earlier account-level runner block no longer prevented this run. Its web and container jobs passed. The Rust job failed while creating PostgreSQL: GitHub's argument parser treated the single-quoted health command incorrectly and passed `-U` to Docker. The follow-up changes use double quotes. The local authentication cache test also exposed a timing assumption: repeatedly generating RSA signatures could consume the ten-second unknown-key throttle. It now reuses one pre-signed unknown-key token while retaining its fetch-count assertions.

The first [PR workflow](https://github.com/bluegrain-private/mcp-whatsup/actions/runs/46218907558) passed all 49 ordinary Rust/database tests, web checks and container smoke, then exposed a backup recovery defect on the minimal runner. Missing `rg`, masked by `|| true`, erased the restart list and left previously running services stopped after a successful backup. Backup selection now uses Bash builtins, and the encrypted restore drill simulates unavailable ripgrep while checking prior running/stopped state on both successful and failed backups. CI streams the restore log while preserving pipeline failure propagation.

Optional Stripe test checkout and customer portal code are included in the follow-up. `BILLING_MODE=disabled` remains the default. Database-backed Stripe protocol fixtures exercise durable request keys, concurrent checkout, lost responses, old uncertain attempts, price/test-mode validation, owner isolation, browser-only management, confirmed expiry/completion, and safe hosted redirects. Ten browser flows include sandbox controls and the unchanged expired state on checkout return. Test screenshots now stay in ignored test output instead of overwriting the tracked website preview.

These are local fixture results. No Stripe credentials, provider-backed test payment, webhook entitlement update, real charge, Google login, personal session, or WhatsApp send was used. Real Stripe test acceptance is still required for #12; paid reconciliation and launch remain in #13/#14. Hosted authentication, dedicated-device traffic, named client sessions, linked-device recovery, installed monitoring, and real-provider capacity remain open in [release epic #3](https://github.com/bluegrain-private/mcp-whatsup/issues/3). The historical records below describe earlier revisions.

## Trial and pricing verification — 2026-10-17 local / 2026-10-18 UTC

The owner selected a US business, a seven-day trial beginning at the first successful WhatsApp connection, no card requirement, and **$10 per linked WhatsApp account/month**. The landing page and Trial & billing page show that offer, exact trial dates and the estimated monthly amount. Expiry is enforced in REST/MCP, queue dispatch and worker lifecycle; account controls and receipt reconciliation remain available. Pricing is published locally, but checkout and recurring collection are explicitly unavailable until Stripe integration/configuration. No Stripe account, real charge, customer email or public deployment was created.

The updated checks pass **40 Rust/database/recovery tests** (2 unit, 1 authentication, 25 PostgreSQL/backend, 9 domain, 1 lifecycle simulation, 1 migration upgrade, 1 isolated restore) and **8 browser flows**. Formatting, Clippy with warnings denied, TypeScript/Vite, provenance/environment checks, encrypted synthetic restore, container builds and fresh container smoke are retained in `artifacts/`. The final targeted lifecycle rerun also passed after preserving terminal protocol states across trial suspension.

New database coverage verifies that signup, QR/pairing states and wrong-number rejection do not start a trial; concurrent successful connections share one 168-hour deadline; reconnecting/unlinking/login cannot reset it; API entitlement writes and cross-tenant reads are denied; expired content/new work is blocked; queued payloads are purged; identical existing send retries and late receipts still reconcile; and future access never revives cancelled work. Upgrade coverage gives already linked workspaces a full week without changing applied checksums. The injected supervisor test verifies a blocked actor stops on expiry and resumes only with future entitlement, preserving failed-job state. Browser coverage includes ready/active/expired trial screens, $10/account pricing, mobile layout and retained account-deletion/revocation controls.

These are synthetic/local checks. Real pairing, hosted authentication, payment-provider approval, signed webhook/renewal/seat reconciliation, actual checkout and live payment acceptance remain separate gates. The payment setup and remaining integration requirements are described in [trial and payments](trial-and-payments.md). No real WhatsApp message was sent.

## Local production hardening — 2026-10-17

The six-part local hardening plan is implemented. Configuration still preserves the three-account workspace limit, read-only grants, and explicit reconciliation of uncertain sends. No Git history changes, publishing, host installation, real device pairing, or WhatsApp sends were performed. All new integration traffic used isolated synthetic data or offline injected providers.

| Check | Measured result |
| --- | --- |
| Full local runner | `TEST_DATABASE_URL=<disposable administrator database> scripts/verify-local.sh`; logs and frontend archive retained under ignored `artifacts/`, local container images retained |
| Rust/database/recovery | **35 tests passed**: 2 unit, 1 cryptographic authentication, 20 backend, 9 domain, 1 supervisor pilot, 1 migration upgrade, and 1 encrypted restore recovery test |
| Formatting / lint | `cargo fmt --all --check` and Clippy with all targets plus the restore-drill feature, warnings denied |
| Frontend | Clean `npm ci`, TypeScript/Vite production build, and **5 Playwright browser tests** |
| Isolation/configuration | Exact environment allowlists checked against rendered Compose with dummy credentials; positive-limit rejection checked in the worker container |
| Upgrade | Existing migration checksum preserved; an actual 0001 database with legacy sends and duplicate reconnect jobs upgraded to 0002 and backfilled successfully; rerun remained safe |
| Races and queues | Both source-lock orderings for deletion/attachment replay, monotone expiry, expired replay, cross-workspace capacity, simultaneous job/media quotas, and descriptor ingestion at quota passed |
| Send safety | Post-purge/deleted-media idempotency, conflicts, legacy missing payloads, queue expiry, outgoing shared-media expiry, duplicate/deleted echo reconciliation, late receipts and crash recovery passed |
| Authentication | Cache reuse, 32 coalesced verifications, key rotation, unknown-key flood throttling, expired-cache outage failure, malformed/oversized rejection and admission permits passed |
| Containers | Application/custom Keycloak images built; fresh PostgreSQL, Keycloak, API and worker healthy; migration/grant containers exited 0; runtime role separation verified with no linked accounts |
| Encrypted restore | Production backup script used on synthetic app/identity databases, protocol files and a dispatching send; restored send became unknown without resend; failure cleanup and previously running/stopped service state verified |
| Provenance/utilities | All 13 captured source hashes passed; Python compilation, shell syntax, and Compose isolation checks passed |

The 20-account supervisor simulation used a separate PostgreSQL database and injected providers, with no WhatsApp SDK session constructed. It verified reconnect while disconnected and blocked in enumeration, shutdown completion before replacement, exclusive ownership, deletion precedence, coalesced reconnect requests, and durable ordinary jobs. The default 10-connection pool plus 20 dedicated account locks stayed at or below **30 observed database connections** (26 after startup). Startup was **527 ms**, all-account reconnect **3,719 ms**, and **200 service reads at concurrency 20** measured p50 **11.2 ms**, p95 **86.4 ms**, maximum **87.4 ms**. The simulation process RSS was **12,496 KiB** (about 12.2 MiB). These are local service/database and mock-provider measurements; they exclude real protocol sessions, HTTP/OIDC latency, PostgreSQL and Keycloak memory, and real media traffic.

The build stage now includes test sources so Cargo can resolve the gated restore-test manifest entry when building only production binaries. A full-run check also exposed an old ownership-test assumption that closing a client socket immediately releases the server's advisory lock. The test now waits for observable server release with a bounded timeout, matching the supervisor's retry behavior. This was fixed locally; no CI exception was configured.

CI now includes upgrade tests, rendered environment isolation, disposable encrypted recovery, fresh container startup, and retained build/test artifacts. Health/disk/backup-age checks, alert examples, and daily backup timer templates are supplied in `scripts/` and `deploy/`; installation and notification routing remain operator steps. Follow the stop → migrate/backfill → grants → start → smoke rollout in [operations](operations.md#pilot-hardening-and-upgrade), with a verified existing backup and separately retained encryption key.

Google brokering, dedicated-device pairing/traffic and media expiry, named authenticated client sessions, public TLS, real provider memory/connection behavior at pilot load, and recovery with a real linked device remain hosted acceptance gates. The synthetic identity database drill checks database recovery and fixture integrity; it does not replace real Keycloak/Google session recovery or real WhatsApp protocol recovery. Earlier local baseline checks are retained below for provenance.

## Earlier baseline verification

Validated on 2026-10-16 in America/Santo_Domingo (2026-10-17 UTC). The user requested a deployment ready to configure, so no public deployment, Google credential setup, personal WhatsApp pairing, or named-client installation was performed.

## Passed local checks

| Check | Result |
| --- | --- |
| Rust formatting | `cargo fmt --all --check` passed |
| Rust lint | `cargo clippy --locked --all-targets -- -D warnings` passed |
| Rust tests | **21 passed**: 1 cryptographic auth test, 11 PostgreSQL/backend tests, 9 provider/domain tests |
| Browser flows | **5 passed** with Playwright: landing/mobile sizing, whole-account consent and expiring pairing code, conversation/search, grant enable/revoke, send-key reuse after a lost response |
| Frontend production build | TypeScript and Vite passed |
| Production page | Container-served React landing rendered without page errors under the production CSP; screenshot at `docs/landing.png` |
| WhatsApp network probe | Real unpaired handshake received a QR with 59-second expiry; discarded it and removed temporary storage; no pairing or send |
| Keycloak parser adapter | Java positive/negative metadata tests passed in the custom image build |
| Keycloak DCR | Anonymous public registration, authorization code, PKCE rejection/success, subject/session claims, exact audience, refresh and wrong-resource rejection passed |
| Keycloak CIMD | Actual published Codex, Claude Code, and Claude desktop metadata/callbacks accepted; Codex metadata authorization-code exchange produced the required subject, session, read scope, and audience |
| Real OAuth → MCP | A local fixture user’s real Keycloak CIMD bearer authenticated through `/mcp`; account listing succeeded and sending was rejected by the default read-only grant |
| Containers | Both application and custom Keycloak images built successfully |
| Compose startup | Empty PostgreSQL/protocol directories initialized; API, worker, PostgreSQL and PostgreSQL-backed Keycloak became healthy; migration and database-grant jobs exited 0 |
| Runtime roles | API: non-superuser, no BYPASSRLS; worker: non-superuser with BYPASSRLS; Keycloak: non-superuser, no BYPASSRLS |
| HTTP surfaces | Readiness, protected-resource discovery, and OpenAPI 3.1 with 38 paths passed in the Compose deployment |
| Caddy | The pinned Caddy image accepted the formatted configuration; public TLS issuance was not attempted |
| Source provenance | All 13 captured mechanic-helper files matched their SHA-256 manifest |
| Utilities | Backup shell syntax, Python utility compilation, and plugin rendering passed |

The database tests use a non-superuser API role with forced row policies. They cover guessed tenant identifiers, live/history duplicates, source-bound pagination, expiry, deletion replay, group sender collisions, read-only scope enforcement, session-bound connection revocation, account-wide concurrent send limits, encrypted media after reopening storage, expired media before dispatch, unknown sends, late receipts, and exclusive ownership lock recovery.

The OAuth check uses disposable native Keycloak fixture users and real signed tokens. It does **not** stand in for Google brokering or an authenticated session in Codex/Claude/ChatGPT. Remote metadata fetching showed a transient upstream connection failure during testing; retrying fetched the documents successfully. Authentication continues to fail closed if metadata is unavailable.

## Versions exercised

| Component | Version |
| --- | --- |
| Rust / Cargo | 1.98.1 |
| WhatsApp Rust provider | 0.7.0, revision `135e1aebf9d62c06da17ae4516a90554a472c60e` |
| rmcp | 3.0.0; Streamable HTTP test negotiation `2025-11-25` |
| PostgreSQL | 16.14 |
| Keycloak | 26.8.1, pinned image plus Whatsup CIMD compatibility SPI |
| Node / npm | 24.16.0 / 11.19.1 |
| Playwright | 1.64.1, downloaded Chromium revision 1248 |
| Docker / Compose | 29.7.2 / 2.27.0 |
| Caddy | 2.10.2 |

Dependency versions are retained in `Cargo.lock` and `web/package-lock.json`. Runtime/base container digests are pinned in the Dockerfiles and Compose configuration.

## Live acceptance still to run after configuration

| Surface | Client version | Status |
| --- | --- | --- |
| Google broker and browser login/refresh | — | Needs Google OAuth credentials and real callback origins |
| Dedicated Messenger/Business linked devices | — | Needs dedicated phone accounts and owner-assisted pairing |
| Codex CLI | — | Not tested against the hosted deployment |
| Codex app | — | Not tested against the hosted deployment |
| Claude Code | — | Metadata checked; authenticated client session not tested |
| Hosted Claude / desktop | — | Metadata checked; authenticated client session not tested |
| ChatGPT Cloud private plugin | — | Manifest supplied; private registration/install not performed |
| Public domain/TLS | — | Configuration supplied; DNS and certificate issuance not performed |
| Encrypted-volume backup/restore with a linked account | — | Instructions and backup utility supplied; live recovery drill pending |

Before opening the beta, exercise QR rotation/expiry, expected-phone rejection, pairing code, restore/reconnect, phone-side revocation, direct/group history, concurrent live/backfill ingestion, LID mappings, followed Channel catch-up/checkpoint replay, avatars, bounded real-media downloads after restart, and deletion/disappearing expiry. Use dedicated contacts for explicit text/media sends, lost acknowledgements and late receipts. Run the named-client matrix with read-only rejection, explicit sending permission, refresh, restart and immediate connector revocation, and record exact versions here.

No real WhatsApp message was sent during this implementation. Disposable test containers and local API processes were removed after verification; built images and the project source are retained.
