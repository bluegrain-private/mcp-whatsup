# Minimal AWS deployment with scaling notifications

This is the current AWS plan, replacing the earlier eight-VM planning scenario. It starts with **two small EC2 instances and one managed PostgreSQL instance**, with no ALB, NAT gateway, Kubernetes, Redis or extra queue service. It is a local plan and configuration examples; no AWS resources, subscriptions or live notifications have been created.

The initial account limit stays at 20, with a staged real-device rollout before admitting that many accounts. Four GiB of worker RAM is a starting point for profiling, not a demonstrated account capacity. Grow from measured pressure rather than preallocating a fleet for 1,000 accounts.

## Initial resources

| Resource | Initial choice | Purpose and persistence |
| --- | --- | --- |
| Region/network | `us-east-1`, one VPC, public compute subnet and private DB subnets in two AZs | RDS requires a DB subnet group spanning two AZs even for Single-AZ operation. Put initial compute and DB primary in the same AZ when placement permits. |
| Application host | One x86 `t3a.medium`, 2 vCPU/4 GiB | Caddy, Rust API, React build and Keycloak as separate containers. Caddy handles TLS and the app/auth domains. |
| Worker host | One x86 `t3a.medium`, 2 vCPU/4 GiB | One worker supervisor; every account actor and protocol file remains on this host initially. |
| Root disks | Two encrypted 20 GiB gp3 volumes | OS, containers and bounded logs. |
| Protocol disk | One encrypted 100 GiB gp3 volume | Dedicated ext4 mount at `/srv/whatsup/protocol`, UID/GID 10001, directories 0700. Preserve this volume on instance termination and replacement. |
| PostgreSQL | RDS PostgreSQL 16, `db.t4g.small`, Single-AZ | Separate application and Keycloak databases and runtime roles. ARM is internal to this managed database and does not change application image architecture. |
| Database disk/recovery | 20 GiB encrypted gp3; storage autoscaling ceiling 200 GiB; 7-day automated backups/PITR | Alert before storage is low and before the ceiling is exhausted. Capacity growth increases the bill and does not automatically shrink. |
| Public IPs | One application Elastic IP and one worker outbound IPv4 | Only the app host accepts public HTTP/HTTPS. The worker needs outbound internet access, with no public inbound ports. |
| Access/secrets | Systems Manager Session Manager; separate host instance profiles; Secrets Manager | No public SSH or stored AWS access keys. Runtime API/worker/identity credentials remain separate and explicitly allowlisted per service. |
| Backups | Encrypted protocol snapshots and coordinated exports in a private S3 bucket | Include data/identity dumps, protocol files and completion manifests. Keep recovery keys separately. |
| Observation/notifications | CloudWatch agent, standard-resolution alarms, two SNS standard topics, scheduled external probe/report | No monitoring-server VM. Owner email is a deployment parameter and must be confirmed in SNS. |

The API/Keycloak host has public ports 80/443 only. Private RDS ingress on 5432 is allowed only from the app/worker security groups. Use private addresses for DB traffic. Public IPs allow outbound dependencies and Systems Manager without purchasing a NAT gateway. Require IMDSv2. Gate worker startup on the expected protocol volume UUID being mounted, using a systemd mount dependency and an explicit mountpoint check; a plain empty directory is not a valid replacement disk. Separate instance roles restrict which app/identity/worker secrets each host can fetch; cohosting API and Keycloak deliberately shares a host trust boundary.

Initial database pools: API 5, worker 5, Keycloak maximum 10. The current implementation also requires one dedicated connection per account. At 20 accounts, budget approximately `20 + 5 + 5 + 10 + 10 maintenance headroom = 50` connections. Read the actual `SHOW max_connections` after provisioning and parameter changes; do not assume a generic managed-database default or consume all slots. Keep the API role tenant-restricted.

