# GCP and AWS infrastructure and cost plan

The subsequent [minimal AWS plan](aws-minimal-infrastructure.md) is the current AWS recommendation. This document retains the earlier conservative eight-VM scenario and unmeasured worker-memory allowance for comparison; that scenario is not a minimum requirement.

Planning date: 2026-10-17. These are infrastructure estimates, not deployed resources or a demonstrated 1,000-account capacity result. The user selected **1,000 continuously linked WhatsApp accounts**, one account per user. Prices use USD, 730 hours/month, GCP `us-central1` and AWS `us-east-1`, on-demand Linux compute, and no commitment/Spot/promotion discounts. Customer location and latency may justify different regions.

The modeled managed foundation costs about **$120/month on GCP or $100/month on AWS with no users**, while remaining available for signups. At 1,000 linked accounts the provisional production baseline is about **$1,950/month on GCP or $2,160/month on AWS**. Set initial operating budgets around **$2,300 and $2,600**, respectively, until real-device profiling validates the worker allowance. Compute sizes have matching vCPU/RAM counts where possible; they are not performance-equivalent benchmark results.

A cheaper launch alternative is a single VM running the existing Compose stack, including PostgreSQL: approximately **$70/month on GCP or $75/month on EC2** with small storage/backups and minimal traffic. That removes managed-database recovery and requires a later database migration. It is not the managed-foundation estimate below. Lightsail and other bundled offers are outside this EC2/Compute Engine comparison.

## Workload and sizing assumptions

| Input | Planning assumption |
| --- | --- |
| Registered users and continuously linked accounts | 1,000 each; one account/user |
| Traffic | 500 messages/account/day: 500,000/day; these include inbound traffic, not 500 sends/account/day |
| Retention | 90 days: up to 45 million messages at that traffic rate |
| API activity | 100 calls/user/day: 3 million/month; 100 concurrent interactive clients and 50 requests/second peak |
| Cached media | Average 100 MiB/account, approximately 98 GiB total; the existing per-workspace cap remains 1 GiB |
| Application/identity PostgreSQL | 500 GiB initially, with automatic storage growth and alerts |
| Protocol/worker disks | Four 200 GiB volumes, including worker boot/storage allowance |
| API/Keycloak boot disks | Four 20 GiB volumes |
| Outbound internet traffic | 1 TiB/month to North America/Europe; include worker traffic, user downloads, uploads to WhatsApp and web responses |
| Worker memory | **Unmeasured planning allowance: 100 MiB/account**, plus process/OS headroom |
| Worker baseline | Four x86 VMs, 8 vCPU/32 GiB each, approximately 250 assigned accounts each |
| Database redundancy | Primary plus one standby in two zones, 4 vCPU/16 GiB per node |
| API redundancy | Two replicas across two zones, autoscale to six |
| Identity redundancy | Two explicitly configured Keycloak cluster nodes |
| Protocol availability | Recoverable persistent disks/backups; no warm spare or uninterrupted worker failover included |

The recorded 20-account test used injected providers. It did not construct real WhatsApp sessions and cannot establish memory/account, real-session CPU or 1,000-account throughput. The 100 MiB allowance is a capacity-planning input to replace with measurements, not a benchmark. A history-sync burst, large media workload or larger protocol caches can change both worker and database requirements materially.

## Zero-user managed foundation

Keep the site/authentication available; run no account workers. Caddy handles HTTPS and app/auth hostnames on the single application VM, so there is no paid load balancer or NAT gateway.

| Component | GCP | AWS |
| --- | --- | --- |
| API + React + Keycloak | One `e2-standard-2`, 2 vCPU/8 GiB | One `t3a.large`, 2 vCPU/8 GiB |
| PostgreSQL | Cloud SQL Enterprise, 1 vCPU/3.75 GiB, single zone | RDS PostgreSQL `db.t4g.small`, 2 vCPU/2 GiB, Single-AZ |
| Database storage | 20 GiB SSD | 20 GiB gp3 |
| VM storage | 30 GiB balanced persistent disk | 30 GiB gp3 |
| Backups | Managed database backup plus encrypted GCS protocol/exports as needed | RDS automated backups plus encrypted S3 protocol/exports as needed |
| Secrets | Secret Manager | Secrets Manager |
| Account workers | Zero | Zero |

Entry database tiers differ in memory and CPU sharing; both are intended for an empty site. AWS's smaller database tier is why this particular zero-user foundation is cheaper on AWS. T3a/T4g CPU-credit usage is negligible in this empty-site model; resize or model credit charges if these become continuously busy.

| Monthly line item | GCP | AWS |
| --- | ---: | ---: |
| Combined app/auth VM | $48.92 | $54.90 |
| Managed database compute | $49.31 | $23.36 |
| Database storage | $3.40 | $2.30 |
| VM disk | $3.00 | $2.40 |
| One public IPv4 | $3.65 | $3.65 |
| Backup/logging/DNS/secrets/registry allowance | $10.00 | $10.00 |
| **Estimated total** | **$118.28** | **$96.61** |

