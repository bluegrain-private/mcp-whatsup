//! The only module coupled to the pinned WhatsApp SDK.
use crate::{
    model::{Attachment, Incoming, MAX_MEDIA, SourceKind, SourceRef},
    store::Store,
};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use std::{io::Read, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use whatsapp_rust::{
    HistorySyncCaptureHook, InboundDurabilityHook, buffa::Message as ProtoMessage, prelude::*,
};

#[derive(Debug, thiserror::Error)]
#[error("linked account identity differs from the expected phone")]
pub struct AccountMismatch;

#[async_trait]
pub trait WaProvider: Send + Sync {
    async fn send(
        &self,
        to: &SourceRef,
        id: &str,
        payload: &Value,
        media: Option<(Attachment, Vec<u8>)>,
    ) -> Result<()>;
    async fn history(&self, source: &SourceRef, anchor: &Value) -> Result<Value>;
    async fn download(&self, descriptor: &[u8]) -> Result<Vec<u8>>;
    async fn avatar(&self, source: &SourceRef) -> Result<Option<Vec<u8>>>;
    async fn enumerate(&self) -> Result<()>;
    async fn poll_channels(&self) -> Result<()>;
    fn connected(&self) -> bool;
}
#[derive(Clone)]
pub struct Archive {
    pub store: Store,
    pub owner: Uuid,
    pub account: Uuid,
    pub expected_phone: String,
    pub stop: CancellationToken,
}
impl Archive {
    fn check(&self, client: &Client) -> Result<()> {
        ensure!(!self.stop.is_cancelled(), "actor stopped");
        let phone = client.pn().map(|j| format!("+{}", j.user));
        if phone.as_deref() != Some(&self.expected_phone) {
            return Err(AccountMismatch.into());
        }
        Ok(())
    }
    pub async fn source(
        &self,
        client: &Client,
        jid: &Jid,
        alt: Option<&Jid>,
    ) -> Result<Option<SourceRef>> {
        let text = jid.to_string();
        let candidate = if text.ends_with("@g.us") {
            SourceRef {
                kind: SourceKind::Group,
                id: text,
            }
        } else if text.ends_with("@newsletter") {
            SourceRef {
                kind: SourceKind::Channel,
                id: text,
            }
        } else if jid.server.is_pn_family() {
            SourceRef {
                kind: SourceKind::Personal,
                id: format!("+{}", jid.user),
            }
        } else if jid.server.is_lid_family() {
            let pn = if let Some(j) = alt.filter(|j| j.server.is_pn_family()) {
                Some(j.user.to_string())
            } else {
                client
                    .get_lid_pn_entry(jid)
                    .await?
                    .map(|e| e.phone_number.to_string())
            };
            let Some(pn) = pn else {
                return Ok(None);
            };
            SourceRef {
                kind: SourceKind::Personal,
                id: format!("+{pn}"),
            }
        } else {
            return Ok(None);
        };
        candidate
            .validate()
            .map_err(|_| anyhow::anyhow!("invalid source identity"))?;
        Ok(Some(candidate))
    }
    async fn sender(
        &self,
        client: &Client,
        jid: &Jid,
        alt: Option<&Jid>,
        from_me: bool,
    ) -> Result<String> {
        if from_me {
            return Ok(format!(
                "{}@s.whatsapp.net",
                self.expected_phone.trim_start_matches('+')
            ));
        }
        if let Some(source) = self.source(client, jid, alt).await?
            && source.kind == SourceKind::Personal
        {
            return Ok(source.jid());
        }
        Ok(format!("{}@{}", jid.user, jid.server))
    }
    async fn ingest_live(&self, client: &Client, batch: &[InboundMessage]) -> Result<()> {
        self.check(client)?;
        for m in batch {
            let s = &m.info.source;
            let alt = if s.is_from_me {
                s.recipient_alt.as_ref()
            } else {
                s.sender_alt.as_ref()
            };
            let Some(source) = self.source(client, &s.chat, alt).await? else {
                self.gap("unresolved_lid").await?;
                continue;
            };
            if let Some(mut message) = project(
                &m.message,
                source,
                m.info.id.to_string(),
                self.sender(client, &s.sender, s.sender_alt.as_ref(), s.is_from_me)
                    .await?,
                s.is_from_me,
                m.info.timestamp,
                m.ephemeral_expiration,
                false,
            )? {
                message.server_id = m
                    .info
                    .newsletter_server_id
                    .and_then(|n| i64::try_from(n).ok());
                self.store
                    .ingest(self.owner, self.account, &message)
                    .await?;
            }
        }
        Ok(())
    }
    pub async fn gap(&self, reason: &str) -> Result<()> {
        let mut tx = self.store.tenant(self.owner).await?;
        sqlx::query("UPDATE accounts SET status=status || jsonb_build_object('history_gap',$3::text),updated_at=now() WHERE owner_id=$1 AND id=$2").bind(self.owner).bind(self.account).bind(reason).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
    async fn event(&self, event: &Event, client: Arc<Client>) -> Result<()> {
        match event {
            Event::PairingQrCode(q) => {
                self.store.status(self.owner,self.account,"pairing",json!({"qr":hex::encode(self.store.vault.seal(q.code.as_bytes())?),"expires_at":Utc::now().timestamp()+q.timeout.as_secs() as i64})).await?;
            }
            Event::PairingCode(q) => {
                self.store.status(self.owner,self.account,"pairing",json!({"pair_code":hex::encode(self.store.vault.seal(q.code.as_bytes())?),"expires_at":Utc::now().timestamp()+q.timeout.as_secs() as i64})).await?;
            }
            Event::Connected(_) => {
                if self.check(&client).is_err() {
                    self.store
                        .status(
                            self.owner,
                            self.account,
                            "wrong_account",
                            json!({"error":"Paired number differs from expected number"}),
                        )
                        .await?;
                    self.stop.cancel();
                    return Ok(());
                }
                let mut tx = self.store.tenant(self.owner).await?;
                sqlx::query("UPDATE accounts SET phone=expected_phone,state='connected',status='{}',updated_at=now() WHERE owner_id=$1 AND id=$2").bind(self.owner).bind(self.account).execute(&mut *tx).await?;
                tx.commit().await?;
            }
            Event::LoggedOut(_) => {
                self.store
                    .status(self.owner, self.account, "revoked", json!({}))
                    .await?;
                self.stop.cancel();
            }
            Event::Disconnected(_) => {
                self.store
                    .status(self.owner, self.account, "reconnecting", json!({}))
                    .await?;
            }
            Event::PairingQrCodesExhausted(_) => {
                self.store
                    .status(self.owner, self.account, "pairing_expired", json!({}))
                    .await?;
                self.stop.cancel();
            }
            Event::Messages(batch) => {
                self.ingest_live(&client, &batch.messages).await?;
            }
            Event::Receipt(r) => {
                self.check(&client)?;
                if let Some(source) = self.source(&client, &r.source.chat, None).await? {
                    use whatsapp_rust::wacore::types::presence::ReceiptType;
                    let state = match r.r#type {
                        ReceiptType::Read | ReceiptType::Played => Some("read"),
                        ReceiptType::Delivered => Some("delivered"),
                        _ => None,
                    };
                    if let Some(state) = state {
                        for id in &r.message_ids {
                            self.store
                                .receipt(
                                    self.owner,
                                    self.account,
                                    id.as_ref(),
                                    &source.id,
                                    state,
                                    r.timestamp,
                                )
                                .await?;
                        }
                    }
                }
            }
            Event::ServerAck(r) if r.class.as_deref() == Some("message") => {
                self.check(&client)?;
                self.store
                    .acknowledgement(
                        self.owner,
                        self.account,
                        &r.id,
                        if r.error.is_some() {
                            "failed"
                        } else {
                            "server_ack"
                        },
                        r.timestamp.unwrap_or_else(Utc::now),
                    )
                    .await?;
            }
            Event::DeleteMessageForMeUpdate(d) => {
                self.check(&client)?;
                if let Some(source) = self.source(&client, &d.chat_jid, None).await?
                    && let Some(mut m) = project(
                        &wa::Message::default(),
                        source,
                        format!("delete-for-me-{}", d.message_id),
                        String::new(),
                        d.from_me,
                        d.timestamp,
                        None,
                        false,
                    )?
                {
                    m.delete_id = Some(d.message_id.clone());
                    m.delete_from_me = d.from_me;
                    m.delete_sender = match &d.participant_jid {
                        Some(j) => Some(self.sender(&client, j, None, d.from_me).await?),
                        None => None,
                    };
                    self.store.ingest(self.owner, self.account, &m).await?;
                }
            }
            Event::DisappearingModeChanged(d) => {
                self.check(&client)?;
                if let Some(source) = self.source(&client, &d.from, None).await? {
                    let sid = self
                        .store
                        .upsert_source(self.owner, self.account, &source, "", json!({}))
                        .await?;
                    self.store
                        .source_expiration(
                            self.owner,
                            self.account,
                            sid,
                            d.duration,
                            d.setting_timestamp.timestamp(),
                        )
                        .await?;
                }
            }
            Event::ContactUpdate(c) => {
                self.check(&client)?;
                if let Some(source) = self.source(&client, &c.jid, None).await? {
                    self.store
                        .upsert_source(
                            self.owner,
                            self.account,
                            &source,
                            c.action
                                .full_name
                                .as_deref()
                                .or(c.action.first_name.as_deref())
                                .unwrap_or(""),
                            json!({}),
                        )
                        .await?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    async fn history_chunk(&self, client: &Client, compressed: &[u8]) -> Result<()> {
        self.check(client)?;
        ensure!(
            compressed.len() <= 64 * 1024 * 1024,
            "history chunk too large"
        );
        let bytes = compressed.to_vec();
        let history = tokio::task::spawn_blocking(move || -> Result<wa::HistorySync> {
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(bytes.as_slice())
                .take(64 * 1024 * 1024 + 1)
                .read_to_end(&mut out)?;
            ensure!(out.len() <= 64 * 1024 * 1024, "expanded history too large");
            Ok(wa::HistorySync::decode(&mut out.as_slice())?)
        })
        .await??;
        for mapping in &history.phone_number_to_lid_mappings {
            if let (Some(lid), Some(pn)) = (
                mapping.lid_jid.as_ref().and_then(|s| s.parse::<Jid>().ok()),
                mapping.pn_jid.as_ref().and_then(|s| s.parse::<Jid>().ok()),
            ) && lid.server.is_lid_family()
                && pn.server.is_pn_family()
            {
                client
                    .add_lid_pn_mapping(
                        &lid.user,
                        &pn.user,
                        whatsapp_rust::wacore::types::lid_pn::LearningSource::MigrationSyncOld,
                    )
                    .await?;
            }
        }
        for c in &history.inline_contacts {
            if let Some(j) = c
                .pn_jid
                .as_ref()
                .or(c.lid_jid.as_ref())
                .and_then(|s| s.parse::<Jid>().ok())
                && let Some(source) = self.source(client, &j, None).await?
            {
                self.store
                    .upsert_source(
                        self.owner,
                        self.account,
                        &source,
                        c.full_name
                            .as_deref()
                            .or(c.first_name.as_deref())
                            .unwrap_or(""),
                        json!({}),
                    )
                    .await?;
            }
        }
        for c in &history.conversations {
            let Ok(jid) = c.id.parse::<Jid>() else {
                continue;
            };
            let Some(source) = self.source(client, &jid, None).await? else {
                self.gap("unresolved_history_lid").await?;
                continue;
            };
            let sid = self
                .store
                .upsert_source(
                    self.owner,
                    self.account,
                    &source,
                    c.name.as_deref().unwrap_or(""),
                    json!({}),
                )
                .await?;
            if let Some(seconds) = c.ephemeral_expiration {
                self.store
                    .source_expiration(
                        self.owner,
                        self.account,
                        sid,
                        seconds,
                        c.ephemeral_setting_timestamp.unwrap_or(0),
                    )
                    .await?;
            }
            for item in &c.messages {
                if let Some(web) = item.message.as_option() {
                    let Some(message) = web.message.as_option() else {
                        continue;
                    };
                    let key = &web.key;
                    let Some(id) = key.id.as_ref() else {
                        continue;
                    };
                    let Some(timestamp) = web
                        .message_timestamp
                        .and_then(|t| DateTime::from_timestamp(t as i64, 0))
                    else {
                        continue;
                    };
                    let from_me = key.from_me.unwrap_or(false);
                    let sender = key
                        .participant
                        .as_deref()
                        .or(web.participant.as_deref())
                        .unwrap_or(if from_me { &self.expected_phone } else { &c.id });
                    let sender = if from_me {
                        format!(
                            "{}@s.whatsapp.net",
                            self.expected_phone.trim_start_matches('+')
                        )
                    } else if let Ok(jid) = sender.parse::<Jid>() {
                        self.sender(client, &jid, None, false).await?
                    } else {
                        sender.to_owned()
                    };
                    if let Some(m) = project(
                        message,
                        source.clone(),
                        id.clone(),
                        sender,
                        from_me,
                        timestamp,
                        web.ephemeral_duration.or(c.ephemeral_expiration),
                        true,
                    )? {
                        self.store.ingest(self.owner, self.account, &m).await?;
                    }
                }
            }
        }
        Ok(())
    }
}
#[async_trait]
impl InboundDurabilityHook for Archive {
    async fn on_messages(&self, client: Arc<Client>, batch: &[InboundMessage]) -> Result<()> {
        self.ingest_live(&client, batch).await
    }
}
#[async_trait]
impl HistorySyncCaptureHook for Archive {
    async fn on_history_sync(
        &self,
        client: Arc<Client>,
        _: &str,
        _: Option<wa::message::HistorySyncType>,
        compressed: &[u8],
    ) -> Result<()> {
        self.history_chunk(&client, compressed).await
    }
}

pub struct RustProvider {
    pub client: Arc<Client>,
    pub archive: Archive,
}
impl RustProvider {
    pub async fn open(
        path: &Path,
        archive: Archive,
        pair_code: bool,
    ) -> Result<(Self, whatsapp_rust::bot::BotHandle)> {
        std::fs::create_dir_all(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
        let db = path.join("protocol.sqlite");
        let backend =
            SqliteStore::open(db.to_str().ok_or_else(|| anyhow::anyhow!("invalid path"))?).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o600))?;
        }
        let handler = archive.clone();
        let mut builder = Bot::builder()
            .with_backend(backend)
            .with_http_client(
                whatsapp_rust::http::UreqHttpClient::new()
                    .with_max_body_bytes((MAX_MEDIA + 1024) as u64),
            )
            .with_inbound_durability_hook(archive.clone())
            .with_history_sync_capture_hook(archive.clone())
            .with_event_delivery(whatsapp_rust::bot::EventDelivery::Ordered { capacity: 128 })
            .on_event(move |event, client| {
                let a = handler.clone();
                async move {
                    if a.event(&event, client).await.is_err() {
                        tracing::error!(kind = "provider_event", "event persistence failed");
                        let _ = a.gap("event_persistence_failed").await;
                    }
                }
            });
        if pair_code {
            builder = builder.with_pair_code(whatsapp_rust::pair_code::PairCodeOptions {
                phone_number: archive.expected_phone.trim_start_matches('+').into(),
                ..Default::default()
            });
        }
        let bot = builder.build().await?;
        let client = bot.client();
        if client.pn().is_some() {
            archive.check(&client)?;
        }
        let handle = bot.spawn();
        Ok((Self { client, archive }, handle))
    }
    async fn channel_page(
        &self,
        source: &SourceRef,
        before: Option<u64>,
    ) -> Result<Vec<whatsapp_rust::NewsletterMessage>> {
        Ok(self
            .client
            .newsletter()
            .get_messages(source.jid().parse::<Jid>()?, 50, before)
            .await?)
    }
    async fn ingest_channel(
        &self,
        source: &SourceRef,
        page: &[whatsapp_rust::NewsletterMessage],
    ) -> Result<()> {
        for item in page {
            let Some(timestamp) = DateTime::from_timestamp(item.timestamp as i64, 0) else {
                continue;
            };
            let id = item
                .message_id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("server{}", item.server_id));
            if let Some(message) = &item.message {
                if let Some(mut m) = project(
                    message,
                    source.clone(),
                    id,
                    source.id.clone(),
                    item.is_sender,
                    timestamp,
                    None,
                    true,
                )? {
                    m.server_id = i64::try_from(item.server_id).ok();
                    self.archive
                        .store
                        .ingest(self.archive.owner, self.archive.account, &m)
                        .await?;
                }
            } else if format!("{:?}", item.edit).contains("Revoke") {
                let m = Incoming {
                    source: source.clone(),
                    protocol_id: id.clone(),
                    sender: source.id.clone(),
                    from_me: item.is_sender,
                    timestamp,
                    expires_at: timestamp + Duration::days(90),
                    body: String::new(),
                    kind: "deleted".into(),
                    history: true,
                    server_id: None,
                    anchor: json!({}),
                    media: None,
                    delete_id: Some(id),
                    delete_sender: None,
                    delete_from_me: item.is_sender,
                };
                self.archive
                    .store
                    .ingest(self.archive.owner, self.archive.account, &m)
                    .await?;
            }
        }
        Ok(())
    }
}
#[async_trait]
impl WaProvider for RustProvider {
    fn connected(&self) -> bool {
        self.client.is_session_ready()
    }
    async fn send(
        &self,
        to: &SourceRef,
        id: &str,
        payload: &Value,
        media: Option<(Attachment, Vec<u8>)>,
    ) -> Result<()> {
        self.archive.check(&self.client)?;
        self.archive
            .store
            .require_workspace_access(self.archive.owner)
            .await?;
        to.validate()?;
        ensure!(to.kind == SourceKind::Personal, "direct messages only");
        let message = if let Some((a, bytes)) = media {
            a.validate(bytes.len())?;
            let kind = match a.kind.as_str() {
                "image" => whatsapp_rust::download::MediaType::Image,
                "video" => whatsapp_rust::download::MediaType::Video,
                "audio" => whatsapp_rust::download::MediaType::Audio,
                _ => whatsapp_rust::download::MediaType::Document,
            };
            let upload = self.client.upload(bytes, kind, Default::default()).await?;
            self.archive.check(&self.client)?;
            use whatsapp_rust::media::*;
            match a.kind.as_str() {
                "image" => image_message(
                    upload,
                    ImageOptions::default()
                        .with_mimetype(a.mime)
                        .with_caption(a.caption),
                ),
                "video" => video_message(
                    upload,
                    VideoOptions::default()
                        .with_mimetype(a.mime)
                        .with_caption(a.caption),
                ),
                "audio" => audio_message(upload, AudioOptions::default().with_mimetype(a.mime)),
                _ => document_message(
                    upload,
                    DocumentOptions::default()
                        .with_mimetype(a.mime)
                        .with_file_name(a.filename)
                        .with_caption(a.caption),
                ),
            }
        } else {
            let text = payload["text"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing text"))?;
            {
                let mut m = wa::Message::default();
                m.conversation = Some(text.into());
                m
            }
        };
        if let Some(grant) = payload["_grant_id"].as_str() {
            self.archive
                .store
                .check_grant(
                    &crate::model::Principal {
                        owner: self.archive.owner,
                        grant: grant.parse()?,
                        write_scope: true,
                        console: false,
                    },
                    true,
                )
                .await?;
        }
        let jid = to.jid().parse::<Jid>()?;
        let mut options = whatsapp_rust::SendOptions::default().with_message_id(id.try_into()?);
        let mut tx = self.archive.store.tenant(self.archive.owner).await?;
        let expiration:Option<i64>=sqlx::query_scalar("SELECT (metadata->>'ephemeral_expiration')::bigint FROM sources WHERE owner_id=$1 AND account_id=$2 AND kind='personal' AND source_id=$3").bind(self.archive.owner).bind(self.archive.account).bind(&to.id).fetch_optional(&mut *tx).await?.flatten();
        drop(tx);
        if let Some(seconds) = expiration
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
        {
            options = options.with_ephemeral_expiration(seconds);
        }
        // The SDK's send result confirms transport dispatch, not a server ACK.
        // Subscribe first so a fast ACK cannot race waiter registration.
        let (handler, events) = ChannelEventHandler::with_capacity(32);
        let _subscription = self
            .client
            .subscribe(EventInterest::of(&[EventKind::ServerAck]), handler);
        self.archive
            .store
            .require_workspace_access(self.archive.owner)
            .await?;
        let sent_at = Utc::now();
        let sent = self
            .client
            .send(whatsapp_rust::SendRequest::new(&jid, message).with_options(options))
            .await?;
        let _acknowledged = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let event = events.recv().await?;
                if let Event::ServerAck(ack) = &*event
                    && ack.id == id
                    && ack.class.as_deref() == Some("message")
                {
                    ensure!(ack.error.is_none(), "server rejected send");
                    return Ok::<_, anyhow::Error>(ack.timestamp.unwrap_or_else(Utc::now));
                }
            }
        })
        .await??;
        if let Some(mut message) = project(
            &sent.message,
            to.clone(),
            id.into(),
            format!(
                "{}@s.whatsapp.net",
                self.archive.expected_phone.trim_start_matches('+')
            ),
            true,
            sent_at,
            None,
            false,
        )? {
            if let Some(seconds) = expiration.filter(|n| *n > 0) {
                message.expires_at = message.expires_at.min(sent_at + Duration::seconds(seconds));
                if let Some(mid) = payload["media_id"]
                    .as_str()
                    .and_then(|s| s.parse::<Uuid>().ok())
                {
                    let mut tx = self.archive.store.tenant(self.archive.owner).await?;
                    sqlx::query("UPDATE media SET expires_at=least(expires_at,$4) WHERE owner_id=$1 AND account_id=$2 AND id=$3").bind(self.archive.owner).bind(self.archive.account).bind(mid).bind(message.expires_at).execute(&mut *tx).await?;
                    tx.commit().await?;
                }
            }
            if let Some(expiry) = payload
                .get("_expires_at")
                .and_then(|v| serde_json::from_value::<DateTime<Utc>>(v.clone()).ok())
            {
                message.expires_at = message.expires_at.min(expiry);
            }
            self.archive
                .store
                .ingest(self.archive.owner, self.archive.account, &message)
                .await?;
        }
        Ok(())
    }
    async fn history(&self, source: &SourceRef, anchor: &Value) -> Result<Value> {
        self.archive.check(&self.client)?;
        if source.kind == SourceKind::Channel {
            let before = anchor["server_id"].as_u64();
            let page = self.channel_page(source, before).await?;
            self.ingest_channel(source, &page).await?;
            return Ok(
                json!({"state":"completed","received":page.len(),"history_gap":if page.len()<50{Some("Channel returned fewer than 50 messages")}else{None}}),
            );
        }
        let id = anchor["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("no real source-bound history anchor"))?;
        let timestamp = anchor["timestamp_ms"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("missing anchor timestamp"))?;
        let request = self
            .client
            .fetch_message_history(
                &source.jid().parse()?,
                id,
                anchor["from_me"].as_bool().unwrap_or(false),
                timestamp,
                50,
            )
            .await?;
        Ok(
            json!({"state":"requested","request_id":request,"history_gap":"Request sent to phone; response and older history are not guaranteed"}),
        )
    }
    async fn download(&self, descriptor: &[u8]) -> Result<Vec<u8>> {
        self.archive.check(&self.client)?;
        let message = wa::Message::decode(&mut &*descriptor)?;
        let limits = whatsapp_rust::download::DownloadLimits::new(
            (MAX_MEDIA + 1024) as u64,
            MAX_MEDIA as u64,
        );
        let content = if let Some(m) = message.image_message.as_option() {
            self.client.download(m, limits).await?
        } else if let Some(m) = message.video_message.as_option() {
            self.client.download(m, limits).await?
        } else if let Some(m) = message.audio_message.as_option() {
            self.client.download(m, limits).await?
        } else if let Some(m) = message.document_message.as_option() {
            self.client.download(m, limits).await?
        } else {
            anyhow::bail!("unsupported attachment");
        };
        ensure!(content.len() <= MAX_MEDIA, "media too large");
        self.archive.check(&self.client)?;
        Ok(content)
    }
    async fn avatar(&self, source: &SourceRef) -> Result<Option<Vec<u8>>> {
        self.archive.check(&self.client)?;
        let jid = source.jid().parse::<Jid>()?;
        let url = if source.kind == SourceKind::Channel {
            self.client
                .newsletter()
                .get_metadata(&jid)
                .await?
                .picture_url
        } else {
            use whatsapp_rust::{ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType};
            let target = if source.kind == SourceKind::Group {
                ProfilePictureTarget::Group(&jid)
            } else {
                ProfilePictureTarget::Contact(&jid)
            };
            self.client
                .pictures()
                .lookup(ProfilePictureRequest::new(target, ProfilePictureType::Full))
                .await?
                .into_found()
                .map(|p| p.url)
        };
        let Some(url) = url else {
            return Ok(None);
        };
        let parsed = url::Url::parse(&url)?;
        let host = parsed.host_str().unwrap_or("");
        ensure!(
            parsed.scheme() == "https"
                && (host.ends_with(".whatsapp.net") || host.ends_with(".fbcdn.net")),
            "unexpected avatar CDN"
        );
        let response = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()?
            .get(url)
            .send()
            .await?
            .error_for_status()?;
        ensure!(
            response.content_length().unwrap_or(0) <= MAX_MEDIA as u64,
            "avatar too large"
        );
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        use futures_util::StreamExt;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            ensure!(bytes.len() + chunk.len() <= MAX_MEDIA, "avatar too large");
            bytes.extend(chunk);
        }
        Ok(Some(bytes))
    }
    async fn enumerate(&self) -> Result<()> {
        self.archive.check(&self.client)?;
        match self.client.groups().list_participating().await {
            Ok(groups) => {
                for group in groups {
                    self.archive
                        .store
                        .upsert_source(
                            self.archive.owner,
                            self.archive.account,
                            &SourceRef {
                                kind: SourceKind::Group,
                                id: group.id.to_string(),
                            },
                            group.subject.as_deref().unwrap_or(""),
                            json!({"participants":group.participant_count}),
                        )
                        .await?;
                }
            }
            Err(_) => self.archive.gap("group_catalog_unavailable").await?,
        };
        match self.client.newsletter().list_subscribed().await {
            Ok(channels) => {
                for channel in channels {
                    self.archive.store.upsert_source(self.archive.owner,self.archive.account,&SourceRef{kind:SourceKind::Channel,id:channel.jid.to_string()},&channel.name,json!({"followers":channel.subscriber_count,"verification":format!("{:?}",channel.verification)})).await?;
                }
            }
            Err(_) => self.archive.gap("channel_catalog_unavailable").await?,
        };
        Ok(())
    }
    async fn poll_channels(&self) -> Result<()> {
        self.archive.check(&self.client)?;
        let mut tx = self.archive.store.tenant(self.archive.owner).await?;
        let rows=sqlx::query("SELECT id,source_id,checkpoint,metadata FROM sources WHERE owner_id=$1 AND account_id=$2 AND kind='channel'").bind(self.archive.owner).bind(self.archive.account).fetch_all(&mut *tx).await?;
        drop(tx);
        for row in rows {
            let source = SourceRef {
                kind: SourceKind::Channel,
                id: row.get("source_id"),
            };
            let boundary = row.get::<Option<i64>, _>("checkpoint").unwrap_or(0) as u64;
            let metadata: Value = row.get("metadata");
            let mut before = metadata["channel_catchup"]["before"].as_u64();
            let mut newest = metadata["channel_catchup"]["newest"]
                .as_u64()
                .unwrap_or(boundary);
            let mut completed = false;
            for _ in 0..20 {
                let page = self.channel_page(&source, before).await?;
                if page.is_empty() {
                    completed = true;
                    break;
                }
                newest = newest.max(page.iter().map(|m| m.server_id).max().unwrap_or(boundary));
                self.ingest_channel(&source, &page).await?;
                let oldest = page.iter().map(|m| m.server_id).min().unwrap();
                if oldest <= boundary || page.len() < 50 {
                    completed = true;
                    break;
                }
                ensure!(before != Some(oldest), "Channel pagination did not advance");
                before = Some(oldest);
                let mut tx = self.archive.store.tenant(self.archive.owner).await?;
                sqlx::query("UPDATE sources SET metadata=metadata || jsonb_build_object('channel_catchup',$4::jsonb) WHERE owner_id=$1 AND account_id=$2 AND id=$3").bind(self.archive.owner).bind(self.archive.account).bind(row.get::<Uuid,_>("id")).bind(json!({"before":oldest,"newest":newest,"boundary":boundary})).execute(&mut *tx).await?;
                tx.commit().await?;
            }
            if completed {
                let mut tx = self.archive.store.tenant(self.archive.owner).await?;
                sqlx::query("UPDATE sources SET checkpoint=$4,metadata=metadata-'channel_catchup' WHERE owner_id=$1 AND account_id=$2 AND id=$3").bind(self.archive.owner).bind(self.archive.account).bind(row.get::<Uuid,_>("id")).bind(i64::try_from(newest)?).execute(&mut *tx).await?;
                tx.commit().await?;
            } else {
                self.archive
                    .gap("channel_catchup_batch_limit_replay_required")
                    .await?;
            }
        }
        Ok(())
    }
}