```mermaid
flowchart TD
  U[Browsers and MCP clients] --> C[App Elastic IP and Caddy]
  C --> A[API and React container]
  C --> K[Keycloak container]
  A --> DB[(Private RDS PostgreSQL)]
  K --> DB
  W[One worker EC2 host] --> DB
  W --> PD[(Persistent encrypted protocol EBS)]
  W --> WA[WhatsApp]
  H[Host agents and fleet collector] --> CW[CloudWatch]
  X[Scheduled external health and backup probe] --> CW
  CW --> SNS[SNS capacity and urgent topics]
  SNS --> E[Owner email]
```

## Starting cost

Reference prices checked on 2026-10-17, USD, 730 hours/month, no purchase commitment or promotional credits. The complete two-host installation remains running even with zero users, so it is ready for onboarding.

| Item | Monthly estimate |
| --- | ---: |
| App EC2, `t3a.medium` | $27.45 |
| Worker EC2, `t3a.medium` | $27.45 |
| RDS `db.t4g.small` compute | $23.36 |
| 140 GiB total EBS | $11.20 |
| 20 GiB RDS gp3 | $2.30 |
| Two IPv4 addresses | $7.30 |
| **Resource subtotal** | **$99.06** |
| CloudWatch, external probe/report and SNS allowance | $15-25 |
| Secrets, DNS and image registry allowance | $3-6 |
| Additional protocol/S3 backups allowance | $2-8 |
| Small internet-egress allowance | $0-10 |
| **Expected initial total** | **about $120-150/month** |

The monitoring reserve allows roughly 40 bounded custom metric series, 45 standard alarm instances, detailed EC2 CPU monitoring, small logs, scheduled Lambda checks and low-volume SNS email. AWS published US rates include $0.30/custom metric/month and $0.10/standard alarm-metric/month; actual calls, logs and dimensions affect the bill. Use 60-second collection, 14-day log retention, Docker log rotation, and no account/user IDs as metric dimensions. Log only safe event classifications/correlation IDs; never collect message bodies, tokens, OAuth callback query strings, environment dumps or raw SQL parameters.

Use T3a Unlimited explicitly only with CPU-credit cost alerts. Sustained CPU above its baseline can add charges: switch to fixed-performance compute if this recurs. The budget is a starting allowance, not a maximum bill. Set an initial AWS Budget of $150/month, with actual-spend notices at 80% and 100%, and forecast notices above 100%. Budget alarms notify; they must not stop a live worker automatically.

A cheaper empty website can defer the worker and its data disk while pairing is disabled; that is a different onboarding mode. Do not stop a worker merely because HTTP traffic is idle while it still owns linked accounts. Once disks/database have grown, returning to zero users does not restore an empty-installation bill.

## Notification routing and delivery

Create two SNS standard topics, both subscribed to the owner's confirmed email address:

- `whatsup-capacity`: warnings, suggested resizing, cost notices and the daily capacity report. Each warning says which component is constrained and the recommended action.
- `whatsup-urgent`: failed public health, missing worker/telemetry, critical resource pressure, missing backups and unknown sends. These require investigation; they are not automatically scaling events.

CloudWatch sends ALARM and recovery/OK state changes. It does not send a new reminder every minute that an alarm stays active. The daily capacity report lists unresolved warnings and critical alarms, so outstanding issues remain visible. An optional separate on-call/chat integration can be added later; email is the initial transport. Confirmation and a test message are required before notifications are considered operational.

Alerts originate in CloudWatch, outside the app/worker VM. An EventBridge schedule invokes a small Lambda outside the VPC every minute to check public API `/ready` and Keycloak realm discovery, and to verify backup completion metadata. It publishes a heartbeat even when a checked service is unhealthy. Missing probe samples themselves raise an alarm. This keeps notification delivery independent of a failed app host and avoids a NAT gateway for the probe. Lambda permissions are restricted to the selected health checks, needed RDS describe/CloudWatch reads, S3 backup-manifest reads, and publishing the selected metrics/topics. No DB password or message access is needed for the external probe.

The daily report runs at 09:00 UTC and includes active linked accounts, admission limit, per-host CPU/memory p95, post-warmup worker RSS, queue/send age, DB connections, storage, backup freshness and monthly spend/forecast. Project disk exhaustion only after at least three days of samples and positive growth; warn if less than seven days of storage runway remain. No growth means no finite exhaustion forecast. A missing daily report raises its own alarm after 30 hours.

