use crate::{
    config::Config,
    error::{Error, Result},
    model::*,
    store::{Store, value},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;
#[derive(Clone)]
pub struct Service {
    pub store: Store,
    pub config: Config,
}
impl Service {
    pub async fn call(&self, p: &Principal, tool: &str, a: ToolArgs) -> Result<Value> {
        let write = matches!(tool, "wa_send_text" | "wa_send_media");
        self.store.check_grant(p, write).await?;
        let access = self.store.workspace_access(p.owner).await?;
        if access.expired()
            && !matches!(
                tool,
                "wa_list_accounts"
                    | "wa_get_status"
                    | "wa_get_job"
                    | "wa_get_send_status"
                    | "wa_send_text"
                    | "wa_send_media"
            )
        {
            return Err(Error::trial_expired());
        }
        if tool == "wa_list_accounts" {
            let mut tx = self.store.tenant(p.owner).await?;
            let rows=sqlx::query("SELECT jsonb_build_object('id',id,'expected_phone',expected_phone,'phone',phone,'state',state,'updated_at',updated_at) FROM accounts WHERE owner_id=$1 AND desired_state='active' ORDER BY id").bind(p.owner).fetch_all(&mut *tx).await?;
            let active: i64 = sqlx::query_scalar("SELECT active_account_count()")
                .fetch_one(&mut *tx)
                .await?;
            return Ok(
                json!({"items":rows.iter().map(value).collect::<Vec<_>>(),"capacity_warning":active>=self.config.active_account_limit,"access":access}),
            );
        }
        let account = a.account()?;
        self.store.check_account(p.owner, account).await?;
        match tool {
            "wa_get_status" => {
                let mut tx = self.store.tenant(p.owner).await?;
                let r=sqlx::query("SELECT jsonb_build_object('id',id,'state',state,'phone',phone,'updated_at',updated_at,'sync',status - 'qr' - 'pair_code') FROM accounts WHERE owner_id=$1 AND id=$2").bind(p.owner).bind(account).fetch_one(&mut *tx).await?;
                let mut result = value(&r);
                result["access"] = serde_json::to_value(access).map_err(|_| Error::internal())?;
                Ok(result)
            }
            "wa_list_chats" | "wa_find_contacts" => {
                self.sources(p, account, &a, tool == "wa_find_contacts")
                    .await
            }
            "wa_get_source" => {
                let s = a.source()?;
                let mut tx = self.store.tenant(p.owner).await?;
                let r=sqlx::query("SELECT jsonb_build_object('source',jsonb_build_object('kind',kind,'id',source_id),'display_name',display_name,'metadata',metadata,'history_gap',history_gap) FROM sources WHERE owner_id=$1 AND account_id=$2 AND kind=$3 AND source_id=$4").bind(p.owner).bind(account).bind(s.kind_str()).bind(&s.id).fetch_optional(&mut *tx).await?.ok_or_else(Error::missing)?;
                Ok(value(&r))
            }
            "wa_get_messages" | "wa_search_messages" => {
                self.messages(p, account, &a, tool == "wa_search_messages")
                    .await
            }
            "wa_load_history" | "wa_get_avatar" => {
                let source = a.source()?;
                self.store.source_id(p.owner, account, source).await?;
                let kind = if tool == "wa_load_history" {
                    "history"
                } else {
                    "avatar"
                };
                let id = self
                    .store
                    .enqueue(p.owner, account, kind, json!({"source":source}))
                    .await?;
                Ok(
                    json!({"job_id":id,"state":"queued","history_gap":"Phone or Channel may not provide older history"}),
                )
            }
            "wa_download_media" => {
                let id = a.media_id.ok_or_else(|| Error::bad("media_id required"))?;
                let row = self.store.media(p.owner, account, id).await?;
                if row.get::<Option<Vec<u8>>, _>("content").is_some() {
                    Ok(
                        json!({"media_id":id,"download_path":format!("/api/v1/accounts/{account}/media/{id}/content")}),
                    )
                } else {
                    let job = self
                        .store
                        .enqueue(p.owner, account, "download", json!({"media_id":id}))
                        .await?;
                    Ok(json!({"job_id":job,"state":"queued"}))
                }
            }
            "wa_get_job" | "wa_get_send_status" => {
                let (table, id) = if tool == "wa_get_job" {
                    ("jobs", a.job_id)
                } else {
                    ("outbox", a.operation_id)
                };
                let id = id.ok_or_else(|| Error::bad("job_id or operation_id required"))?;
                let sql = format!(
                    "SELECT {} FROM {table} t WHERE owner_id=$1 AND account_id=$2 AND id=$3",
                    crate::store::work_projection(table)
                );
                let mut tx = self.store.tenant(p.owner).await?;
                let r = sqlx::query(&sql)
                    .bind(p.owner)
                    .bind(account)
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or_else(Error::missing)?;
                Ok(value(&r))
            }
            "wa_send_text" | "wa_send_media" => {
                self.send(p, account, &a, tool == "wa_send_media").await
            }
            _ => Err(Error::bad("unknown tool")),
        }
    }
    async fn sources(
        &self,
        p: &Principal,
        account: Uuid,
        a: &ToolArgs,
        contacts: bool,
    ) -> Result<Value> {
        let after = match &a.cursor {
            Some(s) => {
                let c = self.decode_cursor(s)?;
                if c.account_id != account || c.source.is_some() {
                    return Err(Error::bad("cursor scope mismatch"));
                }
                Some(c.id)
            }
            None => None,
        };
        let mut tx = self.store.tenant(p.owner).await?;
        let rows=sqlx::query("SELECT id,jsonb_build_object('source',jsonb_build_object('kind',kind,'id',source_id),'display_name',display_name,'metadata',metadata,'history_gap',history_gap) AS data FROM sources WHERE owner_id=$1 AND account_id=$2 AND ($3::uuid IS NULL OR id>$3) AND ($4=false OR kind='personal') AND (display_name ILIKE '%' || $5 || '%' OR source_id ILIKE '%' || $5 || '%') ORDER BY id LIMIT $6").bind(p.owner).bind(account).bind(after).bind(contacts).bind(a.query.as_deref().unwrap_or("")).bind(a.limit()+1).fetch_all(&mut *tx).await?;
        let truncated = rows.len() > a.limit() as usize;
        let page = &rows[..rows.len().min(a.limit() as usize)];
        let cursor = if truncated {
            Some(self.encode_cursor(&Cursor {
                account_id: account,
                source: None,
                timestamp: chrono::Utc::now(),
                id: page.last().unwrap().get("id"),
            })?)
        } else {
            None
        };
        Ok(
            json!({"items":page.iter().map(|r|r.get::<Value,_>("data")).collect::<Vec<_>>(),"next_cursor":cursor,"truncated":truncated,"history_gap":"Catalog reflects available account metadata"}),
        )
    }
    async fn messages(
        &self,
        p: &Principal,
        account: Uuid,
        a: &ToolArgs,
        search: bool,
    ) -> Result<Value> {
        let source = match &a.source {
            Some(s) => Some(self.store.source_id(p.owner, account, s).await?),
            None if search => None,
            None => return Err(Error::bad("source required")),
        };
        let cursor = match &a.cursor {
            Some(c) => {
                let c = self.decode_cursor(c)?;
                if c.account_id != account || c.source != source {
                    return Err(Error::bad("cursor scope mismatch"));
                }
                Some(c)
            }
            None => None,
        };
        let query = if search {
            a.query
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Error::bad("query required"))?
        } else {
            ""
        };
        let mut tx = self.store.tenant(p.owner).await?;
        let rows=sqlx::query("SELECT m.id,m.timestamp,jsonb_build_object('id',m.id,'source',jsonb_build_object('kind',s.kind,'id',s.source_id),'protocol_id',m.protocol_id,'sender',m.sender,'from_me',m.from_me,'timestamp',m.timestamp,'expires_at',m.expires_at,'text',m.body,'kind',m.kind,'media_id',m.media_id,'history',m.history) AS data FROM messages m JOIN sources s ON s.owner_id=m.owner_id AND s.account_id=m.account_id AND s.id=m.source WHERE m.owner_id=$1 AND m.account_id=$2 AND ($3::uuid IS NULL OR m.source=$3) AND m.expires_at>now() AND NOT m.deleted AND ($4='' OR m.search @@ websearch_to_tsquery('simple',$4)) AND ($5::timestamptz IS NULL OR (m.timestamp,m.id)<($5,$6)) ORDER BY m.timestamp DESC,m.id DESC LIMIT $7").bind(p.owner).bind(account).bind(source).bind(query).bind(cursor.as_ref().map(|c|c.timestamp)).bind(cursor.as_ref().map(|c|c.id)).bind(a.limit()+1).fetch_all(&mut *tx).await?;
        let truncated = rows.len() > a.limit() as usize;
        let page = &rows[..rows.len().min(a.limit() as usize)];
        let next = if truncated {
            let r = page.last().unwrap();
            Some(self.encode_cursor(&Cursor {
                account_id: account,
                source,
                timestamp: r.get("timestamp"),
                id: r.get("id"),
            })?)
        } else {
            None
        };
        Ok(
            json!({"items":page.iter().map(|r|r.get::<Value,_>("data")).collect::<Vec<_>>(),"next_cursor":next,"truncated":truncated,"history_gap":"Only available history within 90 days; older retrieval is not guaranteed"}),
        )
    }
    async fn send(&self, p: &Principal, account: Uuid, a: &ToolArgs, media: bool) -> Result<Value> {
        let recipient = a.source()?;
        if recipient.kind != SourceKind::Personal {
            return Err(Error::bad("v1 sends support personal chats only"));
        }
        let key = a
            .idempotency_key
            .as_deref()
            .filter(|s| !s.trim().is_empty() && s.len() <= 128)
            .ok_or_else(|| Error::bad("idempotency_key required (1–128 bytes)"))?;
        let payload = if media {
            let id = a.media_id.ok_or_else(|| Error::bad("media_id required"))?;
            let caption = a.caption.clone().unwrap_or_default();
            if caption.len() > 65536 {
                return Err(Error::bad("caption too long"));
            }
            json!({"media_id":id,"caption":caption})
        } else {
            let text = a
                .text
                .as_deref()
                .filter(|s| !s.trim().is_empty() && s.len() <= 65536)
                .ok_or_else(|| Error::bad("text must contain 1–65536 bytes"))?;
            json!({"text":text})
        };
        let fingerprint = crate::crypto::send_fingerprint(
            &self.config.encryption_key,
            account,
            &recipient.id,
            if media { "media" } else { "text" },
            &payload,
        );
        let mut tx = self.store.tenant(p.owner).await?;
        // Account row serializes rate checks and deduplication across all its grants.
        sqlx::query("SELECT id FROM accounts WHERE owner_id=$1 AND id=$2 FOR UPDATE")
            .bind(p.owner)
            .bind(account)
            .fetch_one(&mut *tx)
            .await?;
        if let Some(r)=sqlx::query("SELECT id,state,request_fingerprint FROM outbox WHERE owner_id=$1 AND account_id=$2 AND idempotency_key=$3").bind(p.owner).bind(account).bind(key).fetch_optional(&mut *tx).await? {
            if r.get::<Option<Vec<u8>>,_>("request_fingerprint").as_ref()!=Some(&fingerprint) {
                return Err(Error::conflict("idempotency key already used with different or unrecoverable request"));
            }
            return Ok(json!({"operation_id":r.get::<Uuid,_>("id"),"state":r.get::<String,_>("state")}));
        }
        let access_allowed:bool=sqlx::query_scalar("SELECT (trial_started_at IS NULL OR trial_started_at+interval '168 hours'>clock_timestamp() OR paid_until>clock_timestamp()) IS TRUE FROM workspace_access WHERE owner_id=$1").bind(p.owner).fetch_one(&mut *tx).await?;
        if !access_allowed {
            return Err(Error::trial_expired());
        }
        if media {
            let id = a.media_id.expect("validated media ID");
            let row = sqlx::query("SELECT * FROM media WHERE owner_id=$1 AND account_id=$2 AND id=$3 AND expires_at>now()").bind(p.owner).bind(account).bind(id).fetch_optional(&mut *tx).await?.ok_or_else(Error::missing)?;
            if row.get::<Option<Vec<u8>>, _>("content").is_none() {
                return Err(Error::bad("download attachment before sending"));
            }
            Attachment {
                kind: row.get("kind"),
                mime: row.get("mime"),
                filename: row.get("filename"),
                caption: a.caption.clone().unwrap_or_default(),
            }
            .validate(row.get::<i64, _>("size") as usize)?;
        }
        let allowed:bool=sqlx::query_scalar("SELECT can_send AND revoked_at IS NULL FROM grants WHERE owner_id=$1 AND id=$2 FOR SHARE").bind(p.owner).bind(p.grant).fetch_one(&mut *tx).await?;
        if !allowed || !p.write_scope {
            return Err(Error::denied());
        }
        let counts=sqlx::query("SELECT count(*) FILTER (WHERE created_at>now()-interval '1 hour') AS hour,count(*) AS day FROM outbox WHERE owner_id=$1 AND account_id=$2 AND created_at>now()-interval '1 day'").bind(p.owner).bind(account).fetch_one(&mut *tx).await?;
        if counts.get::<i64, _>("hour") >= self.config.sends_hour
            || counts.get::<i64, _>("day") >= self.config.sends_day
        {
            return Err(Error {
                status: axum::http::StatusCode::TOO_MANY_REQUESTS,
                message: "send limit exceeded".into(),
            });
        }
        let id = Uuid::new_v4();
        let protocol = Uuid::new_v4().simple().to_string().to_uppercase();
        sqlx::query("INSERT INTO outbox(id,owner_id,account_id,grant_id,idempotency_key,protocol_id,recipient,payload,request_fingerprint) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)").bind(id).bind(p.owner).bind(account).bind(p.grant).bind(key).bind(protocol).bind(&recipient.id).bind(payload).bind(fingerprint).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(json!({"operation_id":id,"state":"queued"}))
    }
    fn encode_cursor(&self, c: &Cursor) -> Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(
            self.store
                .vault
                .seal(&serde_json::to_vec(c).map_err(|_| Error::internal())?)?,
        ))
    }
    fn decode_cursor(&self, s: &str) -> Result<Cursor> {
        if s.len() > 2048 {
            return Err(Error::bad("invalid cursor"));
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(s)
            .map_err(|_| Error::bad("invalid cursor"))?;
        serde_json::from_slice(
            &self
                .store
                .vault
                .open(&bytes)
                .map_err(|_| Error::bad("invalid cursor"))?,
        )
        .map_err(|_| Error::bad("invalid cursor"))
    }
}
