//! Only the isolated encrypted restore drill supplies these fixture variables.
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use sqlx::Row;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use whatsup::{
    config::Config,
    model::{Attachment, SourceRef},
    provider::{Archive, WaProvider},
    store::Store,
    worker::{ProviderFactory, ProviderSession, run_with_factory},
};
struct Offline;
#[async_trait]
impl WaProvider for Offline {
    fn connected(&self) -> bool {
        false
    }
    async fn send(
        &self,
        _: &SourceRef,
        _: &str,
        _: &Value,
        _: Option<(Attachment, Vec<u8>)>,
    ) -> Result<()> {
        panic!("restored in-flight send must never be resent")
    }
    async fn history(&self, _: &SourceRef, _: &Value) -> Result<Value> {
        anyhow::bail!("offline")
    }
    async fn download(&self, _: &[u8]) -> Result<Vec<u8>> {
        anyhow::bail!("offline")
    }
    async fn avatar(&self, _: &SourceRef) -> Result<Option<Vec<u8>>> {
        anyhow::bail!("offline")
    }
    async fn enumerate(&self) -> Result<()> {
        Ok(())
    }
    async fn poll_channels(&self) -> Result<()> {
        Ok(())
    }
}
struct OfflineFactory(Arc<AtomicUsize>);
#[async_trait]
impl ProviderFactory for OfflineFactory {
    async fn open(&self, path: &Path, _: Archive, _: bool) -> Result<ProviderSession> {
        assert_eq!(
            std::fs::read(path.join("protocol.fixture"))?,
            b"synthetic protocol snapshot"
        );
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ProviderSession {
            provider: Box::new(Offline),
            shutdown: Box::pin(async {}),
        })
    }
}
#[tokio::test]
#[ignore = "requires RESTORE_DRILL=1, DATABASE_URL and restored synthetic fixtures"]
async fn restored_dispatching_intent_becomes_unknown_without_resend() {
    assert_eq!(std::env::var("RESTORE_DRILL").as_deref(), Ok("1"));
    let config = Config::worker_from_env().unwrap();
    let store = Store::connect(&config.database_url, &config.encryption_key)
        .await
        .unwrap();
    let before = sqlx::query("SELECT id,state,payload FROM outbox")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(before.get::<String, _>("state"), "dispatching");
    assert_eq!(before.get::<Value, _>("payload"), serde_json::json!({}));
    let opens = Arc::new(AtomicUsize::new(0));
    let stop = CancellationToken::new();
    let task = tokio::spawn(run_with_factory(
        config,
        store.clone(),
        stop.clone(),
        Arc::new(OfflineFactory(opens.clone())),
    ));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state: String = sqlx::query_scalar("SELECT state FROM outbox WHERE id=$1")
                .bind(before.get::<uuid::Uuid, _>("id"))
                .fetch_one(&store.pool)
                .await
                .unwrap();
            if state == "unknown" && opens.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    stop.cancel();
    task.await.unwrap().unwrap();
    let row = sqlx::query("SELECT state,payload,request_fingerprint FROM outbox")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("state"), "unknown");
    assert_eq!(row.get::<Value, _>("payload"), serde_json::json!({}));
    assert_eq!(row.get::<Vec<u8>, _>("request_fingerprint"), vec![7; 32]);
}