## Signals and first actions

These are initial engineering thresholds, not measured capacity boundaries. Tune after a week of real operation and retain critical/missing-data alerts during tuning. Host alarms are per instance and filesystem; the machine-readable catalog gives exact periods/statistics/routes.

| Signal | Warning / urgent | First response |
| --- | --- | --- |
| EC2 CPU | >65% for 15 min / >85% for 5 min | Check which process is busy, CPU credits and queue behavior. Resize the constrained host if persistent. |
| Available host memory | <25% for 15 min / <10% for 5 min | Check leaks, onboarding/backfill peaks and container RSS. Resize before admitting additional accounts. |
| Host/protocol disk used | >70% for 15 min / >85% for 5 min | Check retention and growth; expand EBS and filesystem. Do not add a VM merely for disk space. |
| T3a CPU credits | Balance <60 for 15 min, advisory after startup grace; any surplus credits charged | Check sustained credit consumption and cost. Consider M-family compute instead of repeated credit charges. |
| EC2 status check | Failed for 2 min | Incident investigation/recovery; protect protocol ownership before any replacement worker. |
| Protocol mount | Missing/wrong volume or missing mount telemetry for 2-5 min | Block worker startup and restore the assigned volume; do not initialize an empty session. |
| Worker heartbeat age | >30 sec for 2 min, or missing samples | Restore the worker/DB connection; a new worker must not open an empty protocol directory. |
| RDS CPU | >65% for 15 min / >85% for 5 min | Check queries, indexes and polling first; then resize database compute. |
| RDS connections | >70% of actual maximum for 15 min / >85% for 5 min | Check pools and dedicated account sessions. Adding workers may worsen this condition. |
| RDS available memory | <20% of class RAM for 15 min / <10% for 5 min | Check connections/query memory and sustained pressure; then resize RDS if needed. |
| RDS free storage | <25% for 15 min / <15% for 5 min | Verify storage autoscaling, growth and the 200 GiB ceiling. Update percentages after allocation grows. |
| Oldest pending job | >120 sec for 10 min | Check account connectivity/provider availability first; resize only if there is also resource saturation. |
| Oldest queued send | >300 sec for 5 min | Check connectivity, current grants and worker health. Never create a replacement for an uncertain send. |
| Unknown send | Count >0 for 2 min | Reconcile receipts/status; do not resend automatically. |
| Active accounts / configured limit | >=80% for 15 min | At 16 of the initial 20 slots, review resource measurements and connection headroom before raising admission. |
| Public API/auth health | Failed for 2 consecutive minute samples | Check DNS, TLS, Caddy, application/authentication and DB. EC2 status alone cannot prove these work. |
| Host/probe telemetry | Missing for 5 min | Investigate agent/IAM/network/schedule failure. Missing data is not a healthy resource reading. |
| Coordinated backup | Last completed backup >30 h old, or missing | Repair backup/recovery. Partial files and incomplete S3 uploads do not count. |
| TLS certificate | <14 days remaining | Repair Caddy renewal/domain routing before expiry. |

A temporarily disconnected/revoked WhatsApp account, an idle account's last-message age, a user send-rate limit or a workspace media quota is not evidence that a larger EC2 instance is needed. Keep these separate from CPU/memory/connection-capacity signals. Do not autoscale from total HTTP 429 counts without distinguishing intentional user quotas from API admission rejection.

## Metrics/configuration inventory

Files in `deploy/aws/`:

- `cloudwatch-agent-app.json` and `cloudwatch-agent-worker.json`: example host-memory/filesystem collection configurations, ready for deployment-specific installation. They do not install or start an agent.
- `monitoring-plan.json`: alarm/notification/report contract, explicitly not direct CloudFormation/AWS CLI input. Resolve instance IDs, actual filesystem dimensions, source publishers and capacity inputs during provisioning.
- `cost-estimate.json`: reproducible initial resource arithmetic and operating allowances.