A deployment that is completely turned off has a different bill: retained disks, snapshots and secrets still cost money. An already grown database also retains its provisioned capacity; losing users does not automatically restore these empty-installation costs.

## Production layout for 1,000 linked accounts

```mermaid
flowchart TD
  U[Browsers and MCP clients] --> L[Managed HTTPS load balancer]
  L --> A[API and React: 2 to 6 VM replicas]
  L --> K[Keycloak: 2 clustered nodes]
  A --> P[(Managed PostgreSQL primary + standby)]
  K --> P
  W[Worker controller: 4 assigned worker VMs] --> P
  W --> D[(Encrypted per-worker protocol block disks)]
  W --> WA[WhatsApp]
  B[Coordinated database and protocol backups] --> O[Encrypted GCS or S3 backup objects]
```

| Responsibility | GCP implementation | AWS implementation |
| --- | --- | --- |
| Public HTTPS and host routing | External Application Load Balancer; managed certificates | ALB; ACM certificates |
| API autoscaling | Stateless Compute Engine managed instance group, 2-6 `e2-standard-2` VMs | EC2 Auto Scaling Group, 2-6 `m6a.large` VMs |
| Identity | Two `e2-standard-2` Keycloak VMs | Two `m6a.large` Keycloak VMs |
| Account workers | Four `e2-standard-8` VMs with explicit account assignments | Four `m6a.2xlarge` VMs with explicit account assignments |
| Protocol storage | Single-writer zonal balanced Persistent Disks | Single-writer zonal encrypted EBS gp3 volumes |
| Application/identity database | Cloud SQL Enterprise regional HA, 4 vCPU/16 GiB primary and matching standby | RDS PostgreSQL `db.m6g.xlarge`, Multi-AZ primary and one standby |
| Recovery storage | GCS and disk snapshots | S3 and EBS snapshots |
| Secrets and telemetry | Secret Manager, Cloud Monitoring/Logging | Secrets Manager, CloudWatch |

The API and identity databases can share the managed PostgreSQL instance with separate databases/roles at this size. Keep database access private. The estimate uses public IPv4 addresses for VM outbound access, with worker inbound traffic blocked and API/auth backend ingress restricted to the load balancer. Administration uses the provider's controlled management channel. This avoids a mandatory NAT gateway. If private-only compute is required, add the relevant NAT/endpoints and data-processing costs.

At 1,000 users, the paid load balancer has a specific purpose: routing to redundant API and identity replicas and supporting API autoscaling. It is not required for the zero-user single-VM public entry point. Caddy can remain on backend nodes as appropriate; it does not replace the shared entry point in this redundant layout.

No Kubernetes cluster, Redis, Pub/Sub or SQS service is assumed. PostgreSQL already holds durable jobs, outbox state and global quotas. The API serves the React build; a CDN is optional. Media remains encrypted content in PostgreSQL, matching the current implementation; GCS/S3 here hold backups, not a silently substituted media backend.

## Itemized 1,000-account monthly estimate

| Line item | GCP | AWS |
| --- | ---: | ---: |
| Four 8 vCPU/32 GiB worker VMs | $782.69 | $1,009.15 |
| Two 2 vCPU/8 GiB API VMs | $97.84 | $126.14 |
| Two 2 vCPU/8 GiB Keycloak VMs | $97.84 | $126.14 |
| Managed PostgreSQL primary + standby, 4 vCPU/16 GiB per node | $404.71 | $464.28 |
| 500 GiB mirrored database SSD storage | $170.00 | $115.00 |
| 880 GiB total VM disks | $88.00 | $70.40 |
| Load balancer, processing and public IPv4 allowance | $65.00 | $75.00 |
| 1 TiB internet outbound | $122.88 | $83.16 |
| Additional backups/snapshots/exports allowance | $60.00 | $30.00 |
| Logging, DNS, secrets and image registry allowance | $40.00 | $40.00 |
| Cross-zone application traffic allowance | $20.00 | $20.00 |
| **Estimated baseline** | **$1,948.96** | **$2,159.28** |
| **Initial operating budget with uncertainty margin** | **about $2,300** | **about $2,600** |

Some rows are calculated resource charges; rows explicitly marked allowance are planning reserves. Database HA compute/storage already include the standby: do not double them again. RDS automated backup storage within its included allowance is not charged again; the AWS backup reserve is for extra protocol snapshots/exports and usage beyond included coverage. GCP's backup reserve includes separately billed database backup storage. AWS egress applies its 100 GB/month aggregate free internet data allowance; if that allowance is consumed elsewhere, add about $9. Google free/promotional usage is conservatively not subtracted. Destination region, logging volume, backup churn, cross-zone placement and traffic can alter the bill.

The public price files were read directly: AWS EC2 selected rates have effective date 2026-10-01, and the RDS regional file was published 2026-10-06. Selected AWS rate records and a machine-readable calculation are retained locally under ignored `artifacts/cloud-estimate/`.

## What scales, and when

