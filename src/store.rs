use crate::{
    crypto::Vault,
    error::{Error, Result},
    model::*,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;
#[derive(Clone)]
pub struct Store {
    pub pool: PgPool,
    pub vault: Vault,
    pub limits: Limits,
}
#[derive(Clone)]
pub struct Limits {
    pub jobs: i64,
    pub media_bytes: i64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            jobs: 100,
            media_bytes: 1073741824,
        }
    }
}
impl Store {
    pub async fn connect(url: &str, key: &[u8; 32]) -> anyhow::Result<Self> {
        Ok(Self {
            pool: sqlx::postgres::PgPoolOptions::new()
                .max_connections(crate::config::positive("DB_POOL_SIZE", 10)?.try_into()?)
                .connect(url)
                .await?,
            vault: Vault::new(key),
            limits: Limits {
                jobs: crate::config::positive("JOBS_PER_ACCOUNT", 100)?,
                media_bytes: crate::config::positive("MEDIA_QUOTA_BYTES", 1073741824)?,
            },
        })
    }
    pub async fn tenant(&self, owner: Uuid) -> Result<Transaction<'_, Postgres>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('app.owner_id',$1,true)")
            .bind(owner.to_string())
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }
    pub async fn user(&self, sub: &str) -> Result<Uuid> {
        Ok(sqlx::query_scalar("INSERT INTO users(id,subject) VALUES($1,$2) ON CONFLICT(subject) DO UPDATE SET subject=excluded.subject RETURNING id").bind(Uuid::new_v4()).bind(sub).fetch_one(&self.pool).await?)
    }
    pub async fn link_account(
        &self,
        owner: Uuid,
        phone: &str,
        pair_code: bool,
        limit: i64,
    ) -> Result<Uuid> {
        self.require_workspace_access(owner).await?;
        if !crate::model::valid_phone(phone) || limit <= 0 {
            return Err(Error::bad("valid phone and capacity required"));
        }
        let mut tx = self.tenant(owner).await?;
        let total: i64 = sqlx::query_scalar("SELECT active_account_count()")
            .fetch_one(&mut *tx)
            .await?;
        if total >= limit {
            return Err(Error::busy("pilot linked-account capacity reached"));
        }
        sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
            .bind(owner)
            .fetch_one(&mut *tx)
            .await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM accounts WHERE owner_id=$1 AND desired_state='active'",
        )
        .bind(owner)
        .fetch_one(&mut *tx)
        .await?;
        if count >= 3 {
            return Err(Error::conflict("beta allows three linked numbers"));
        }
        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM accounts WHERE owner_id=$1 AND expected_phone=$2)",
        )
        .bind(owner)
        .bind(phone)
        .fetch_one(&mut *tx)
        .await?;
        if duplicate {
            return Err(Error::conflict("number already linked or pending deletion"));
        }
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO accounts(id,owner_id,expected_phone,status) VALUES($1,$2,$3,$4)")
            .bind(id)
            .bind(owner)
            .bind(phone)
            .bind(serde_json::json!({"use_pair_code":pair_code}))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(id)
    }
    pub async fn check_account(&self, owner: Uuid, account: Uuid) -> Result<()> {
        let mut tx = self.tenant(owner).await?;
        let found:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM accounts WHERE owner_id=$1 AND id=$2 AND desired_state='active')").bind(owner).bind(account).fetch_one(&mut *tx).await?;
        if found { Ok(()) } else { Err(Error::missing()) }
    }
    pub async fn check_grant(&self, p: &Principal, write: bool) -> Result<()> {
        let mut tx = self.tenant(p.owner).await?;
        let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM grants WHERE owner_id=$1 AND id=$2 AND revoked_at IS NULL AND ($3=false OR can_send))").bind(p.owner).bind(p.grant).bind(write).fetch_one(&mut *tx).await?;
        if !allowed || (write && !p.write_scope) {
            return Err(Error::denied());
        }
        Ok(())
    }
    pub async fn rate(&self, key: &str, period: i64, max: i32) -> Result<()> {
        let window = Utc::now().timestamp() / period;
        let n:i32=sqlx::query_scalar("INSERT INTO rate_buckets(key,bucket,count) VALUES($1,$2,1) ON CONFLICT(key,bucket) DO UPDATE SET count=rate_buckets.count+1 RETURNING count").bind(format!("{period}:{key}")).bind(window).fetch_one(&self.pool).await?;
        if n > max {
            return Err(Error {
                status: axum::http::StatusCode::TOO_MANY_REQUESTS,
                message: "rate limit exceeded".into(),
            });
        }
        Ok(())
    }
    pub async fn source_id(&self, owner: Uuid, account: Uuid, source: &SourceRef) -> Result<Uuid> {
        source.validate()?;
        let mut tx = self.tenant(owner).await?;
        sqlx::query_scalar("SELECT id FROM sources WHERE owner_id=$1 AND account_id=$2 AND kind=$3 AND source_id=$4").bind(owner).bind(account).bind(source.kind_str()).bind(&source.id).fetch_optional(&mut *tx).await?.ok_or_else(Error::missing)
    }
    pub async fn upsert_source(
        &self,
        owner: Uuid,
        account: Uuid,
        source: &SourceRef,
        name: &str,
        metadata: Value,
    ) -> Result<Uuid> {
        source.validate()?;
        let mut tx = self.tenant(owner).await?;
        let id=sqlx::query_scalar("INSERT INTO sources(id,owner_id,account_id,kind,source_id,display_name,metadata) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(owner_id,account_id,kind,source_id) DO UPDATE SET display_name=CASE WHEN excluded.display_name='' THEN sources.display_name ELSE excluded.display_name END,metadata=sources.metadata || excluded.metadata RETURNING id").bind(Uuid::new_v4()).bind(owner).bind(account).bind(source.kind_str()).bind(&source.id).bind(name).bind(metadata).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(id)
    }
    pub async fn ingest(&self, owner: Uuid, account: Uuid, m: &Incoming) -> Result<()> {
        self.require_workspace_access(owner).await?;
        m.source.validate()?;
        let mut tx = self.tenant(owner).await?;
        // The upsert acquires the same source row lock for live, replay and deletion.
        let source: Uuid = sqlx::query_scalar("INSERT INTO sources(id,owner_id,account_id,kind,source_id) VALUES($1,$2,$3,$4,$5) ON CONFLICT(owner_id,account_id,kind,source_id) DO UPDATE SET source_id=excluded.source_id RETURNING id")
            .bind(Uuid::new_v4()).bind(owner).bind(account).bind(m.source.kind_str()).bind(&m.source.id).fetch_one(&mut *tx).await?;
        // Echo evidence also reconciles duplicates/tombstones without restoring content.
        if m.from_me && m.delete_id.is_none() && m.timestamp <= Utc::now() + Duration::minutes(5) {
            sqlx::query("UPDATE outbox SET payload='{}',state=CASE WHEN state IN ('queued','dispatching','unknown') THEN 'server_ack' ELSE state END,updated_at=now() WHERE owner_id=$1 AND account_id=$2 AND protocol_id=$3 AND recipient=$4").bind(owner).bind(account).bind(&m.protocol_id).bind(&m.source.id).execute(&mut *tx).await?;
        }
        let expired = m.expires_at <= Utc::now();
        if m.delete_id.is_some() || expired {
            let target = m.delete_id.as_ref().unwrap_or(&m.protocol_id);
            let from_me = if expired && m.delete_id.is_none() {
                m.from_me
            } else {
                m.delete_from_me
            };
            let sender = if expired && m.delete_id.is_none() {
                &m.sender
            } else {
                m.delete_sender.as_deref().unwrap_or("")
            };
            sqlx::query("INSERT INTO deletions(owner_id,account_id,source,protocol_id,from_me,sender) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING").bind(owner).bind(account).bind(source).bind(target).bind(from_me).bind(sender).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM media WHERE owner_id=$1 AND account_id=$2 AND id IN (SELECT media_id FROM messages WHERE owner_id=$1 AND account_id=$2 AND source=$3 AND protocol_id=$4 AND from_me=$5 AND ($6='' OR sender=$6))").bind(owner).bind(account).bind(source).bind(target).bind(from_me).bind(sender).execute(&mut *tx).await?;
            sqlx::query("UPDATE messages SET body='',deleted=true,anchor='{}' WHERE owner_id=$1 AND account_id=$2 AND source=$3 AND protocol_id=$4 AND from_me=$5 AND ($6='' OR sender=$6)").bind(owner).bind(account).bind(source).bind(target).bind(from_me).bind(sender).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(());
        }
        if m.timestamp > Utc::now() + Duration::minutes(5) {
            return Ok(());
        }
        let dead:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM deletions WHERE owner_id=$1 AND account_id=$2 AND source=$3 AND protocol_id=$4 AND from_me=$5 AND (sender='' OR sender=$6))").bind(owner).bind(account).bind(source).bind(&m.protocol_id).bind(m.from_me).bind(&m.sender).fetch_one(&mut *tx).await?;
        if dead {
            tx.commit().await?;
            return Ok(());
        }
        // Duplicates may shorten expiry, but may never refresh content or restore a deletion.
        if let Some(existing) = sqlx::query("UPDATE messages SET expires_at=least(expires_at,$7) WHERE owner_id=$1 AND account_id=$2 AND source=$3 AND protocol_id=$4 AND sender=$5 AND from_me=$6 RETURNING media_id,expires_at")
            .bind(owner).bind(account).bind(source).bind(&m.protocol_id).bind(&m.sender).bind(m.from_me).bind(m.expires_at).fetch_optional(&mut *tx).await? {
            if let Some(mid) = existing.get::<Option<Uuid>,_>("media_id") {
                sqlx::query("UPDATE media SET expires_at=least(expires_at,$3) WHERE owner_id=$1 AND id=$2").bind(owner).bind(mid).bind(existing.get::<DateTime<Utc>,_>("expires_at")).execute(&mut *tx).await?;
            }
            tx.commit().await?;
            return Ok(());
        }
        let id = Uuid::new_v4();
        let media_id = m.media.as_ref().map(|_| Uuid::new_v4());
        // Insert media and message in one transaction; duplicates roll back the unused media row.
        if let Some((a, descriptor, size)) = &m.media {
            sqlx::query("INSERT INTO media(id,owner_id,account_id,kind,mime,filename,size,descriptor,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)").bind(media_id).bind(owner).bind(account).bind(&a.kind).bind(&a.mime).bind(&a.filename).bind(size).bind(self.vault.seal(descriptor)?).bind(m.expires_at).execute(&mut *tx).await?;
        }
        let result=sqlx::query("INSERT INTO messages(id,owner_id,account_id,source,protocol_id,sender,from_me,timestamp,expires_at,body,kind,media_id,server_id,history,anchor) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15) ON CONFLICT(owner_id,account_id,source,sender,protocol_id) DO NOTHING").bind(id).bind(owner).bind(account).bind(source).bind(&m.protocol_id).bind(&m.sender).bind(m.from_me).bind(m.timestamp).bind(m.expires_at).bind(&m.body).bind(&m.kind).bind(media_id).bind(m.server_id).bind(m.history).bind(&m.anchor).execute(&mut *tx).await?;
        if result.rows_affected() == 0 {
            return Ok(());
        }
        tx.commit().await?;
        Ok(())
    }
    pub async fn source_expiration(
        &self,
        owner: Uuid,
        account: Uuid,
        source: Uuid,
        seconds: u32,
        setting_timestamp: i64,
    ) -> Result<()> {
        let mut tx = self.tenant(owner).await?;
        sqlx::query("UPDATE sources SET metadata=metadata || jsonb_build_object('ephemeral_expiration',$4::bigint,'expiry_setting_timestamp',$5::bigint) WHERE owner_id=$1 AND account_id=$2 AND id=$3 AND coalesce((metadata->>'expiry_setting_timestamp')::bigint,-1)<$5").bind(owner).bind(account).bind(source).bind(i64::from(seconds)).bind(setting_timestamp).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn status(
        &self,
        owner: Uuid,
        account: Uuid,
        state: &str,
        status: Value,
    ) -> Result<()> {
        let mut tx = self.tenant(owner).await?;
        sqlx::query(
            "UPDATE accounts SET state=$3,status=$4,updated_at=now() WHERE owner_id=$1 AND id=$2",
        )
        .bind(owner)
        .bind(account)
        .bind(state)
        .bind(status)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn enqueue(
        &self,
        owner: Uuid,
        account: Uuid,
        kind: &str,
        payload: Value,
    ) -> Result<Uuid> {
        self.require_workspace_access(owner).await?;
        let mut tx = self.tenant(owner).await?;
        sqlx::query("SELECT id FROM accounts WHERE owner_id=$1 AND id=$2 AND desired_state='active' FOR UPDATE").bind(owner).bind(account).fetch_optional(&mut *tx).await?.ok_or_else(Error::missing)?;
        if let Some(id) = sqlx::query_scalar("SELECT id FROM jobs WHERE owner_id=$1 AND account_id=$2 AND kind=$3 AND payload=$4 AND state IN ('queued','running') ORDER BY created_at LIMIT 1").bind(owner).bind(account).bind(kind).bind(&payload).fetch_optional(&mut *tx).await? {
            return Ok(id);
        }
        if kind != "reconnect" {
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE owner_id=$1 AND account_id=$2 AND kind<>'reconnect' AND state IN ('queued','running')").bind(owner).bind(account).fetch_one(&mut *tx).await?;
            if n >= self.limits.jobs {
                return Err(Error::limited("account job queue full"));
            }
        }
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO jobs(id,owner_id,account_id,kind,payload) VALUES($1,$2,$3,$4,$5)")
            .bind(id)
            .bind(owner)
            .bind(account)
            .bind(kind)
            .bind(payload)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(id)
    }
    pub async fn media(
        &self,
        owner: Uuid,
        account: Uuid,
        id: Uuid,
    ) -> Result<sqlx::postgres::PgRow> {
        let mut tx = self.tenant(owner).await?;
        sqlx::query("SELECT * FROM media WHERE owner_id=$1 AND account_id=$2 AND id=$3 AND expires_at>now()").bind(owner).bind(account).bind(id).fetch_optional(&mut *tx).await?.ok_or_else(Error::missing)
    }
    pub async fn upload(
        &self,
        owner: Uuid,
        account: Uuid,
        a: &Attachment,
        bytes: &[u8],
    ) -> Result<Uuid> {
        self.require_workspace_access(owner).await?;
        self.check_account(owner, account).await?;
        a.validate(bytes.len())?;
        let mut tx = self.tenant(owner).await?;
        let content = self.vault.seal(bytes)?;
        self.reserve_media(&mut tx, owner, content.len() as i64, None)
            .await?;
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO media(id,owner_id,account_id,kind,mime,filename,size,content) VALUES($1,$2,$3,$4,$5,$6,$7,$8)").bind(id).bind(owner).bind(account).bind(&a.kind).bind(&a.mime).bind(&a.filename).bind(bytes.len() as i64).bind(content).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(id)
    }
    async fn reserve_media(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        owner: Uuid,
        bytes: i64,
        replacing: Option<Uuid>,
    ) -> Result<()> {
        sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
            .bind(owner)
            .fetch_one(&mut **tx)
            .await?;
        let used: i64 = sqlx::query_scalar("SELECT coalesce(sum(octet_length(content)),0)::bigint FROM media WHERE owner_id=$1 AND ($2::uuid IS NULL OR id<>$2)").bind(owner).bind(replacing).fetch_one(&mut **tx).await?;
        if used.saturating_add(bytes) > self.limits.media_bytes {
            return Err(Error::conflict("workspace media quota exceeded"));
        }
        Ok(())
    }
    pub async fn cache_media(
        &self,
        owner: Uuid,
        account: Uuid,
        media: Uuid,
        bytes: &[u8],
    ) -> Result<()> {
        self.require_workspace_access(owner).await?;
        if bytes.is_empty() || bytes.len() > crate::model::MAX_MEDIA {
            return Err(Error::bad("media size limit exceeded"));
        }
        let content = self.vault.seal(bytes)?;
        let mut tx = self.tenant(owner).await?;
        self.reserve_media(&mut tx, owner, content.len() as i64, Some(media))
            .await?;
        let n = sqlx::query("UPDATE media SET content=$4,size=$5 WHERE owner_id=$1 AND account_id=$2 AND id=$3 AND expires_at>now()")
            .bind(owner).bind(account).bind(media).bind(content).bind(bytes.len() as i64).execute(&mut *tx).await?.rows_affected();
        if n != 1 {
            return Err(Error::missing());
        }
        tx.commit().await?;
        Ok(())
    }
    pub async fn job_result(
        &self,
        owner: Uuid,
        id: Uuid,
        state: &str,
        result: Value,
    ) -> Result<()> {
        let mut tx = self.tenant(owner).await?;
        sqlx::query(
            "UPDATE jobs SET state=$3,result=$4,updated_at=now() WHERE owner_id=$1 AND id=$2",
        )
        .bind(owner)
        .bind(id)
        .bind(state)
        .bind(result)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn receipt(
        &self,
        owner: Uuid,
        account: Uuid,
        protocol: &str,
        recipient: &str,
        state: &str,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut tx = self.tenant(owner).await?;
        sqlx::query("UPDATE outbox SET payload='{}',state=CASE WHEN state='read' OR (state='delivered' AND $5='server_ack') THEN state ELSE $5 END,receipt=receipt || jsonb_build_object($5::text,to_jsonb($6::timestamptz)),updated_at=now() WHERE owner_id=$1 AND account_id=$2 AND protocol_id=$3 AND recipient=$4 AND state NOT IN ('failed','cancelled')").bind(owner).bind(account).bind(protocol).bind(recipient).bind(state).bind(at).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn acknowledgement(
        &self,
        owner: Uuid,
        account: Uuid,
        protocol: &str,
        state: &str,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut tx = self.tenant(owner).await?;
        // Server ACK envelopes can omit `from`; operation IDs are unique within this account.
        sqlx::query("UPDATE outbox SET payload='{}',state=CASE WHEN state IN ('read','delivered') THEN state ELSE $4 END,receipt=receipt || jsonb_build_object($4::text,to_jsonb($5::timestamptz)),updated_at=now() WHERE owner_id=$1 AND account_id=$2 AND protocol_id=$3 AND state NOT IN ('failed','cancelled')").bind(owner).bind(account).bind(protocol).bind(state).bind(at).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn retention(&self) -> Result<()> {
        // Worker pool only: requires BYPASSRLS for cross-tenant maintenance.
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO deletions(owner_id,account_id,source,protocol_id,from_me,sender) SELECT owner_id,account_id,source,protocol_id,from_me,sender FROM messages WHERE expires_at<=now() ON CONFLICT DO NOTHING").execute(&mut *tx).await?;
        sqlx::query("UPDATE messages SET media_id=NULL WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM messages WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM media WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM history_chunks WHERE created_at<now()-interval '1 day'")
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE outbox SET state='cancelled',payload='{}',updated_at=now() WHERE state='queued' AND queue_expires_at<=now()").execute(&mut *tx).await?;
        sqlx::query("DELETE FROM jobs WHERE kind<>'reconnect' AND state NOT IN ('queued','running') AND updated_at<now()-interval '7 days'").execute(&mut *tx).await?;
        sqlx::query("UPDATE outbox SET payload='{}' WHERE state<>'queued'")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM rate_buckets WHERE bucket < extract(epoch from now())::bigint / split_part(key,':',1)::bigint - 2").execute(&mut *tx).await?;
        sqlx::query("DELETE FROM oauth_flows WHERE expires_at<now()")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM browser_sessions WHERE expires_at<now()")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
pub fn value(row: &sqlx::postgres::PgRow) -> Value {
    row.get::<Value, _>(0)
}

/// Run with the administrator role while API and worker are stopped. Repeatable
/// after interruption: each batch commits fingerprinting and purging together.
pub async fn backfill_outbox(pool: &PgPool, key: &[u8; 32]) -> anyhow::Result<()> {
    loop {
        let mut tx = pool.begin().await?;
        let rows = sqlx::query("SELECT id,account_id,recipient,payload FROM outbox WHERE request_fingerprint IS NULL AND payload<>'{}' ORDER BY id LIMIT 100 FOR UPDATE").fetch_all(&mut *tx).await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            let payload: Value = row.get("payload");
            let kind = if payload.get("media_id").is_some() {
                "media"
            } else {
                "text"
            };
            let fingerprint = crate::crypto::send_fingerprint(
                key,
                row.get("account_id"),
                &row.get::<String, _>("recipient"),
                kind,
                &payload,
            );
            sqlx::query("UPDATE outbox SET request_fingerprint=$2 WHERE id=$1")
                .bind(row.get::<Uuid, _>("id"))
                .bind(fingerprint)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    sqlx::query("UPDATE outbox SET state='cancelled',payload='{}',updated_at=now() WHERE state='queued' AND (queue_expires_at<=now() OR payload='{}')").execute(pool).await?;
    sqlx::query("UPDATE outbox SET payload='{}' WHERE state<>'queued'")
        .execute(pool)
        .await?;
    Ok(())
}

/// Explicit projections keep future internal columns private by default.
pub fn work_projection(table: &str) -> &'static str {
    if table == "outbox" {
        "jsonb_build_object('id',id,'account_id',account_id,'grant_id',grant_id,'idempotency_key',idempotency_key,'protocol_id',protocol_id,'recipient',recipient,'state',state,'receipt',receipt,'created_at',created_at,'updated_at',updated_at)"
    } else {
        "jsonb_build_object('id',id,'account_id',account_id,'kind',kind,'state',state,'result',result,'created_at',created_at,'updated_at',updated_at)"
    }
}