Native EC2/RDS metrics cover CPU, instance status, credits, database connections, available DB memory and DB free storage. One-minute EC2 CPU needs detailed monitoring; CPU-credit metrics remain five-minute. CloudWatch agent installation is needed for host memory/filesystem measurements. Match alarm dimensions to the real emitted series, especially instance ID/path/filesystem type, and monitor every expected mountpoint's sample freshness.

Application metric coverage still needs deployment work: `/api/v1/metrics` exists but is tenant-scoped. A single owner's key is not a fleet monitor. A trusted worker-side collector should use the worker's existing authorized database access and fixed aggregate queries to emit fleet counts/oldest ages and normalized DB capacity, with no per-user dimensions, payloads or tokens. Add worker/collector heartbeat, safe process-RSS instrumentation and external backup/report freshness publishers. Do not expose an unauthenticated cross-tenant metrics endpoint or give a new scraper arbitrary message-read access. Native/agent alarms can be brought up first; complete the application/probe publishers and delivery tests before opening the pilot.

A daily report reads the metric history; it does not need access to message content. Derive DB connection percentage from actual configured `max_connections`, memory percentage from the selected class RAM, and storage percentage from current allocated capacity rather than the original 20 GiB. Refresh capacity inputs after changes. Set alarms on persistent failures and missing expected samples, with an intentional startup grace during installation. Verify SNS topic policies permit CloudWatch/Budgets/report publishing; if a customer KMS key encrypts a topic, its policy must permit the actual publishers as well.

## Growth path

1. **First customers:** keep the two-host topology and current 20-account admission cap. Pair a few dedicated devices, measure idle and live-traffic RSS/CPU plus simultaneous history/media peaks, and verify deletion/expiry and restore. Admit more accounts only while measured p95 worker memory is below 65%, DB connections below 60% and queues drain normally. These admission guardrails intentionally precede warning thresholds.
2. **RAM/CPU pressure on one host:** resize that host only. `t3a.medium` 4 GiB to `t3a.large` 8 GiB adds about $27.45/month. If CPU is sustained, `m6a.large` 8 GiB is about $63/month; `m6a.xlarge` 16 GiB about $126/month; `m6a.2xlarge` 32 GiB about $252/month. Select the next class after measuring the bottleneck, not from account count alone. Stop/drain before worker resizing, keep its EBS volume, and expect a reconnection window. EBS expansion has separate, smaller storage charges and normally does not require a larger VM.
3. **Database pressure:** reduce unnecessary sessions/polling and inspect query plans first. `db.t4g.small` to `db.t4g.medium` adds about $24/month for 4 GiB RAM. Re-read connection limits and retest RLS/credential lookups after changes. Keep storage autoscaling bounded; alert and deliberately raise its ceiling if growth justifies it. Add Multi-AZ when the required recovery/availability target warrants its cost, independent of user count.
4. **Need API replicas or host-failure tolerance:** separate Keycloak from disposable API instances first, make grant-wide SSE limits shared, then add an ALB and an API Auto Scaling Group. Keep a maximum instance count and a total DB pool budget. Keycloak remains one explicit node until a tested two-node cluster is needed. A single Keycloak node remains an authentication availability dependency; adding API replicas alone does not remove it.
5. **Need more than one worker:** implement explicit account placement, draining and durable disk mapping first. The current supervisor scans all accounts and every actor holds a dedicated PG ownership connection. Multiple cloned worker hosts can contend for the same accounts while lacking their protocol files; they are not a safe autoscaling group. Use bounded/fenced ownership and safe storage handoff, preserve unknown-send semantics, and only then scale on measured memory, queue age and assigned-account capacity. Never scale a worker down because web requests are quiet.

All compute resizing is an operator decision initially; warnings carry a recommended action and approximate cost delta. Only existing retention and explicitly bounded RDS storage growth run automatically. API target tracking comes later with replica-safe application changes. No account worker is recreated automatically from an empty disk, and uncertain sends are never replaced automatically.

## Deployment and recovery gates

Provision through reviewed infrastructure as code with explicit inputs for account/region, domains, owner email, desired sizes, DB storage ceiling and budget. Keep EC2/root-volume replacement separate from protocol data deletion. Enable deletion protection/final snapshots for RDS and retain recovery volumes/backup objects when replacing services. Use separate IAM roles and secrets; never put passwords or encryption keys into user-data, checked-in configuration or metric dimensions.

