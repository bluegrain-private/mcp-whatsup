//! Simulated single-host pilot: no WhatsApp client is constructed.
use anyhow::Result;
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use whatsup::{
    config::Config,
    model::{Attachment, SourceRef},
    provider::{Archive, WaProvider},
    store::Store,
    worker::{ProviderFactory, ProviderSession, run_with_factory},
};

#[derive(Default)]
struct Simulation {
    live: Mutex<HashSet<Uuid>>,
    opens: AtomicUsize,
    shutdowns: AtomicUsize,
    connected: AtomicBool,
    blocked: AtomicUsize,
    shutdown_gate: AtomicBool,
}
struct SimProvider {
    sim: Arc<Simulation>,
}
#[async_trait]
impl WaProvider for SimProvider {
    fn connected(&self) -> bool {
        self.sim.connected.load(Ordering::SeqCst)
    }
    async fn send(
        &self,
        _: &SourceRef,
        _: &str,
        _: &Value,
        _: Option<(Attachment, Vec<u8>)>,
    ) -> Result<()> {
        panic!("simulation must never send")
    }
    async fn history(&self, _: &SourceRef, _: &Value) -> Result<Value> {
        Ok(json!({}))
    }
    async fn download(&self, _: &[u8]) -> Result<Vec<u8>> {
        Ok(vec![0; 20])
    }
    async fn avatar(&self, _: &SourceRef) -> Result<Option<Vec<u8>>> {
        Ok(Some(vec![0; 20]))
    }
    async fn enumerate(&self) -> Result<()> {
        self.sim.blocked.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
    async fn poll_channels(&self) -> Result<()> {
        Ok(())
    }
}
struct SimFactory(Arc<Simulation>);
#[async_trait]
impl ProviderFactory for SimFactory {
    async fn open(&self, _: &Path, archive: Archive, _: bool) -> Result<ProviderSession> {
        let sim_state = &self.0;
        // A separately opened connection must not acquire the actor's lock.
        let mut conn = archive.store.pool.acquire().await?;
        let available: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
                .bind(archive.account.to_string())
                .fetch_one(&mut *conn)
                .await?;
        assert!(
            !available,
            "factory started without exclusive database ownership"
        );
        assert!(
            sim_state.live.lock().unwrap().insert(archive.account),
            "previous protocol session still live"
        );
        sim_state.opens.fetch_add(1, Ordering::SeqCst);
        let sim = self.0.clone();
        Ok(ProviderSession {
            provider: Box::new(SimProvider {
                sim: self.0.clone(),
            }),
            shutdown: Box::pin(async move {
                while sim.shutdown_gate.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                assert!(archive.stop.is_cancelled());
                assert!(sim.live.lock().unwrap().remove(&archive.account));
                sim.shutdowns.fetch_add(1, Ordering::SeqCst);
            }),
        })
    }
}
async fn eventually(mut check: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("simulation condition");
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn twenty_accounts_reconnect_disconnected_and_stalled_with_deletion_precedence() {
    let base = std::env::var("TEST_DATABASE_URL").expect("disposable administrator database");
    let control = Store::connect(&base, &[7; 32]).await.unwrap();
    let name = format!("pilot_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&control.pool)
        .await
        .unwrap();
    let mut url = url::Url::parse(&base).unwrap();
    url.set_path(&name);
    let store = Store::connect(url.as_str(), &[7; 32]).await.unwrap();
    sqlx::migrate::Migrator::new(Path::new("migrations"))
        .await
        .unwrap()
        .run(&store.pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        database_url: url.to_string(),
        public_url: "http://localhost".into(),
        issuer: "http://localhost".into(),
        client_id: String::new(),
        client_secret: String::new(),
        encryption_key: [7; 32],
        data_dir: dir.path().into(),
        bind: String::new(),
        requests_per_minute: 60,
        sends_hour: 20,
        sends_day: 100,
        active_account_limit: 20,
        admission_per_minute: 1200,
        auth_concurrency: 32,
        sse_per_grant: 2,
    };
    let mut accounts = Vec::new();
    for n in 0..20 {
        let owner = store.user(&format!("synthetic-{n}")).await.unwrap();
        let account = store
            .link_account(owner, &format!("+1809555{n:04}"), false, 20)
            .await
            .unwrap();
        accounts.push((owner, account));
    }
    let mut principals = Vec::new();
    for (owner, _) in &accounts {
        let grant = Uuid::new_v4();
        sqlx::query("INSERT INTO grants(id,owner_id,client_id,label) VALUES($1,$2,'simulation','simulation')").bind(grant).bind(owner).execute(&store.pool).await.unwrap();
        principals.push(whatsup::model::Principal {
            owner: *owner,
            grant,
            write_scope: false,
            console: false,
        });
    }
    let service = whatsup::service::Service {
        store: store.clone(),
        config: config.clone(),
    };
    let sim = Arc::new(Simulation::default());
    let stop = CancellationToken::new();
    let task = tokio::spawn(run_with_factory(
        config,
        store.clone(),
        stop.clone(),
        Arc::new(SimFactory(sim.clone())),
    ));
    let start = Instant::now();
    eventually(async || sim.opens.load(Ordering::SeqCst) == 20).await;
    let startup_ms = start.elapsed().as_millis();
    let connections: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname=$1")
            .bind(&name)
            .fetch_one(&control.pool)
            .await
            .unwrap();
    assert!(
        connections <= 30,
        "20 dedicated ownership connections plus 10 pooled connections"
    );
    let mut latencies = Vec::new();
    for _ in 0..10 {
        let results = futures_util::future::join_all(accounts.iter().zip(&principals).map(
            |((_, account), principal)| {
                let service = &service;
                async move {
                    let start = Instant::now();
                    service
                        .call(
                            principal,
                            "wa_get_status",
                            whatsup::model::ToolArgs {
                                account_id: Some(*account),
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap();
                    start.elapsed().as_micros()
                }
            },
        ))
        .await;
        latencies.extend(results);
    }
    latencies.sort_unstable();
    let pooled_connections: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname=$1")
            .bind(&name)
            .fetch_one(&control.pool)
            .await
            .unwrap();
    assert!(pooled_connections <= 30);
    sim.shutdown_gate.store(true, Ordering::SeqCst);
    let reconnect_start = Instant::now();
    for (owner, account) in &accounts {
        let id = store
            .enqueue(*owner, *account, "reconnect", json!({}))
            .await
            .unwrap();
        assert_eq!(
            id,
            store
                .enqueue(*owner, *account, "reconnect", json!({}))
                .await
                .unwrap()
        );
    }
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert_eq!(
        sim.opens.load(Ordering::SeqCst),
        20,
        "replacement must wait for shutdown"
    );
    sim.shutdown_gate.store(false, Ordering::SeqCst);
    eventually(async || sim.opens.load(Ordering::SeqCst) == 40).await;
    let reconnect_ms = reconnect_start.elapsed().as_millis();
    assert_eq!(sim.shutdowns.load(Ordering::SeqCst), 20);
    eventually(async || {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE kind='reconnect' AND state='completed'",
        )
        .fetch_one(&store.pool)
        .await
        .unwrap();
        n == 20
    })
    .await;
    // Block enumeration independently of connectivity, then restart that actor.
    sim.connected.store(true, Ordering::SeqCst);
    eventually(async || sim.blocked.load(Ordering::SeqCst) == 20).await;
    let (owner, account) = accounts[0];
    let ordinary = store
        .enqueue(
            owner,
            account,
            "history",
            json!({"source":{"kind":"personal","id":"+18095550123"}}),
        )
        .await
        .unwrap();
    store
        .enqueue(owner, account, "reconnect", json!({}))
        .await
        .unwrap();
    eventually(async || sim.opens.load(Ordering::SeqCst) == 41).await;
    let state: String = sqlx::query_scalar("SELECT state FROM jobs WHERE id=$1")
        .bind(ordinary)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(state, "queued");
    let before = sim.opens.load(Ordering::SeqCst);
    let mut tx = store.pool.begin().await.unwrap();
    sqlx::query("UPDATE accounts SET desired_state='delete' WHERE id=$1")
        .bind(account)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO jobs(id,owner_id,account_id,kind,payload) VALUES($1,$2,$3,'reconnect','{}')",
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(account)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    eventually(async || {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts WHERE id=$1")
            .bind(account)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        n == 0
    })
    .await;
    assert_eq!(
        sim.opens.load(Ordering::SeqCst),
        before,
        "deletion wins over pending reconnect"
    );
    // Expiry cancels a disconnected/stalled actor and cannot start replacements.
    let (trial_owner, trial_account) = accounts[1];
    let trial_job = store
        .enqueue(
            trial_owner,
            trial_account,
            "avatar",
            json!({"source":{"kind":"personal","id":"+18095550123"}}),
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE workspace_access SET trial_started_at=now()-interval '169 hours' WHERE owner_id=$1",
    )
    .bind(trial_owner)
    .execute(&store.pool)
    .await
    .unwrap();
    eventually(async || !sim.live.lock().unwrap().contains(&trial_account)).await;
    eventually(async || {
        let state: String = sqlx::query_scalar("SELECT state FROM accounts WHERE id=$1")
            .bind(trial_account)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        state == "trial_expired"
    })
    .await;
    let job_state: String = sqlx::query_scalar("SELECT state FROM jobs WHERE id=$1")
        .bind(trial_job)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(job_state, "failed");
    assert_eq!(sim.opens.load(Ordering::SeqCst), before);
    // A verified future entitlement can resume this actor, never its failed work.
    sqlx::query(
        "UPDATE workspace_access SET paid_until=now()+interval '30 days' WHERE owner_id=$1",
    )
    .bind(trial_owner)
    .execute(&store.pool)
    .await
    .unwrap();
    eventually(async || sim.opens.load(Ordering::SeqCst) == before + 1).await;
    let job_state: String = sqlx::query_scalar("SELECT state FROM jobs WHERE id=$1")
        .bind(trial_job)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(job_state, "failed");
    let rss = std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find(|s| s.starts_with("VmRSS:"))
        .unwrap_or("VmRSS: unavailable")
        .to_owned();
    println!(
        "PILOT reads=200 concurrency=20 db_connections_peak_observed={} read_p50_us={} read_p95_us={} read_max_us={}",
        pooled_connections, latencies[100], latencies[190], latencies[199]
    );
    println!(
        "PILOT measured_at={} accounts=20 connections={} startup_ms={} reconnect_ms={} elapsed_ms={} {}",
        Utc::now(),
        connections,
        startup_ms,
        reconnect_ms,
        start.elapsed().as_millis(),
        rss
    );
    stop.cancel();
    task.await.unwrap().unwrap();
    assert!(sim.live.lock().unwrap().is_empty());
    store.pool.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&control.pool)
        .await
        .unwrap();
}