// Keep the protocol envelope explicit at this adapter boundary.
#[allow(clippy::too_many_arguments)]
pub fn project(
    message: &wa::Message,
    source: SourceRef,
    id: String,
    sender: String,
    from_me: bool,
    timestamp: DateTime<Utc>,
    ephemeral: Option<u32>,
    history: bool,
) -> Result<Option<Incoming>> {
    // Never unwrap a view-once carrier into retained content.
    if message.view_once_message.is_set()
        || message.view_once_message_v2.is_set()
        || message.view_once_message_v2_extension.is_set()
    {
        return Ok(None);
    }
    let inner = if let Some(e) = message.ephemeral_message.as_option() {
        e.message.as_option().unwrap_or(message)
    } else {
        message
    };
    if inner.view_once_message.is_set()
        || inner.view_once_message_v2.is_set()
        || inner.view_once_message_v2_extension.is_set()
    {
        return Ok(None);
    }
    let mut m = Incoming {
        source,
        protocol_id: id.clone(),
        sender,
        from_me,
        timestamp,
        expires_at: timestamp + Duration::days(90),
        body: inner
            .conversation
            .clone()
            .or_else(|| {
                inner
                    .extended_text_message
                    .as_option()
                    .and_then(|t| t.text.clone())
            })
            .unwrap_or_default(),
        kind: "text".into(),
        history,
        server_id: None,
        anchor: json!({"id":id,"from_me":from_me,"timestamp_ms":timestamp.timestamp_millis()}),
        media: None,
        delete_id: None,
        delete_sender: None,
        delete_from_me: from_me,
    };
    if let Some(seconds) = ephemeral.filter(|n| *n > 0) {
        m.expires_at = m
            .expires_at
            .min(timestamp + Duration::seconds(i64::from(seconds)));
    }
    if let Some(p) = inner.protocol_message.as_option() {
        if p.r#type
            .is_some_and(|t| t == wa::message::protocol_message::Type::REVOKE)
        {
            m.delete_id = p.key.as_option().and_then(|k| k.id.clone());
            m.delete_from_me = p.key.from_me.unwrap_or(from_me);
            if m.source.kind == SourceKind::Group {
                m.delete_sender = p.key.participant.clone().or_else(|| Some(m.sender.clone()));
            }
        } else {
            return Ok(None);
        }
    }
    // Field differences among the protocol's attachment types keep extraction explicit.
    if let Some(a) = inner.image_message.as_option() {
        if a.view_once.unwrap_or(false) {
            return Ok(None);
        }
        m.body = a.caption.clone().unwrap_or_default();
        m.kind = "image".into();
        if a.file_length.unwrap_or(0) <= MAX_MEDIA as u64 {
            m.media = Some((
                Attachment {
                    kind: m.kind.clone(),
                    mime: a.mimetype.clone().unwrap_or("image/jpeg".into()),
                    filename: String::new(),
                    caption: String::new(),
                },
                inner.encode_to_vec(),
                a.file_length.unwrap_or(0) as i64,
            ));
        }
        if let Some(c) = a
            .context_info
            .as_option()
            .and_then(|c| c.expiration)
            .filter(|n| *n > 0)
        {
            m.expires_at = m.expires_at.min(timestamp + Duration::seconds(c as i64));
        }
    }
    if let Some(a) = inner.video_message.as_option() {
        if a.view_once.unwrap_or(false) {
            return Ok(None);
        }
        m.body = a.caption.clone().unwrap_or_default();
        m.kind = "video".into();
        if a.file_length.unwrap_or(0) <= MAX_MEDIA as u64 {
            m.media = Some((
                Attachment {
                    kind: m.kind.clone(),
                    mime: a.mimetype.clone().unwrap_or("video/mp4".into()),
                    filename: String::new(),
                    caption: String::new(),
                },
                inner.encode_to_vec(),
                a.file_length.unwrap_or(0) as i64,
            ));
        }
    }
    if let Some(a) = inner.audio_message.as_option() {
        if a.view_once.unwrap_or(false) {
            return Ok(None);
        }
        m.kind = "audio".into();
        if a.file_length.unwrap_or(0) <= MAX_MEDIA as u64 {
            m.media = Some((
                Attachment {
                    kind: m.kind.clone(),
                    mime: a.mimetype.clone().unwrap_or("audio/ogg".into()),
                    filename: String::new(),
                    caption: String::new(),
                },
                inner.encode_to_vec(),
                a.file_length.unwrap_or(0) as i64,
            ));
        }
    }
    if let Some(a) = inner.document_message.as_option() {
        m.body = a.caption.clone().unwrap_or_default();
        m.kind = "document".into();
        if a.file_length.unwrap_or(0) <= MAX_MEDIA as u64 {
            m.media = Some((
                Attachment {
                    kind: m.kind.clone(),
                    mime: a
                        .mimetype
                        .clone()
                        .unwrap_or("application/octet-stream".into()),
                    filename: a.file_name.clone().unwrap_or("attachment".into()),
                    caption: String::new(),
                },
                inner.encode_to_vec(),
                a.file_length.unwrap_or(0) as i64,
            ));
        }
    }
    if let Some(exp) = inner
        .extended_text_message
        .as_option()
        .and_then(|m| m.context_info.as_option())
        .and_then(|c| c.expiration)
        .filter(|n| *n > 0)
    {
        m.expires_at = m.expires_at.min(timestamp + Duration::seconds(exp as i64));
    }
    let context = inner
        .extended_text_message
        .as_option()
        .and_then(|a| a.context_info.as_option())
        .or_else(|| {
            inner
                .image_message
                .as_option()
                .and_then(|a| a.context_info.as_option())
        })
        .or_else(|| {
            inner
                .video_message
                .as_option()
                .and_then(|a| a.context_info.as_option())
        })
        .or_else(|| {
            inner
                .audio_message
                .as_option()
                .and_then(|a| a.context_info.as_option())
        })
        .or_else(|| {
            inner
                .document_message
                .as_option()
                .and_then(|a| a.context_info.as_option())
        });
    if let Some(seconds) = context.and_then(|c| c.expiration).filter(|n| *n > 0) {
        m.expires_at = m
            .expires_at
            .min(timestamp + Duration::seconds(seconds as i64));
    }
    Ok(Some(m))
}