Before the initial managed deployment, implement and validate the RDS-specific role/bootstrap path. The current local PostgreSQL initialization uses true administrator privileges/BYPASSRLS and cannot be assumed to run unchanged on RDS. Verify forced tenant policies, fleet aggregate access, global account admission and credential lookup functions using the intended runtime roles. Adapt Compose/services so the app host runs API/Keycloak/Caddy, the worker host runs only worker, and neither starts an embedded PostgreSQL or a duplicate worker. Pin the tested PostgreSQL/provider/auth versions unless separately migrated.

Use seven-day RDS automated backups plus a nightly coordinated application/identity/protocol backup, with encrypted S3 exports/completion manifests. The current backup utility assumes one Compose host and local PostgreSQL; it must be adapted for two hosts/RDS. Quiesce all relevant writers, await worker protocol storage release, dump both databases, preserve protocol/Caddy recovery state, and restore only services that were previously running even after a backup failure. Publish the completion manifest only after every required object is durably present. The external probe checks this manifest rather than a local temporary filename.

Restore must treat old snapshots differently from a normal process restart: a queued send in a backup might have been dispatched after that backup was taken. With API/worker stopped, run migration/fingerprint backfill, disable sending on all restored grants, then quarantine all restored `queued` and `dispatching` outbox rows as `unknown` and clear their payloads before starting any worker. Do not change fingerprints or create replacement sends. Preserve status/receipt reconciliation. Test this case as well as dispatching recovery in the AWS restore drill. RDS point-in-time recovery alone cannot promise a matching protocol snapshot; coordinated recovery can lose up to a day in this minimal nightly scheme and restored devices may need owner-assisted re-pairing.

Before admitting users, verify:

1. Public TLS/app readiness and Google/Keycloak flow; API and worker runtime database isolation; encrypted protocol volume permissions and restart ownership.
2. Samples arriving for both hosts and every expected mountpoint; fleet/probe/backup metrics; correct alarm dimensions, periods, missing-data behavior and capacity denominators.
3. Owner confirmation for both SNS subscriptions, a test message through each topic, and ALARM/OK delivery using a test alarm. Exercise a missing-heartbeat case without killing a real account and check the daily report/budget route. Merely creating an alarm is not successful delivery verification.
4. Synthetic coordinated restore with an old queued intent that was sent after the snapshot, recovery-key access, unknown reconciliation and no resend. Then run the separately authorized dedicated-device restore acceptance.
5. Staged paired-account measurements and notification thresholds before increasing admission. No promised 1,000-account VM count is attached to this plan.

This minimum topology accepts application-host, worker-host and Single-AZ DB interruptions. Public notifications and managed DB backups reduce operational surprises but do not create high availability. Additional replicas and a standby are later decisions tied to an availability requirement and measurements.

## References

- [EC2 T3/T3a sizes, credits and prices](https://aws.amazon.com/ec2/instance-types/t3/), [M6a sizes](https://aws.amazon.com/ec2/instance-types/m6a/), [public EC2 regional rates](https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AmazonEC2/current/us-east-1/index.csv)
- [RDS PostgreSQL pricing](https://aws.amazon.com/rds/postgresql/pricing/), [public regional RDS rates](https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AmazonRDS/current/us-east-1/index.json), [storage autoscaling](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/USER_PIOPS.Autoscaling.html)
- [CloudWatch agent metric definitions](https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/metrics-collected-by-CloudWatch-agent.html), [EC2 CPU-credit metric frequency](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/viewing_metrics_with_cloudwatch.html), [CloudWatch prices](https://aws.amazon.com/cloudwatch/pricing/)
- [CloudWatch alarms](https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/AlarmThatSendsEmail.html), [SNS email confirmation](https://docs.aws.amazon.com/sns/latest/dg/sns-email-notifications.html)
- [EBS prices](https://aws.amazon.com/ebs/pricing/), [public IPv4/NAT prices](https://aws.amazon.com/vpc/pricing/)