1. Start with one combined API/Keycloak VM and the small single-zone managed database. Enable API groups only after separating Keycloak from the disposable API host. A deliberate infrastructure upgrade is needed to move from this inexpensive launch tier to the redundant production tier; it is not all an automatic per-request transition.
2. Scale the API from two to six replicas using CPU and active-request load, with bounded media concurrency and a database pool budget. Add connection counts and queue latency to scaling guardrails. Keep Keycloak at two clustered instances initially.
3. Run approximately 250 assigned accounts per worker only after profiling validates that capacity. Add workers based on allocated account capacity, memory, event-loop lag and queue age. A disconnected account is not an idle HTTP request and still needs its saved protocol state. Scale-in requires a completed account drain and safe storage handoff.
4. Keep PostgreSQL's compute stable initially, with storage autoscaling enabled. Resize compute after observing memory, query latency and IOPS. PostgreSQL does not become cheap or scale to zero because the API has no requests.
5. When accounts are deleted, reclaim assignments and eligible cached data. Removing API traffic alone must never terminate linked-device ownership or create replacement sends.

At a fixed 1,000-account population, all four baseline worker VMs remain running. Keeping six rather than two API VMs for an entire month adds approximately $220 on GCP or $275 on AWS after small disk/IP allowances. An additional 32 GiB worker costs approximately $220 or $275/month including its 200 GiB disk and public IP. Neither amount includes a larger database tier if needed.

With measured worker usage around 50 MiB/account, four 16 GiB workers may fit; compared with this 32 GiB model, compute falls by about $391/month on GCP or $505/month on AWS. Around 200 MiB/account, four 64 GiB workers may be required; compute rises by about $783 or $1,009/month. Memory is not the only bottleneck, so CPU/backfill/download tests must also pass before choosing these alternatives.

## Required application work before 1,000 accounts

- Replace the single-host supervisor's all-account scan/claim behavior with explicit worker/shard placement, draining and durable disk mapping. A new worker must not claim an account whose protocol files live elsewhere and start an empty session.
- Replace one database session/advisory lock/monitor per account with a carefully fenced ownership design using bounded pools and batch renewal, or explicitly fund and benchmark more than 1,000 PostgreSQL sessions. The current default 10-connection pool does not remove those extra dedicated sessions. Update queue polling/retention leadership to avoid duplicate global work on every worker.
- Preserve dispatching-to-unknown crash semantics and the prohibition on replacement sends throughout lease loss, worker handoff and network partitions. A fencing counter alone cannot recall a network request already in flight.
- Make grant-wide SSE limits shared across API replicas; preserve per-process admission/authentication limits and globally enforced tenant/send quotas.
- Adapt and test bootstrap/migration/SECURITY DEFINER privileges for Cloud SQL/RDS. The current self-managed setup uses true administrator privileges and BYPASSRLS; managed database privilege models differ. Verify global account capacity and credential lookups still work under forced row policies.
- Configure the two-node Keycloak cluster/discovery, trusted proxy settings and controlled updates. Update coordinated database/protocol backup and restore procedures for multiple machines and managed databases.
- Raise `ACTIVE_ACCOUNT_LIMIT` from 20 only after real-device resource tests and a safe staged rollout. Keep the three-account workspace limit and read-only connection defaults unless separately changed.

API/database redundancy is included. Uninterrupted account failover, cross-region disaster recovery, a hot spare, a WAF/CDN, taxes, paid cloud support, engineering and LLM/client subscriptions are not included. Protocol disks are zonal; losing a zone can disconnect its accounts until recovery. Database Multi-AZ does not fix missing protocol state. This needs a separately validated recovery design if a strict availability target is required.

## Price references

- [GCP general-purpose VM prices](https://cloud.google.com/products/compute/pricing/general-purpose?hl=en)
- [GCP Cloud SQL compute, HA storage and backup prices](https://cloud.google.com/sql/pricing?hl=en)
- [GCP disk prices](https://cloud.google.com/compute/disks-image-pricing)
- [GCP load balancing](https://cloud.google.com/load-balancing/pricing), [network/NAT/IP prices](https://cloud.google.com/vpc/network-pricing)
- [AWS EC2 pricing](https://aws.amazon.com/ec2/pricing/on-demand/) and [public us-east-1 EC2 price file](https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AmazonEC2/current/us-east-1/index.csv)
- [AWS RDS PostgreSQL prices](https://aws.amazon.com/rds/postgresql/pricing/) and [public us-east-1 RDS price file](https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AmazonRDS/current/us-east-1/index.json)
- [AWS EBS prices](https://aws.amazon.com/ebs/pricing/), [ALB prices](https://aws.amazon.com/elasticloadbalancing/pricing/), [IPv4/NAT prices](https://aws.amazon.com/vpc/pricing/)
- [Keycloak distributed-cache/cluster configuration](https://www.keycloak.org/server/caching)

The local machine-readable estimate is at `artifacts/cloud-estimate/estimate.json`. No cloud resources were created and application code was not changed for this plan.
