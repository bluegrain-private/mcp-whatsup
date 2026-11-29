# Single-host operations

## CI checks and runner access

The `checks` workflow runs on pull requests and pushes to `main`. Feature-branch
pushes are checked through their pull request, avoiding duplicate runs. A new run
cancels older runs for the same PR or branch. Operators can start a fresh run with
`gh workflow run ci.yaml --ref <branch>`. Jobs use Bash with pipeline failure
propagation, so logging through `tee` cannot hide a failing test command.

If all jobs fail before any steps run, inspect the check annotations. GitHub's
message about failed account payments or a spending limit means hosted runners
were denied before executing the workflow. An organization billing owner must
check payment status and Actions budgets in
[organization billing settings](https://github.com/organizations/bluegrain-private/settings/billing).
Workflow edits cannot remove an account restriction. The repository is public;
recheck a fresh run after a visibility change before assuming the earlier runner
restriction still applies. Use a provisioned self-hosted runner only after
verifying its access and labels. Do not disable checks to treat a runner or test
failure as a successful run.

After restoring runner access, rerun the failed workflow with
`gh run rerun <run-id> --failed` and check its result with
`gh run watch <run-id> --exit-status`. CI builds and tests the application; it does
not deploy to production.

## Provisioning

Use a Linux host with Docker Compose, DNS for the app/auth origins, inbound 80/443, and outbound access to WhatsApp, Google, and the trusted OAuth metadata hosts. Keep the `.env` file private and back up the encryption key separately from the data. Generate database passwords with URL-safe characters because the Compose URLs interpolate them.

The two persistent bind directories must be on protected encrypted host storage (for example, an already-mounted LUKS filesystem). Prepare the protocol directory with UID/GID `10001:10001`, mode `0700`; prepare PostgreSQL storage according to the image’s UID requirements. The Caddy named volumes also contain TLS/ACME key material; place Docker’s persistent volume storage on encrypted host storage. Keep the private deployment environment and vault key in protected encrypted recovery storage. Do not expose PostgreSQL or Keycloak container ports publicly. Caddy terminates TLS for both origins and forwards the proxy headers Keycloak expects.

First initialization creates separate API, worker, and Keycloak roles/databases. Migrations run as the administrator; `deploy/grants.sql` then restricts runtime roles. Changing password environment values after PostgreSQL initialization does not update existing roles: rotate the actual database roles and the environment together.

Realm import is intentionally create-only. Later realm changes require an explicit Keycloak Admin API migration/export review; restarting does not overwrite an existing realm. Google credentials and origin substitutions must be present at first import. The custom Keycloak image contains the CIMD parsing adapter and its build-time test.

## Health, limits, and observation

`/health` reports API process health; `/ready` checks database connectivity. The worker’s `--health` command checks its supervisor heartbeat. Compose waits for migration/grant completion and Keycloak readiness before starting the API. Only Caddy publishes ports.

The default limits are 60 API/MCP requests per minute per connection, 20 send intents/hour and 100/day per number. Configure the three limit environment variables to change these. Account-level serialized transactions make the send limits consistent across clients. Outbox records distinguish queued, dispatching, unknown, server_ack, delivered, read, failed, and cancelled.

Use `/api/v1/metrics` with a scoped key to monitor each workspace. Alert on stale worker health, failed jobs, growing queue backlogs, unknown sends, and repeated reconnect/gap states. Metrics and logs contain no message bodies or media. The observed last-message lag metric can grow on an idle number; combine it with connection state instead of treating it as a sync failure by itself.

## Encrypted backup

Install `age` on the operator host. Set `BACKUP_STAGING_DIR` to an encrypted, private directory and `BACKUP_AGE_RECIPIENT` to your backup recipient’s public key. Run `scripts/backup.sh /backup/whatsup-<date>.tar.age` as an operator able to read the protected bind directories. It quiesces API/worker/Keycloak, dumps both databases, archives protocol data, encrypts the combined archive, and restarts services that were running before the backup. Temporary plaintext exists only in the configured encrypted staging directory and is removed by the exit trap. Service selection uses Bash builtins, so a missing search utility cannot silently erase the restart list.

Keep the corresponding `ENCRYPTION_KEY`, database passwords, deployment environment, and private age identity in separate protected recovery storage. The encrypted archive does not include `.env` or the vault key. A missing vault key makes stored media descriptors, bytes, and browser sessions unrecoverable.

## Restore to a fresh isolated host

1. Restore the matching source revision and private deployment environment; mount encrypted storage and keep public ingress disabled.
2. Decrypt the trusted backup into a private encrypted staging directory: `age -d -i <identity> <backup.tar.age> | tar -x -C <staging>`. Check that `FORMAT` is `whatsup-backup-v1`.
3. Start only PostgreSQL with `docker compose up -d postgres`. Initialization creates the same runtime roles and the Keycloak database.
4. Restore the application database: `docker compose exec -T postgres pg_restore -U postgres -d whatsup --clean --if-exists < <staging>/whatsup.dump`. Restore `keycloak.dump` the same way with `-d keycloak`.
5. With no worker running, extract `protocol.tar` into the empty protocol bind directory. Restore UID/GID `10001:10001`, directory `0700`, database files `0600`.
6. With API/worker still stopped, run migrations/backfill and grants. Before starting any worker, disable sending on all restored grants, then quarantine every restored `queued` or `dispatching` outbox row as `unknown` and clear its payload, preserving its fingerprint. Keep sending disabled until owners reconcile outstanding requests, including post-snapshot idempotency keys missing from the restored data; review restored authentication/revocation state before reopening access. An older backup may contain a queued intent that was sent after the snapshot; replaying that restored queue can duplicate a send. Then start services and confirm health, restored ownership and available history. Reconcile receipts/status; do not manually requeue uncertain intents.
7. Validate a dedicated number and connector before enabling Caddy/public ingress. Delete the decrypted staging files when the drill finishes.

Restoring protocol data can invalidate an active linked session if the phone already advanced it; use a dedicated recovery test account and re-pair if WhatsApp revokes the restored device. Never run the original and restored workers against separate databases for the same protocol directory/account.

## Unlink and deletion

The owner’s unlink action immediately makes the account inaccessible through the application, cancels queued sends, and asks its actor to stop. The worker removes credentials and cascades retained data after acquiring sole ownership. If the worker is down, deletion remains pending until it returns. Removing a phone-side linked device is also supported by WhatsApp. A network operation already in flight cannot be recalled.

## Pilot hardening and upgrade

Each service receives an explicit environment allowlist. The worker uses only database/storage settings; migration needs `DATABASE_URL` for the administrator and `ENCRYPTION_KEY`. API and worker pools default to 10 connections each, Keycloak to 20. Each active account also holds one dedicated worker connection for its advisory ownership lock: budget 20 additional connections for this pilot, plus maintenance headroom. PostgreSQL's default 100 connections covers the default configuration. Do not raise account or pool limits without revisiting that budget and measuring memory with real linked devices.

`ACTIVE_ACCOUNT_LIMIT=20` serializes admission globally across workspaces; the workspace limit remains three accounts. Existing accounts above a lowered limit remain present. Account listings expose `capacity_warning`, and metrics expose `whatsup_account_capacity_warning`. Sending remains disabled on every new grant.

All limits must be positive. Besides the existing per-grant and per-number limits, defaults are `ADMISSION_PER_MINUTE=1200` before authentication/database work, `AUTH_CONCURRENCY=32`, `SSE_PER_GRANT=2`, `JOBS_PER_ACCOUNT=100`, and `MEDIA_QUOTA_BYTES=1073741824` per workspace. The media quota counts persisted encrypted content bytes, including expired content until retention deletes it; descriptors continue to ingest when content caching is full. Downloads and avatars return safe durable job failures when the quota is reached. Identical pending ordinary jobs coalesce; reconnect has a separate coalesced control slot.

HTTP 409 means an idempotency conflict, existing linked number, workspace account limit, or media quota conflict. HTTP 429 means request/authentication/stream/queue/send admission failed. HTTP 503 means pilot account capacity is full. HTTP 429/503 include `Retry-After` seconds; MCP tool errors include `status`, `code`, and `retry_after_seconds`. Preserve the original send key while inspecting status; never generate a replacement send for `unknown`. Every HTTP response has a generated `X-Request-ID` for safe correlation. Logs classify failures without content, credentials, tokens, or SQL parameter values.

Queued send payloads are purged atomically when dispatch begins, and on cancellation, failure, echo, or receipt reconciliation. Unsent intents expire after 24 hours and become cancelled; dispatch checks expiry again after loading media. Internal HMAC fingerprints preserve idempotency after payload/media deletion. Fingerprints remain private. The migration command backfills recoverable legacy requests, cancels expired/missing queued content, and purges nonqueued payloads. A legacy key whose request was already removed returns 409. Retain the encryption key across migration and restore: changing it invalidates both encrypted data and keyed request fingerprints.

Before upgrading an existing database:

1. Make and verify an encrypted backup with the matching old application/environment and separately retained key.
2. Stop API and worker: `docker compose stop api worker`.
3. Build the new application, then run `docker compose run --rm migrate` followed by `docker compose run --rm db-grants`. Wait for both to exit successfully. Never edit applied migration files or their checksums.
4. Start services: `docker compose up -d api worker keycloak caddy`. Check readiness, worker health, workspace metrics and read-only smoke requests before admitting pilot users. Old `dispatching` sends recover to `unknown` when their actor starts.

Reconnect is supervised even while disconnected or blocked in ordinary work. The supervisor cancels the old actor, waits for protocol shutdown and storage ownership release, then starts a replacement under the exclusive database advisory lock. Deletion takes precedence. Ordinary jobs remain durable across this transition. An uncertain in-flight send is never returned to the queue.

`whatsup_oldest_pending_job_seconds`, `whatsup_oldest_queued_send_seconds`, `whatsup_media_bytes`, and `whatsup_media_quota_bytes` support backlog and cache alerts. `deploy/alerts.yaml` provides example rules. Run `scripts/check-operations.py --data-dir <encrypted-data> --backup-dir <encrypted-backups>` from the configured repository/operator shell; it checks Compose health, free disk, and the last completed `*.tar.age` backup (defaults: 10 GiB free, age at most 30 hours). Backup publication is atomic, refuses an existing output filename, and removes partial encrypted output on failure while restoring prior running services.

Review and install `deploy/systemd/whatsup-backup.service` and `.timer` only after adjusting paths, permissions, encrypted staging and recipient. Notification routing, scheduling installation, and host alerts are operator steps. The supplied files are not installed automatically. Back up `.env`, encryption/age identities, and Caddy state separately. For existing Keycloak installations, the create-only import still requires explicit realm configuration review.

Run `scripts/restore-drill.py` for a disposable encrypted application/identity/protocol fixture recovery check. It verifies backup failure cleanup, preserves previously running/stopped service state, and runs an injected offline worker against the restored in-flight send to verify `dispatching` → `unknown` without resend. Its temporary plaintext fixtures are synthetic. It does not establish real phone session recovery; that remains a dedicated-device acceptance gate.

For a two-host AWS deployment, use the [minimal AWS plan](aws-minimal-infrastructure.md). The current single-host backup/check utilities need managed-database and multi-host adapters before use there; alert contracts and agent examples alone do not install notifications.

The trial migration gives existing successfully linked workspaces one full week from upgrade and preserves unused trials for unpaired workspaces. The worker must run continuously to stop expired actors/cancel queued content; API/dispatch checks do not rely on a cleanup timer. The published $10/account/month price is not live billing. Do not launch a paid service until Stripe and renewal/recovery reconciliation pass the [payment acceptance gates](trial-and-payments.md).

The optional [Stripe test checkout](trial-and-payments.md#test-checkout-and-portal) requires migration 0004 and reapplying grants. Keep `BILLING_MODE=disabled` on production. Only the API receives test-provider settings; workers never receive payment credentials or access billing mappings. Test checkout completion does not enable workspace access. Preserve billing request keys during recovery: an old snapshot can lose a provider-created customer or subscription, so reconcile provider state before reopening test checkout after a restore. The synthetic restore fixture does not establish that reconciliation. Unacknowledged attempts older than 23 hours require operator reconciliation, with checkout kept disabled until resolved.
