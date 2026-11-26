use crate::{
    config::Config,
    model::{Attachment, SourceKind, SourceRef},
    provider::{Archive, RustProvider, WaProvider},
    store::Store,
};
use anyhow::Result;
use serde_json::{Value, json};
use sqlx::{Connection, Row};
use std::{collections::HashMap, future::Future, path::Path, pin::Pin, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub struct ProviderSession {
    pub provider: Box<dyn WaProvider>,
    pub shutdown: Pin<Box<dyn Future<Output = ()> + Send>>,
}
#[async_trait::async_trait]
pub trait ProviderFactory: Send + Sync {
    async fn open(&self, path: &Path, archive: Archive, pair_code: bool)
    -> Result<ProviderSession>;
}
pub struct RustFactory;
#[async_trait::async_trait]
impl ProviderFactory for RustFactory {
    async fn open(
        &self,
        path: &Path,
        archive: Archive,
        pair_code: bool,
    ) -> Result<ProviderSession> {
        let (provider, handle) = RustProvider::open(path, archive, pair_code).await?;
        let released = provider.client.store_release();
        Ok(ProviderSession {
            provider: Box::new(provider),
            shutdown: Box::pin(async move {
                let report = handle.shutdown().await;
                if !matches!(
                    report.shutdown.inbound,
                    whatsapp_rust::DrainOutcome::Completed
                ) || !matches!(
                    report.shutdown.outbound,
                    whatsapp_rust::DrainOutcome::Completed
                ) || !matches!(
                    report.shutdown.signal_settle,
                    whatsapp_rust::DrainOutcome::Completed
                ) || report.shutdown.device.is_err()
                    || report.shutdown.message_secrets.failed_batches > 0
                {
                    tracing::warn!(
                        kind = "protocol_shutdown",
                        "protocol cleanup incomplete; receipt reconciliation may be needed"
                    );
                }
                released.wait().await;
            }),
        })
    }
}
pub async fn run(config: Config, store: Store, stop: CancellationToken) -> Result<()> {
    run_with_factory(config, store, stop, Arc::new(RustFactory)).await
}
pub async fn run_with_factory(
    config: Config,
    store: Store,
    stop: CancellationToken,
    factory: Arc<dyn ProviderFactory>,
) -> Result<()> {
    let mut actors: HashMap<Uuid, (CancellationToken, tokio::task::JoinHandle<()>)> =
        HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut cleanup = 0;
    loop {
        tokio::select! {_=stop.cancelled()=>break,_=tick.tick()=>{}}
        tokio::fs::write("/tmp/whatsup-worker-health", b"ok").await?;
        let finished: Vec<_> = actors
            .iter()
            .filter(|(_, (_, h))| h.is_finished())
            .map(|(id, _)| *id)
            .collect();
        for id in finished {
            if let Some((_, handle)) = actors.remove(&id) {
                let _ = handle.await;
            }
        }
        store.cancel_expired_workspace_work().await?;
        let rows = sqlx::query("SELECT a.id,a.owner_id,a.desired_state,a.state,(w.trial_started_at IS NULL OR w.trial_started_at+interval '168 hours'>clock_timestamp() OR w.paid_until>clock_timestamp()) IS TRUE access_allowed FROM accounts a JOIN workspace_access w ON w.owner_id=a.owner_id")
            .fetch_all(&store.pool)
            .await?;
        for r in rows {
            let id: Uuid = r.get("id");
            let owner: Uuid = r.get("owner_id");
            let desired: String = r.get("desired_state");
            let state: String = r.get("state");
            if desired == "delete" {
                if let Some((cancel, _)) = actors.get(&id) {
                    cancel.cancel();
                    continue;
                }
                delete_account(&config, &store, owner, id).await?;
                continue;
            }
            if !r.get::<bool, _>("access_allowed") {
                if let Some((cancel, _)) = actors.get(&id) {
                    cancel.cancel();
                } else if !matches!(
                    state.as_str(),
                    "trial_expired" | "revoked" | "wrong_account" | "pairing_expired"
                ) {
                    store
                        .status(
                            owner,
                            id,
                            "trial_expired",
                            json!({"reason":"trial_expired"}),
                        )
                        .await?;
                }
                continue;
            }
            let reconnect:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM jobs WHERE account_id=$1 AND kind='reconnect' AND state='queued')").bind(id).fetch_one(&store.pool).await?;
            if let Some((cancel, _)) = actors.get(&id) {
                if reconnect {
                    cancel.cancel();
                }
                continue;
            }
            if matches!(
                state.as_str(),
                "revoked" | "wrong_account" | "pairing_expired"
            ) && !reconnect
            {
                continue;
            }
            let cancel = stop.child_token();
            let actor_stop = cancel.clone();
            let c = config.clone();
            let s = store.clone();
            let factory = factory.clone();
            let handle = tokio::spawn(async move {
                if let Err(error) = actor(c, s.clone(), owner, id, actor_stop, factory).await {
                    tracing::error!(kind = "account_actor", "account worker stopped");
                    let _ = s
                        .status(
                            owner,
                            id,
                            if error.is::<crate::provider::AccountMismatch>(){"wrong_account"}else{"worker_error"},
                            json!({"error":"Worker stopped; inspect account identity or request reconnect"}),
                        )
                        .await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            });
            actors.insert(id, (cancel, handle));
        }
        cleanup += 1;
        if cleanup % 30 == 0 && store.retention().await.is_err() {
            tracing::error!(kind = "retention", "retention failed");
        }
    }
    for (cancel, _) in actors.values() {
        cancel.cancel();
    }
    for (_, (_, handle)) in actors {
        let _ = handle.await;
    }
    Ok(())
}
async fn lock(config: &Config, id: Uuid) -> Result<Option<sqlx::PgConnection>> {
    let mut c = sqlx::PgConnection::connect(&config.database_url).await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
        .bind(id.to_string())
        .fetch_one(&mut c)
        .await?;
    Ok(locked.then_some(c))
}
async fn actor(
    config: Config,
    store: Store,
    owner: Uuid,
    account: Uuid,
    stop: CancellationToken,
    factory: Arc<dyn ProviderFactory>,
) -> Result<()> {
    let Some(mut ownership) = lock(&config, account).await? else {
        return Ok(());
    };
    let r=sqlx::query("SELECT expected_phone,status,state,desired_state FROM accounts WHERE owner_id=$1 AND id=$2").bind(owner).bind(account).fetch_one(&mut ownership).await?;
    if r.get::<String, _>("desired_state") != "active" {
        return Ok(());
    }
    let dir = config.data_dir.join(account.to_string());
    if matches!(
        r.get::<String, _>("state").as_str(),
        "revoked" | "wrong_account"
    ) && dir.exists()
    {
        tokio::fs::remove_dir_all(&dir).await?;
    }
    // A dispatched intent can never be put back into the queue after a crash.
    sqlx::query("UPDATE outbox SET state='unknown',payload='{}',updated_at=now() WHERE owner_id=$1 AND account_id=$2 AND state='dispatching'").bind(owner).bind(account).execute(&mut ownership).await?;
    sqlx::query("UPDATE jobs SET state='queued',updated_at=now() WHERE owner_id=$1 AND account_id=$2 AND state='running'").bind(owner).bind(account).execute(&mut ownership).await?;

    let archive = Archive {
        store: store.clone(),
        owner,
        account,
        expected_phone: r.get("expected_phone"),
        stop: stop.clone(),
    };
    let pair_code = r.get::<Value, _>("status")["use_pair_code"]
        .as_bool()
        .unwrap_or(false);
    let ProviderSession { provider, shutdown } = factory.open(&dir, archive, pair_code).await?;
    if let Err(error)=sqlx::query("UPDATE jobs SET state='completed',updated_at=now(),result='{\"state\":\"reconnecting\"}' WHERE owner_id=$1 AND account_id=$2 AND kind='reconnect' AND state='queued' AND EXISTS(SELECT 1 FROM accounts WHERE id=$2 AND desired_state='active')").bind(owner).bind(account).execute(&mut ownership).await {
        stop.cancel();
        drop(provider);
        shutdown.await;
        return Err(error.into());
    }
    let release = CancellationToken::new();
    let release_lock = release.clone();
    let monitor_stop = stop.clone();
    let monitor = tokio::spawn(async move {
        loop {
            tokio::select! {_=monitor_stop.cancelled()=>break,_=tokio::time::sleep(Duration::from_secs(1))=>{}}
            let desired = tokio::time::timeout(
                Duration::from_secs(2),
                sqlx::query_scalar::<_, String>(
                    "SELECT CASE WHEN w.trial_started_at IS NULL OR w.trial_started_at+interval '168 hours'>clock_timestamp() OR w.paid_until>clock_timestamp() THEN a.desired_state ELSE 'trial_expired' END FROM accounts a JOIN workspace_access w ON w.owner_id=a.owner_id WHERE a.owner_id=$1 AND a.id=$2",
                )
                .bind(owner)
                .bind(account)
                .fetch_optional(&mut ownership),
            )
            .await;
            if !matches!(desired,Ok(Ok(Some(ref s))) if s=="active") {
                monitor_stop.cancel();
                break;
            }
        }
        release_lock.cancelled().await;
        drop(ownership);
    });
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut count = 0;
    let mut previously_connected = false;
    loop {
        tokio::select! {_=stop.cancelled()=>break,_=tick.tick()=>{}}
        if !provider.connected() {
            previously_connected = false;
            continue;
        }
        if !previously_connected {
            tokio::select! {_=stop.cancelled()=>break,_=tokio::time::timeout(Duration::from_secs(90),provider.enumerate())=>{}}
            tokio::select! {_=stop.cancelled()=>break,result=tokio::time::timeout(Duration::from_secs(90),provider.poll_channels())=>{if !matches!(result,Ok(Ok(()))){let _=store.status(owner,account,"connected",json!({"history_gap":"channel_poll_failed"})).await;}}}
            previously_connected = true;
        }
        tokio::select! {_=stop.cancelled()=>break,result=work_jobs(&store,owner,account,provider.as_ref())=>{if result.is_err(){tracing::error!(kind="jobs","job execution failed");}}}
        if stop.is_cancelled() {
            break;
        }
        tokio::select! {_=stop.cancelled()=>break,result=dispatch_one(&store,owner,account,provider.as_ref())=>{if result.is_err(){tracing::error!(kind="outbox","send dispatch failed");}}}
        count += 1;
        if count % 30 == 0 {
            tokio::select! {_=stop.cancelled()=>break,result=tokio::time::timeout(Duration::from_secs(90),provider.poll_channels())=>{if !matches!(result,Ok(Ok(()))){let _=store.status(owner,account,"connected",json!({"history_gap":"channel_poll_failed"})).await;}}}
        }
    }
    // Cancellation tells durability hooks to reject further writes before protocol shutdown.
    stop.cancel();
    drop(provider);
    shutdown.await;
    let reconciliation=async {
        let mut tx=store.tenant(owner).await?;
        sqlx::query("UPDATE outbox SET state='unknown',payload='{}',updated_at=now() WHERE owner_id=$1 AND account_id=$2 AND state='dispatching'").bind(owner).bind(account).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok::<_,crate::error::Error>(())
    }.await;
    release.cancel();
    let _ = monitor.await;
    reconciliation?;
    Ok(())
}
async fn work_jobs(
    store: &Store,
    owner: Uuid,
    account: Uuid,
    provider: &dyn WaProvider,
) -> Result<()> {
    store.require_workspace_access(owner).await?;
    let mut tx = store.tenant(owner).await?;
    let row=sqlx::query("UPDATE jobs SET state='running',updated_at=now() WHERE id=(SELECT id FROM jobs WHERE owner_id=$1 AND account_id=$2 AND state='queued' AND kind<>'reconnect' ORDER BY created_at FOR UPDATE SKIP LOCKED LIMIT 1) AND owner_id=$1 RETURNING *").bind(owner).bind(account).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    let Some(r) = row else {
        return Ok(());
    };
    let id: Uuid = r.get("id");
    let payload: Value = r.get("payload");
    let kind: String = r.get("kind");
    let result=tokio::time::timeout(Duration::from_secs(120),async {
  match kind.as_str(){
   "history"=>{let source:SourceRef=serde_json::from_value(payload["source"].clone())?;let sid=store.source_id(owner,account,&source).await?;let mut tx=store.tenant(owner).await?;
    let anchor=sqlx::query("SELECT anchor,server_id FROM messages WHERE owner_id=$1 AND account_id=$2 AND source=$3 AND expires_at>now() AND NOT deleted ORDER BY timestamp,id LIMIT 1").bind(owner).bind(account).bind(sid).fetch_optional(&mut *tx).await?;
    let mut a=anchor.as_ref().map(|r|r.get::<Value,_>("anchor")).unwrap_or(json!({}));if let Some(n)=anchor.and_then(|r|r.get::<Option<i64>,_>("server_id")){a["server_id"]=json!(n);}drop(tx);provider.history(&source,&a).await
   },
   "download"=>{let media:Uuid=serde_json::from_value(payload["media_id"].clone())?;let row=store.media(owner,account,media).await?;
    let descriptor=row.get::<Option<Vec<u8>>,_>("descriptor").ok_or_else(||anyhow::anyhow!("missing media descriptor"))?;let bytes=provider.download(&store.vault.open(&descriptor)?).await?;
    store.cache_media(owner,account,media,&bytes).await?;Ok(json!({"media_id":media,"download_path":format!("/api/v1/accounts/{account}/media/{media}/content")}))
   },
   "avatar"=>{let source:SourceRef=serde_json::from_value(payload["source"].clone())?;let bytes=provider.avatar(&source).await?;if let Some(bytes)=bytes{let media=store.upload(owner,account,&Attachment{kind:"image".into(),mime:"image/jpeg".into(),filename:String::new(),caption:String::new()},&bytes).await?;Ok(json!({"media_id":media,"download_path":format!("/api/v1/accounts/{account}/media/{media}/content")}))}else{Ok(json!({"available":false}))}},
   _=>anyhow::bail!("unknown job type")
  }
 }).await;
    match result {
        Ok(Ok(result)) => store.job_result(owner,id,"completed",result).await?,
        Ok(Err(error)) if error.downcast_ref::<crate::error::Error>().is_some_and(|e|e.status==axum::http::StatusCode::CONFLICT) => store.job_result(owner,id,"failed",json!({"error":"workspace media quota exceeded","status":409})).await?,
        _ => store.job_result(owner,id,"failed",json!({"error":"Source unavailable, expired, or request failed","history_gap":true})).await?,
    }
    Ok(())
}
pub async fn dispatch_one(
    store: &Store,
    owner: Uuid,
    account: Uuid,
    provider: &dyn WaProvider,
) -> Result<()> {
    let mut tx = store.tenant(owner).await?;
    let r=sqlx::query("SELECT o.*,g.can_send,g.revoked_at,(w.trial_started_at IS NULL OR w.trial_started_at+interval '168 hours'>clock_timestamp() OR w.paid_until>clock_timestamp()) IS TRUE access_allowed FROM outbox o JOIN workspace_access w ON w.owner_id=o.owner_id JOIN grants g ON g.owner_id=o.owner_id AND g.id=o.grant_id WHERE o.owner_id=$1 AND o.account_id=$2 AND o.state='queued' ORDER BY o.created_at FOR UPDATE OF o SKIP LOCKED LIMIT 1").bind(owner).bind(account).fetch_optional(&mut *tx).await?;
    let Some(r) = r else {
        return Ok(());
    };
    let id: Uuid = r.get("id");
    let grant: Uuid = r.get("grant_id");
    if !r.get::<bool, _>("access_allowed")
        || r.get::<chrono::DateTime<chrono::Utc>, _>("queue_expires_at") <= chrono::Utc::now()
        || !r.get::<bool, _>("can_send")
        || r.get::<Option<chrono::DateTime<chrono::Utc>>, _>("revoked_at")
            .is_some()
    {
        sqlx::query("UPDATE outbox SET state='cancelled',payload='{}',updated_at=now() WHERE owner_id=$1 AND id=$2").bind(owner).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(());
    }
    let mut payload: Value = r.get("payload");
    let recipient = SourceRef {
        kind: SourceKind::Personal,
        id: r.get("recipient"),
    };
    let protocol_id: String = r.get("protocol_id");
    let media_result: Result<Option<(Attachment, Vec<u8>)>> = async {
        Ok(if let Some(mid) = payload["media_id"].as_str() {
            let mid: Uuid = mid.parse()?;
            let row = sqlx::query("SELECT * FROM media WHERE owner_id=$1 AND account_id=$2 AND id=$3 AND expires_at>now() FOR SHARE").bind(owner).bind(account).bind(mid).fetch_optional(&mut *tx).await?.ok_or_else(||anyhow::anyhow!("attachment unavailable"))?;
            let content = row
                .get::<Option<Vec<u8>>, _>("content")
                .ok_or_else(|| anyhow::anyhow!("attachment unavailable"))?;
            Some((
                Attachment {
                    kind: row.get("kind"),
                    mime: row.get("mime"),
                    filename: row.get("filename"),
                    caption: payload["caption"].as_str().unwrap_or("").into(),
                },
                store.vault.open(&content)?,
            ))
        } else {
            None
        })
    }
    .await;
    let media = match media_result {
        Ok(media) => media,
        Err(_) => {
            sqlx::query("UPDATE outbox SET state='failed',payload='{}',receipt=jsonb_build_object('error','attachment unavailable before dispatch'),updated_at=now() WHERE owner_id=$1 AND id=$2").bind(owner).bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(());
        }
    };

    let seconds:Option<i64>=sqlx::query_scalar("SELECT (metadata->>'ephemeral_expiration')::bigint FROM sources WHERE owner_id=$1 AND account_id=$2 AND kind='personal' AND source_id=$3").bind(owner).bind(account).bind(&recipient.id).fetch_optional(&mut *tx).await?.flatten();
    if let Some(seconds) = seconds.filter(|n| *n > 0) {
        let expires_at = chrono::Utc::now() + chrono::Duration::seconds(seconds);
        payload["_expires_at"] = json!(expires_at);
        if let Some(mid) = payload["media_id"]
            .as_str()
            .and_then(|s| s.parse::<Uuid>().ok())
        {
            sqlx::query("UPDATE media SET expires_at=least(expires_at,$4) WHERE owner_id=$1 AND account_id=$2 AND id=$3")
                .bind(owner).bind(account).bind(mid).bind(expires_at).execute(&mut *tx).await?;
        }
    }
    payload["_grant_id"] = json!(grant);
    let started=sqlx::query(
        "UPDATE outbox SET state='dispatching',payload='{}',updated_at=now() WHERE owner_id=$1 AND id=$2 AND queue_expires_at>clock_timestamp() AND EXISTS(SELECT 1 FROM workspace_access w WHERE w.owner_id=$1 AND (w.trial_started_at IS NULL OR w.trial_started_at+interval '168 hours'>clock_timestamp() OR w.paid_until>clock_timestamp()))",
    )
    .bind(owner)
    .bind(id)
    .execute(&mut *tx)
    .await?.rows_affected();
    if started == 0 {
        sqlx::query("UPDATE outbox SET state='cancelled',payload='{}',updated_at=now() WHERE owner_id=$1 AND id=$2").bind(owner).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(());
    }
    tx.commit().await?;
    // No retry path exists from dispatching/unknown. Only receipt/echo reconciliation advances them.
    let result = tokio::time::timeout(
        Duration::from_secs(120),
        provider.send(&recipient, &protocol_id, &payload, media),
    )
    .await;
    let state = if matches!(result, Ok(Ok(()))) {
        "server_ack"
    } else {
        "unknown"
    };
    let mut tx = store.tenant(owner).await?;
    sqlx::query("UPDATE outbox SET state=$3,updated_at=now() WHERE owner_id=$1 AND id=$2 AND state='dispatching'").bind(owner).bind(id).bind(state).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
async fn delete_account(config: &Config, _store: &Store, owner: Uuid, account: Uuid) -> Result<()> {
    let Some(mut conn) = lock(config, account).await? else {
        return Ok(());
    };
    // The owning actor is stopped before credentials or application content are removed.
    let path = config.data_dir.join(account.to_string());
    if path.exists() {
        tokio::fs::remove_dir_all(path).await?;
    }
    sqlx::query("DELETE FROM accounts WHERE owner_id=$1 AND id=$2 AND desired_state='delete'")
        .bind(owner)
        .bind(account)
        .execute(&mut conn)
        .await?;
    Ok(())
}
