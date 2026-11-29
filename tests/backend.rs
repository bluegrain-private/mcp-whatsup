//! Run against a disposable PostgreSQL database with TEST_DATABASE_URL.
use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;
use uuid::Uuid;
use whatsup::{
    config::Config, crypto::digest, model::*, provider::WaProvider, service::Service, store::Store,
    worker::dispatch_one,
};

struct Fixture {
    admin: Store,
    service: Service,
    alice: Principal,
    bob: Principal,
    account: Uuid,
    other: Uuid,
}
async fn fixture() -> Fixture {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must name a disposable database");
    let admin = Store::connect(&url, &[7; 32]).await.unwrap();
    sqlx::migrate::Migrator::new(std::path::Path::new("migrations"))
        .await
        .unwrap()
        .run(&admin.pool)
        .await
        .unwrap();
    sqlx::raw_sql("DO $$ BEGIN IF NOT EXISTS(SELECT 1 FROM pg_roles WHERE rolname='whatsup_test_api') THEN CREATE ROLE whatsup_test_api LOGIN PASSWORD 'local-test-only' NOSUPERUSER NOBYPASSRLS; END IF; END $$; GRANT USAGE ON SCHEMA public TO whatsup_test_api; GRANT SELECT,INSERT,UPDATE,DELETE ON ALL TABLES IN SCHEMA public TO whatsup_test_api; GRANT EXECUTE ON FUNCTION active_account_count(),session_owner(text),key_principal(text) TO whatsup_test_api; REVOKE INSERT,UPDATE,DELETE ON workspace_access FROM whatsup_test_api;").execute(&admin.pool).await.unwrap();
    let mut u = url::Url::parse(&url).unwrap();
    u.set_username("whatsup_test_api").unwrap();
    u.set_password(Some("local-test-only")).unwrap();
    let app = Store::connect(u.as_str(), &[7; 32]).await.unwrap();
    let config = Config {
        database_url: url,
        public_url: "http://localhost:8080".into(),
        issuer: "http://localhost:9999/realms/test".into(),
        client_id: "console".into(),
        client_secret: "test".into(),
        encryption_key: [7; 32],
        data_dir: std::env::temp_dir().join("whatsup-tests"),
        bind: "127.0.0.1:0".into(),
        requests_per_minute: 600,
        sends_hour: 20,
        sends_day: 100,
        active_account_limit: 20,
        admission_per_minute: 1200,
        auth_concurrency: 32,
        sse_per_grant: 2,
    };
    let alice = user(&admin).await;
    let bob = user(&admin).await;
    let account = create_account(&admin, alice.owner).await;
    let other = create_account(&admin, bob.owner).await;
    Fixture {
        admin,
        service: Service { store: app, config },
        alice,
        bob,
        account,
        other,
    }
}
async fn user(s: &Store) -> Principal {
    let owner = s.user(&Uuid::new_v4().to_string()).await.unwrap();
    let grant = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO grants(id,owner_id,client_id,label,can_send) VALUES($1,$2,$3,'test',false)",
    )
    .bind(grant)
    .bind(owner)
    .bind(grant.to_string())
    .execute(&s.pool)
    .await
    .unwrap();
    Principal {
        owner,
        grant,
        write_scope: true,
        console: false,
    }
}
async fn create_account(s: &Store, owner: Uuid) -> Uuid {
    let a = Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(id,owner_id,expected_phone) VALUES($1,$2,'+18095550123')")
        .bind(a)
        .bind(owner)
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET state='connected',phone=expected_phone WHERE id=$1")
        .bind(a)
        .execute(&s.pool)
        .await
        .unwrap();
    a
}
fn source() -> SourceRef {
    SourceRef {
        kind: SourceKind::Personal,
        id: "+18095550456".into(),
    }
}
fn args(a: Uuid) -> ToolArgs {
    ToolArgs {
        account_id: Some(a),
        source: Some(source()),
        ..Default::default()
    }
}
fn incoming(id: &str) -> Incoming {
    let now = Utc::now();
    Incoming {
        source: source(),
        protocol_id: id.into(),
        sender: "18095550456@s.whatsapp.net".into(),
        from_me: false,
        timestamp: now,
        expires_at: now + Duration::days(90),
        body: "needle invoice".into(),
        kind: "text".into(),
        history: false,
        server_id: None,
        anchor: json!({"id":id,"from_me":false,"timestamp_ms":now.timestamp_millis()}),
        media: None,
        delete_id: None,
        delete_sender: None,
        delete_from_me: false,
    }
}
async fn enable(f: &Fixture) {
    sqlx::query("UPDATE grants SET can_send=true WHERE id=$1")
        .bind(f.alice.grant)
        .execute(&f.admin.pool)
        .await
        .unwrap();
}
struct Mock {
    calls: Arc<AtomicUsize>,
    uncertain: bool,
}
#[async_trait]
impl WaProvider for Mock {
    fn connected(&self) -> bool {
        true
    }
    async fn send(
        &self,
        _: &SourceRef,
        _: &str,
        _: &Value,
        _: Option<(Attachment, Vec<u8>)>,
    ) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.uncertain {
            anyhow::bail!("crash after network dispatch")
        }
        Ok(())
    }
    async fn history(&self, _: &SourceRef, _: &Value) -> anyhow::Result<Value> {
        Ok(json!({}))
    }
    async fn download(&self, _: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(vec![])
    }
    async fn avatar(&self, _: &SourceRef) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    async fn enumerate(&self) -> anyhow::Result<()> {
        Ok(())
    }
    async fn poll_channels(&self) -> anyhow::Result<()> {
        Ok(())
    }
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn billing_management_requires_a_browser_session() {
    let f = fixture().await;
    let token = format!("wu_{}", whatsup::crypto::secret());
    sqlx::query("UPDATE grants SET key_hash=$2 WHERE id=$1")
        .bind(f.alice.grant)
        .bind(digest(&token))
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let app = whatsup::api::router(f.service);
    for path in ["/api/v1/billing/checkout", "/api/v1/billing/portal"] {
        for authenticated in [false, true] {
            let mut request = Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json");
            if authenticated {
                request = request.header("authorization", format!("Bearer {token}"));
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::from("{\"quantity\":1}")).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                if authenticated {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::UNAUTHORIZED
                }
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn tenant_isolation_for_every_identifier_and_database_policy() {
    let f = fixture().await;
    f.admin
        .ingest(f.alice.owner, f.account, &incoming("id"))
        .await
        .unwrap();
    let media = f
        .admin
        .upload(
            f.alice.owner,
            f.account,
            &Attachment {
                kind: "document".into(),
                mime: "application/pdf".into(),
                filename: "invoice.pdf".into(),
                caption: "".into(),
            },
            b"pdf",
        )
        .await
        .unwrap();
    let job = f
        .admin
        .enqueue(
            f.alice.owner,
            f.account,
            "history",
            json!({"source":source()}),
        )
        .await
        .unwrap();
    for name in [
        "wa_get_status",
        "wa_list_chats",
        "wa_find_contacts",
        "wa_get_source",
        "wa_get_messages",
        "wa_search_messages",
        "wa_get_job",
        "wa_download_media",
        "wa_get_send_status",
    ] {
        let mut a = args(f.account);
        a.media_id = Some(media);
        a.job_id = Some(job);
        a.operation_id = Some(Uuid::new_v4());
        a.query = Some("needle".into());
        assert_eq!(
            f.service.call(&f.bob, name, a).await.unwrap_err().status,
            StatusCode::NOT_FOUND,
            "{name}"
        );
    }
    let mut tx = f.service.store.tenant(f.bob.owner).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE account_id=$1")
        .bind(f.account)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(n, 0);
    assert!(
        f.service
            .store
            .media(f.bob.owner, f.other, media)
            .await
            .is_err()
    );
    let own = f
        .service
        .call(&f.alice, "wa_get_messages", args(f.account))
        .await
        .unwrap();
    assert_eq!(own["items"].as_array().unwrap().len(), 1);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn duplicate_ingestion_search_pagination_expiry_and_deletion() {
    let f = fixture().await;
    let m = incoming("dup");
    for _ in 0..2 {
        f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    }
    for id in ["2", "3", "4"] {
        f.admin
            .ingest(f.alice.owner, f.account, &incoming(id))
            .await
            .unwrap();
    }
    let mut a = args(f.account);
    a.limit = Some(2);
    a.query = Some("needle".into());
    let first = f
        .service
        .call(&f.alice, "wa_search_messages", a.clone())
        .await
        .unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    a.cursor = first["next_cursor"].as_str().map(str::to_owned);
    let second = f
        .service
        .call(&f.alice, "wa_search_messages", a.clone())
        .await
        .unwrap();
    assert_ne!(first["items"][0]["id"], second["items"][0]["id"]);
    a.account_id = Some(f.other);
    assert!(
        f.service
            .call(&f.bob, "wa_search_messages", a)
            .await
            .is_err()
    );
    let mut deletion = incoming("revoke");
    deletion.delete_id = Some("dup".into());
    f.admin
        .ingest(f.alice.owner, f.account, &deletion)
        .await
        .unwrap();
    f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    let page = f
        .service
        .call(&f.alice, "wa_get_messages", args(f.account))
        .await
        .unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 3);
    sqlx::query("UPDATE messages SET expires_at=now()-interval '1 second' WHERE owner_id=$1")
        .bind(f.alice.owner)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(
        f.service
            .call(&f.alice, "wa_get_messages", args(f.account))
            .await
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    f.admin.retention().await.unwrap();
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn read_only_scope_and_revocation_are_checked_each_call() {
    let f = fixture().await;
    let mut a = args(f.account);
    a.text = Some("hello".into());
    a.idempotency_key = Some("key".into());
    assert_eq!(
        f.service
            .call(&f.alice, "wa_send_text", a.clone())
            .await
            .unwrap_err()
            .status,
        StatusCode::FORBIDDEN
    );
    enable(&f).await;
    let mut readonly = f.alice.clone();
    readonly.write_scope = false;
    assert!(
        f.service
            .call(&readonly, "wa_send_text", a.clone())
            .await
            .is_err()
    );
    let sent = f
        .service
        .call(&f.alice, "wa_send_text", a.clone())
        .await
        .unwrap();
    let repeated = f
        .service
        .call(&f.alice, "wa_send_text", a.clone())
        .await
        .unwrap();
    assert_eq!(sent["operation_id"], repeated["operation_id"]);
    a.text = Some("different".into());
    assert!(f.service.call(&f.alice, "wa_send_text", a).await.is_err());
    sqlx::query("UPDATE grants SET revoked_at=now() WHERE id=$1")
        .bind(f.alice.grant)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    assert!(
        f.service
            .call(&f.alice, "wa_list_accounts", ToolArgs::default())
            .await
            .is_err()
    );
    let mock = Mock {
        calls: Arc::new(AtomicUsize::new(0)),
        uncertain: false,
    };
    dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
        .await
        .unwrap();
    assert_eq!(mock.calls.load(Ordering::SeqCst), 0);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn uncertain_send_is_never_dispatched_again_and_late_receipt_reconciles() {
    let f = fixture().await;
    enable(&f).await;
    let mut a = args(f.account);
    a.text = Some("hello".into());
    a.idempotency_key = Some("uncertain".into());
    let op = f.service.call(&f.alice, "wa_send_text", a).await.unwrap();
    let id: Uuid = serde_json::from_value(op["operation_id"].clone()).unwrap();
    let mock = Mock {
        calls: Arc::new(AtomicUsize::new(0)),
        uncertain: true,
    };
    for _ in 0..2 {
        dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
            .await
            .unwrap();
    }
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    let row = sqlx::query("SELECT state,protocol_id FROM outbox WHERE id=$1")
        .bind(id)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("state"), "unknown");
    f.admin
        .receipt(
            f.alice.owner,
            f.account,
            &row.get::<String, _>("protocol_id"),
            &source().id,
            "read",
            Utc::now(),
        )
        .await
        .unwrap();
    f.admin
        .receipt(
            f.alice.owner,
            f.account,
            &row.get::<String, _>("protocol_id"),
            &source().id,
            "server_ack",
            Utc::now(),
        )
        .await
        .unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM outbox WHERE id=$1")
        .bind(id)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(state, "read");
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn durable_media_rest_auth_and_mcp_transport() {
    let f = fixture().await;
    let media = f
        .admin
        .upload(
            f.alice.owner,
            f.account,
            &Attachment {
                kind: "document".into(),
                mime: "application/pdf".into(),
                filename: "file.pdf".into(),
                caption: "".into(),
            },
            b"private bytes",
        )
        .await
        .unwrap();
    let reopened = Store::connect(&f.service.config.database_url, &[7; 32])
        .await
        .unwrap();
    let row = reopened
        .media(f.alice.owner, f.account, media)
        .await
        .unwrap();
    let ciphertext = row.get::<Vec<u8>, _>("content");
    assert_ne!(ciphertext, b"private bytes");
    assert_eq!(reopened.vault.open(&ciphertext).unwrap(), b"private bytes");
    let token = format!("wu_{}", whatsup::crypto::secret());
    sqlx::query("UPDATE grants SET key_hash=$2 WHERE id=$1")
        .bind(f.alice.grant)
        .bind(digest(&token))
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let app = whatsup::api::router(f.service.clone());
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp")
                .method("POST")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let request = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"whatsup-test","version":"1"}}});
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp")
                .method("POST")
                .header("host", "localhost:8080")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let request = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"wa_list_accounts","arguments":{}}});
    let r = app
        .oneshot(
            Request::builder()
                .uri("/mcp")
                .method("POST")
                .header("host", "localhost:8080")
                .header("authorization", format!("Bearer {token}"))
                .header("mcp-protocol-version", "2025-11-25")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(r.into_body(), 100000).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains(&f.account.to_string()), "{body}");
    assert!(!body.contains(&f.other.to_string()));
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn oauth_connections_are_bound_to_sessions_after_revocation() {
    let f = fixture().await;
    let auth = whatsup::auth::Auth::new(f.service.clone());
    let old = auth
        .grant(f.alice.owner, "same-client", "old-session", false, true)
        .await
        .unwrap();
    sqlx::query("UPDATE grants SET revoked_at=now() WHERE id=$1")
        .bind(old.grant)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    assert!(
        auth.grant(f.alice.owner, "same-client", "old-session", false, true)
            .await
            .is_err()
    );
    let fresh = auth
        .grant(f.alice.owner, "same-client", "new-session", false, true)
        .await
        .unwrap();
    assert_ne!(fresh.grant, old.grant);
    assert!(f.service.store.check_grant(&fresh, false).await.is_ok());
    assert!(f.service.store.check_grant(&fresh, true).await.is_err());
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn group_sender_collision_and_targeted_deletion_remain_separate() {
    let f = fixture().await;
    let mut one = incoming("shared-id");
    one.source = SourceRef {
        kind: SourceKind::Group,
        id: "120345@g.us".into(),
    };
    one.sender = "18095550111@s.whatsapp.net".into();
    let mut two = one.clone();
    two.sender = "18095550222@s.whatsapp.net".into();
    f.admin
        .ingest(f.alice.owner, f.account, &one)
        .await
        .unwrap();
    f.admin
        .ingest(f.alice.owner, f.account, &two)
        .await
        .unwrap();
    let mut deletion = one.clone();
    deletion.protocol_id = "revoke".into();
    deletion.delete_id = Some("shared-id".into());
    deletion.delete_sender = Some(one.sender.clone());
    f.admin
        .ingest(f.alice.owner, f.account, &deletion)
        .await
        .unwrap();
    f.admin
        .ingest(f.alice.owner, f.account, &one)
        .await
        .unwrap();
    let mut a = args(f.account);
    a.source = Some(one.source);
    let result = f
        .service
        .call(&f.alice, "wa_get_messages", a)
        .await
        .unwrap();
    assert_eq!(result["items"].as_array().unwrap().len(), 1);
    assert_eq!(result["items"][0]["sender"], two.sender);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn expired_media_intent_fails_before_network_dispatch() {
    let f = fixture().await;
    enable(&f).await;
    let media = f
        .admin
        .upload(
            f.alice.owner,
            f.account,
            &Attachment {
                kind: "document".into(),
                mime: "application/pdf".into(),
                filename: "file.pdf".into(),
                caption: "".into(),
            },
            b"pdf",
        )
        .await
        .unwrap();
    let mut a = args(f.account);
    a.media_id = Some(media);
    a.idempotency_key = Some("expired-media".into());
    let op = f.service.call(&f.alice, "wa_send_media", a).await.unwrap();
    sqlx::query("UPDATE media SET expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(media)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let mock = Mock {
        calls: Arc::new(AtomicUsize::new(0)),
        uncertain: false,
    };
    dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
        .await
        .unwrap();
    assert_eq!(mock.calls.load(Ordering::SeqCst), 0);
    let id: Uuid = serde_json::from_value(op["operation_id"].clone()).unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM outbox WHERE id=$1")
        .bind(id)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(state, "failed");
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn concurrent_send_intents_share_the_number_limit() {
    let mut f = fixture().await;
    enable(&f).await;
    f.service.config.sends_hour = 1;
    let mut one = args(f.account);
    one.text = Some("one".into());
    one.idempotency_key = Some("one".into());
    let mut two = one.clone();
    two.text = Some("two".into());
    two.idempotency_key = Some("two".into());
    let (a, b) = tokio::join!(
        f.service.call(&f.alice, "wa_send_text", one),
        f.service.call(&f.alice, "wa_send_text", two)
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(
        a.err().or_else(|| b.err()).unwrap().status,
        StatusCode::TOO_MANY_REQUESTS
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn advisory_ownership_is_exclusive_and_recovers_on_connection_loss() {
    let f = fixture().await;
    let mut one = f.admin.pool.acquire().await.unwrap();
    let mut two = f.admin.pool.acquire().await.unwrap();
    let key = Uuid::new_v4().to_string();
    let first: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
        .bind(&key)
        .fetch_one(&mut *one)
        .await
        .unwrap();
    let second: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
        .bind(&key)
        .fetch_one(&mut *two)
        .await
        .unwrap();
    assert!(first);
    assert!(!second);
    one.close().await.unwrap();
    // Closing a client socket does not synchronously acknowledge backend exit.
    // Observe the server releasing ownership, as the supervisor does on retries.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let recovered: bool =
                sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
                    .bind(&key)
                    .fetch_one(&mut *two)
                    .await
                    .unwrap();
            if recovered {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    two.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn older_sync_settings_cannot_replace_a_newer_expiry_setting() {
    let f = fixture().await;
    let sid = f
        .admin
        .upsert_source(f.alice.owner, f.account, &source(), "Contact", json!({}))
        .await
        .unwrap();
    f.admin
        .source_expiration(f.alice.owner, f.account, sid, 60, 200)
        .await
        .unwrap();
    f.admin
        .source_expiration(f.alice.owner, f.account, sid, 86400, 100)
        .await
        .unwrap();
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM sources WHERE id=$1")
        .bind(sid)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(metadata["ephemeral_expiration"], 60);
    f.admin
        .source_expiration(f.alice.owner, f.account, sid, 0, 300)
        .await
        .unwrap();
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM sources WHERE id=$1")
        .bind(sid)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(metadata["ephemeral_expiration"], 0);
}

async fn wait_for(mut check: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while !check().await {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("condition must become true");
}
fn attachment() -> Attachment {
    Attachment {
        kind: "image".into(),
        mime: "image/png".into(),
        filename: String::new(),
        caption: String::new(),
    }
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn source_lock_serializes_deletion_and_attachment_replay_in_both_orders() {
    let f = fixture().await;
    let sid = f
        .admin
        .upsert_source(f.alice.owner, f.account, &source(), "", json!({}))
        .await
        .unwrap();
    for deletion_first in [false, true] {
        let mut message = incoming(if deletion_first {
            "delete-first"
        } else {
            "ingest-first"
        });
        message.media = Some((attachment(), b"encrypted descriptor".to_vec(), 8));
        let mut deletion = message.clone();
        deletion.delete_id = Some(message.protocol_id.clone());
        let (first, second) = if deletion_first {
            (deletion, message)
        } else {
            (message, deletion)
        };
        let mut blocker = f.admin.pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM sources WHERE id=$1 FOR UPDATE")
            .bind(sid)
            .execute(&mut *blocker)
            .await
            .unwrap();
        let s = f.service.store.clone();
        let owner = f.alice.owner;
        let account = f.account;
        let a = tokio::spawn(async move { s.ingest(owner, account, &first).await.unwrap() });
        wait_for(async || {
            let n:i64=sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE 'INSERT INTO sources%'").fetch_one(&f.admin.pool).await.unwrap(); n>=1
        }).await;
        let s = f.service.store.clone();
        let b = tokio::spawn(async move { s.ingest(owner, account, &second).await.unwrap() });
        wait_for(async || {
            let n:i64=sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE 'INSERT INTO sources%'").fetch_one(&f.admin.pool).await.unwrap(); n>=2
        }).await;
        blocker.commit().await.unwrap();
        a.await.unwrap();
        b.await.unwrap();
        let live: i64 =
            sqlx::query_scalar("SELECT count(*) FROM messages WHERE account_id=$1 AND NOT deleted")
                .bind(account)
                .fetch_one(&f.admin.pool)
                .await
                .unwrap();
        assert_eq!(live, 0);
        let media: i64 = sqlx::query_scalar("SELECT count(*) FROM media WHERE account_id=$1")
            .bind(account)
            .fetch_one(&f.admin.pool)
            .await
            .unwrap();
        assert_eq!(media, 0);
    }
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn duplicate_expiry_only_shortens_and_expired_replay_stays_dead_after_retention() {
    let f = fixture().await;
    let mut m = incoming("expiry");
    m.media = Some((attachment(), b"descriptor".to_vec(), 3));
    f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    let initial = m.expires_at;
    m.expires_at = Utc::now() + Duration::hours(1);
    f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    let shortened = m.expires_at;
    m.expires_at = initial;
    f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    let row=sqlx::query("SELECT m.expires_at,e.expires_at media_expiry FROM messages m JOIN media e ON e.id=m.media_id WHERE m.account_id=$1").bind(f.account).fetch_one(&f.admin.pool).await.unwrap();
    assert!(
        (row.get::<chrono::DateTime<Utc>, _>("expires_at") - shortened)
            .num_milliseconds()
            .abs()
            < 1
    );
    assert_eq!(
        row.get::<chrono::DateTime<Utc>, _>("expires_at"),
        row.get::<chrono::DateTime<Utc>, _>("media_expiry")
    );
    m.expires_at = Utc::now() - Duration::seconds(1);
    f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    f.admin.retention().await.unwrap();
    m.expires_at = initial;
    f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM messages WHERE account_id=$1 AND NOT deleted")
            .bind(f.account)
            .fetch_one(&f.admin.pool)
            .await
            .unwrap();
    assert_eq!(n, 0);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn purged_send_retries_survive_media_removal_and_expired_intents_never_dispatch() {
    let f = fixture().await;
    enable(&f).await;
    let mid = f
        .admin
        .upload(f.alice.owner, f.account, &attachment(), b"image")
        .await
        .unwrap();
    let mut a = args(f.account);
    a.media_id = Some(mid);
    a.idempotency_key = Some("purged".into());
    let op = f
        .service
        .call(&f.alice, "wa_send_media", a.clone())
        .await
        .unwrap();
    let mock = Mock {
        calls: Arc::new(AtomicUsize::new(0)),
        uncertain: true,
    };
    dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
        .await
        .unwrap();
    sqlx::query("DELETE FROM media WHERE id=$1")
        .bind(mid)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let retry = f
        .service
        .call(&f.alice, "wa_send_media", a.clone())
        .await
        .unwrap();
    assert_eq!(op["operation_id"], retry["operation_id"]);
    a.caption = Some("changed".into());
    assert_eq!(
        f.service
            .call(&f.alice, "wa_send_media", a)
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );
    let mut a = args(f.account);
    a.text = Some("expire me".into());
    a.idempotency_key = Some("expiry".into());
    f.service
        .call(&f.alice, "wa_send_text", a.clone())
        .await
        .unwrap();
    sqlx::query("UPDATE outbox SET queue_expires_at=now()-interval '1 second' WHERE account_id=$1 AND state='queued'").bind(f.account).execute(&f.admin.pool).await.unwrap();
    dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
        .await
        .unwrap();
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        f.service.call(&f.alice, "wa_send_text", a).await.unwrap()["state"],
        "cancelled"
    );
    let rows = sqlx::query("SELECT payload FROM outbox WHERE account_id=$1")
        .bind(f.account)
        .fetch_all(&f.admin.pool)
        .await
        .unwrap();
    assert!(
        rows.iter()
            .all(|r| r.get::<Value, _>("payload") == json!({}))
    );
    let mut status = args(f.account);
    status.operation_id = Some(serde_json::from_value(op["operation_id"].clone()).unwrap());
    let status = f
        .service
        .call(&f.alice, "wa_get_send_status", status)
        .await
        .unwrap();
    assert!(status.get("request_fingerprint").is_none());
    assert!(status.get("payload").is_none());
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn legacy_outbox_backfill_is_repeatable_and_unrecoverable_keys_conflict() {
    let f = fixture().await;
    enable(&f).await;
    for (key, payload, state, age) in [
        ("recover", json!({"text":"legacy"}), "queued", 0),
        ("terminal", json!({"text":"secret"}), "unknown", 0),
        ("old", json!({"text":"old"}), "queued", 25),
        ("lost", json!({}), "server_ack", 0),
    ] {
        sqlx::query("INSERT INTO outbox(id,owner_id,account_id,grant_id,idempotency_key,protocol_id,recipient,payload,state,created_at,queue_expires_at) VALUES($1,$2,$3,$4,$5,$5,$6,$7,$8,now()-make_interval(hours=>$9),now()+interval '24 hours'-make_interval(hours=>$9))")
            .bind(Uuid::new_v4()).bind(f.alice.owner).bind(f.account).bind(f.alice.grant).bind(key).bind(source().id).bind(payload).bind(state).bind(age).execute(&f.admin.pool).await.unwrap();
    }
    for _ in 0..2 {
        whatsup::store::backfill_outbox(&f.admin.pool, &[7; 32])
            .await
            .unwrap();
    }
    let mut a = args(f.account);
    a.text = Some("legacy".into());
    a.idempotency_key = Some("recover".into());
    assert_eq!(
        f.service
            .call(&f.alice, "wa_send_text", a.clone())
            .await
            .unwrap()["state"],
        "queued"
    );
    a.idempotency_key = Some("lost".into());
    assert_eq!(
        f.service
            .call(&f.alice, "wa_send_text", a)
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );
    let old = sqlx::query(
        "SELECT state,payload FROM outbox WHERE account_id=$1 AND idempotency_key='old'",
    )
    .bind(f.account)
    .fetch_one(&f.admin.pool)
    .await
    .unwrap();
    assert_eq!(old.get::<String, _>("state"), "cancelled");
    assert_eq!(old.get::<Value, _>("payload"), json!({}));
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn concurrent_capacity_queues_and_media_are_tenant_bounded() {
    let mut f = fixture().await;
    let base: i64 = sqlx::query_scalar("SELECT active_account_count()")
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        f.service
            .store
            .link_account(f.alice.owner, "+18095550101", false, base + 1),
        f.service
            .store
            .link_account(f.bob.owner, "+18095550102", false, base + 1)
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert_eq!(
        f.service
            .store
            .link_account(f.alice.owner, "+18095550103", false, 1)
            .await
            .unwrap_err()
            .status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    f.service.store.limits.jobs = 2;
    f.service.store.limits.media_bytes = 100;
    let mut tasks = Vec::new();
    for n in 0..12 {
        let s = f.service.store.clone();
        let owner = f.alice.owner;
        let account = f.account;
        tasks.push(tokio::spawn(async move {
            s.enqueue(owner, account, "history", json!({"n":n})).await
        }));
    }
    let mut accepted = 0;
    for task in tasks {
        if task.await.unwrap().is_ok() {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 2);
    let reconnect = f
        .service
        .store
        .enqueue(f.alice.owner, f.account, "reconnect", json!({}))
        .await
        .unwrap();
    assert_eq!(
        f.service
            .store
            .enqueue(f.alice.owner, f.account, "reconnect", json!({}))
            .await
            .unwrap(),
        reconnect
    );
    assert!(
        f.service
            .store
            .enqueue(f.bob.owner, f.other, "history", json!({}))
            .await
            .is_ok()
    );
    let media_attachment = attachment();
    let (a, b) = tokio::join!(
        f.service
            .store
            .upload(f.alice.owner, f.account, &media_attachment, &[0; 20]),
        f.service
            .store
            .upload(f.alice.owner, f.account, &media_attachment, &[0; 20])
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert!(
        f.service
            .store
            .upload(f.bob.owner, f.other, &attachment(), &[0; 20])
            .await
            .is_ok()
    );
    let mut m = incoming("descriptor-at-quota");
    m.media = Some((attachment(), b"descriptor".to_vec(), 20));
    f.service
        .store
        .ingest(f.alice.owner, f.account, &m)
        .await
        .unwrap();
    let mid: Uuid =
        sqlx::query_scalar("SELECT media_id FROM messages WHERE account_id=$1 AND protocol_id=$2")
            .bind(f.account)
            .bind(&m.protocol_id)
            .fetch_one(&f.admin.pool)
            .await
            .unwrap();
    assert_eq!(
        f.service
            .store
            .cache_media(f.alice.owner, f.account, mid, &[0; 20])
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );
    assert!(
        f.service
            .store
            .media(f.alice.owner, f.account, mid)
            .await
            .unwrap()
            .get::<Option<Vec<u8>>, _>("content")
            .is_none()
    );
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn shared_outgoing_media_takes_earliest_expiry_even_without_acknowledgement() {
    let f = fixture().await;
    enable(&f).await;
    let mid = f
        .admin
        .upload(f.alice.owner, f.account, &attachment(), b"image")
        .await
        .unwrap();
    let mock = Mock {
        calls: Arc::new(AtomicUsize::new(0)),
        uncertain: true,
    };
    for (n, seconds) in [60, 10, 300].into_iter().enumerate() {
        let destination = SourceRef {
            kind: SourceKind::Personal,
            id: format!("+1809555{n:04}"),
        };
        f.admin
            .upsert_source(
                f.alice.owner,
                f.account,
                &destination,
                "",
                json!({"ephemeral_expiration":seconds}),
            )
            .await
            .unwrap();
        let mut a = args(f.account);
        a.source = Some(destination);
        a.media_id = Some(mid);
        a.idempotency_key = Some(format!("expiry-{n}"));
        f.service.call(&f.alice, "wa_send_media", a).await.unwrap();
        dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
            .await
            .unwrap();
    }
    let expiry: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM media WHERE id=$1")
            .bind(mid)
            .fetch_one(&f.admin.pool)
            .await
            .unwrap();
    assert!(expiry <= Utc::now() + Duration::seconds(10));
    assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn retention_purges_terminal_jobs_and_receipts_purge_queued_payloads() {
    let f = fixture().await;
    enable(&f).await;
    let job = f
        .admin
        .enqueue(f.alice.owner, f.account, "history", json!({}))
        .await
        .unwrap();
    assert_eq!(
        job,
        f.admin
            .enqueue(f.alice.owner, f.account, "history", json!({}))
            .await
            .unwrap()
    );
    sqlx::query("UPDATE jobs SET state='completed',updated_at=now()-interval '8 days' WHERE id=$1")
        .bind(job)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let pending = f
        .admin
        .enqueue(f.alice.owner, f.account, "avatar", json!({}))
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET updated_at=now()-interval '8 days' WHERE id=$1")
        .bind(pending)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let mut a = args(f.account);
    a.text = Some("synthetic".into());
    a.idempotency_key = Some("receipt".into());
    f.service.call(&f.alice, "wa_send_text", a).await.unwrap();
    let protocol: String = sqlx::query_scalar("SELECT protocol_id FROM outbox WHERE account_id=$1")
        .bind(f.account)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    f.admin
        .acknowledgement(
            f.alice.owner,
            f.account,
            &protocol,
            "server_ack",
            Utc::now(),
        )
        .await
        .unwrap();
    f.admin.retention().await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE account_id=$1")
        .bind(f.account)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let row = sqlx::query("SELECT payload,state FROM outbox WHERE account_id=$1")
        .bind(f.account)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<Value, _>("payload"), json!({}));
    assert_eq!(row.get::<String, _>("state"), "server_ack");
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn api_admission_rejects_before_authentication_and_exposes_safe_retry_metadata() {
    let mut f = fixture().await;
    f.service.config.admission_per_minute = 1;
    let app = whatsup::api::router(f.service);
    let first = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let request_id = first.headers()["x-request-id"].clone();
    let rejected = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/accounts")
                .header("authorization", "Bearer malformed")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(rejected.headers()["retry-after"], "10");
    assert_ne!(request_id, rejected.headers()["x-request-id"]);
    let body = axum::body::to_bytes(rejected.into_body(), 4096)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["code"], "rate_limit");
    assert!(!String::from_utf8_lossy(&body).contains("malformed"));
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn duplicate_and_deleted_outgoing_echoes_reconcile_unknown_without_restoring_content() {
    let f = fixture().await;
    enable(&f).await;
    let mut a = args(f.account);
    a.text = Some("synthetic outgoing".into());
    a.idempotency_key = Some("echo".into());
    f.service.call(&f.alice, "wa_send_text", a).await.unwrap();
    let protocol: String = sqlx::query_scalar("SELECT protocol_id FROM outbox WHERE account_id=$1")
        .bind(f.account)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    let mut m = incoming(&protocol);
    m.from_me = true;
    f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
    for deleted in [false, true] {
        if deleted {
            let mut deletion = m.clone();
            deletion.delete_id = Some(protocol.clone());
            deletion.delete_from_me = true;
            f.admin
                .ingest(f.alice.owner, f.account, &deletion)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE outbox SET state='unknown' WHERE account_id=$1")
            .bind(f.account)
            .execute(&f.admin.pool)
            .await
            .unwrap();
        f.admin.ingest(f.alice.owner, f.account, &m).await.unwrap();
        let state: String = sqlx::query_scalar("SELECT state FROM outbox WHERE account_id=$1")
            .bind(f.account)
            .fetch_one(&f.admin.pool)
            .await
            .unwrap();
        assert_eq!(state, "server_ack");
    }
    let row = sqlx::query("SELECT body,deleted FROM messages WHERE account_id=$1")
        .bind(f.account)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert!(row.get::<bool, _>("deleted"));
    assert_eq!(row.get::<String, _>("body"), "");
}

async fn expire_trial(f: &Fixture) {
    sqlx::query("UPDATE workspace_access SET trial_started_at=now()-interval '169 hours',paid_until=NULL WHERE owner_id=$1").bind(f.alice.owner).execute(&f.admin.pool).await.unwrap();
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn trial_starts_once_on_successful_connection_and_survives_relink_and_login() {
    let f = fixture().await;
    let owner = f
        .admin
        .user(&format!("trial-{}", Uuid::new_v4()))
        .await
        .unwrap();
    assert_eq!(
        f.service.store.workspace_access(owner).await.unwrap().state,
        "not_started"
    );
    let first = f
        .service
        .store
        .link_account(owner, "+18095550103", false, i64::MAX)
        .await
        .unwrap();
    assert_eq!(
        f.service.store.workspace_access(owner).await.unwrap().state,
        "not_started"
    );
    f.admin
        .status(owner, first, "pairing", json!({}))
        .await
        .unwrap();
    f.admin
        .status(owner, first, "wrong_account", json!({}))
        .await
        .unwrap();
    assert_eq!(
        f.service.store.workspace_access(owner).await.unwrap().state,
        "not_started"
    );
    sqlx::query("UPDATE accounts SET state='connected',phone=expected_phone WHERE id=$1")
        .bind(first)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let initial = f.service.store.workspace_access(owner).await.unwrap();
    assert_eq!(initial.state, "trial");
    assert_eq!(
        initial.trial_ends_at.unwrap() - initial.trial_started_at.unwrap(),
        Duration::hours(168)
    );
    assert!(!initial.card_required);
    assert!(!initial.checkout_available);
    let second = f
        .service
        .store
        .link_account(owner, "+18095550104", false, i64::MAX)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET state='connected',phone=expected_phone WHERE id=$1")
        .bind(second)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM accounts WHERE owner_id=$1")
        .bind(owner)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let third = f
        .service
        .store
        .link_account(owner, "+18095550105", false, i64::MAX)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET state='connected',phone=expected_phone WHERE id=$1")
        .bind(third)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    let account_access = f.service.store.workspace_access(owner).await.unwrap();
    assert_eq!(account_access.unit_amount_cents, 1000);
    assert_eq!(account_access.currency, "USD");
    assert_eq!(account_access.billing_interval, "month");
    assert_eq!(account_access.linked_accounts, 1);
    assert_eq!(account_access.monthly_subtotal_cents, 1000);
    let subject: String = sqlx::query_scalar("SELECT subject FROM users WHERE id=$1")
        .bind(owner)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(f.service.store.user(&subject).await.unwrap(), owner);
    assert_eq!(
        initial.trial_started_at,
        f.service
            .store
            .workspace_access(owner)
            .await
            .unwrap()
            .trial_started_at
    );
    let own = f
        .service
        .store
        .workspace_access(f.alice.owner)
        .await
        .unwrap();
    assert_ne!(own.trial_started_at, None);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn concurrent_successful_connections_share_one_workspace_trial() {
    let f = fixture().await;
    let owner = f.admin.user(&Uuid::new_v4().to_string()).await.unwrap();
    let first = f
        .service
        .store
        .link_account(owner, "+18095550106", false, i64::MAX)
        .await
        .unwrap();
    let second = f
        .service
        .store
        .link_account(owner, "+18095550107", false, i64::MAX)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        sqlx::query("UPDATE accounts SET state='connected',phone=expected_phone WHERE id=$1")
            .bind(first)
            .execute(&f.admin.pool),
        sqlx::query("UPDATE accounts SET state='connected',phone=expected_phone WHERE id=$1")
            .bind(second)
            .execute(&f.admin.pool)
    );
    a.unwrap();
    b.unwrap();
    let initial = f.service.store.workspace_access(owner).await.unwrap();
    assert_eq!(initial.state, "trial");
    assert_eq!(
        initial.trial_ends_at.unwrap() - initial.trial_started_at.unwrap(),
        Duration::hours(168)
    );
    sqlx::query("UPDATE accounts SET state='connected' WHERE owner_id=$1")
        .bind(owner)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(
        initial.trial_started_at,
        f.service
            .store
            .workspace_access(owner)
            .await
            .unwrap()
            .trial_started_at
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn trial_expiry_blocks_content_jobs_uploads_and_sends_but_keeps_controls_and_receipts() {
    let f = fixture().await;
    enable(&f).await;
    let mid = f
        .admin
        .upload(f.alice.owner, f.account, &attachment(), b"image")
        .await
        .unwrap();
    f.admin
        .ingest(f.alice.owner, f.account, &incoming("before-expiry"))
        .await
        .unwrap();
    let mut a = args(f.account);
    a.text = Some("queued secret".into());
    a.idempotency_key = Some("trial-expiry".into());
    let queued = f
        .service
        .call(&f.alice, "wa_send_text", a.clone())
        .await
        .unwrap();
    let job = f
        .admin
        .enqueue(
            f.alice.owner,
            f.account,
            "history",
            json!({"source":source()}),
        )
        .await
        .unwrap();
    expire_trial(&f).await;
    for tool in [
        "wa_get_messages",
        "wa_search_messages",
        "wa_list_chats",
        "wa_find_contacts",
        "wa_get_source",
        "wa_load_history",
        "wa_download_media",
        "wa_get_avatar",
        "wa_send_text",
    ] {
        let mut call = a.clone();
        call.media_id = Some(mid);
        call.query = Some("needle".into());
        call.idempotency_key = Some("new-after-expiry".into());
        assert_eq!(
            f.service
                .call(&f.alice, tool, call)
                .await
                .unwrap_err()
                .status,
            StatusCode::PAYMENT_REQUIRED,
            "{tool}"
        );
    }
    assert_eq!(
        f.service
            .store
            .upload(f.alice.owner, f.account, &attachment(), b"image")
            .await
            .unwrap_err()
            .status,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        f.service
            .store
            .link_account(f.alice.owner, "+18095550108", false, i64::MAX)
            .await
            .unwrap_err()
            .status,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        f.service
            .store
            .enqueue(f.alice.owner, f.account, "reconnect", json!({}))
            .await
            .unwrap_err()
            .status,
        StatusCode::PAYMENT_REQUIRED
    );
    assert!(
        f.service
            .store
            .ingest(f.alice.owner, f.account, &incoming("after-expiry"))
            .await
            .is_err()
    );
    assert!(
        f.service
            .call(&f.alice, "wa_list_accounts", ToolArgs::default())
            .await
            .is_ok()
    );
    assert!(
        f.service
            .call(&f.alice, "wa_get_status", args(f.account))
            .await
            .is_ok()
    );
    f.admin.cancel_expired_workspace_work().await.unwrap();
    let row = sqlx::query("SELECT state,payload FROM outbox WHERE account_id=$1")
        .bind(f.account)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("state"), "cancelled");
    assert_eq!(row.get::<Value, _>("payload"), json!({}));
    let mut status = args(f.account);
    status.operation_id = Some(serde_json::from_value(queued["operation_id"].clone()).unwrap());
    assert_eq!(
        f.service
            .call(&f.alice, "wa_get_send_status", status)
            .await
            .unwrap()["state"],
        "cancelled"
    );
    let mut status = args(f.account);
    status.job_id = Some(job);
    assert_eq!(
        f.service
            .call(&f.alice, "wa_get_job", status)
            .await
            .unwrap()["state"],
        "failed"
    );
    assert!(
        f.service
            .call(&f.bob, "wa_list_chats", args(f.other))
            .await
            .is_ok()
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn trial_expiry_cancels_before_dispatch_and_preserves_unknown_receipt_reconciliation() {
    let f = fixture().await;
    enable(&f).await;
    let mut a = args(f.account);
    a.text = Some("first".into());
    a.idempotency_key = Some("first".into());
    let op = f
        .service
        .call(&f.alice, "wa_send_text", a.clone())
        .await
        .unwrap();
    let mock = Mock {
        calls: Arc::new(AtomicUsize::new(0)),
        uncertain: true,
    };
    dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
        .await
        .unwrap();
    a.idempotency_key = Some("second".into());
    f.service.call(&f.alice, "wa_send_text", a).await.unwrap();
    expire_trial(&f).await;
    dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
        .await
        .unwrap();
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    let mut retry = args(f.account);
    retry.text = Some("first".into());
    retry.idempotency_key = Some("first".into());
    assert_eq!(
        f.service
            .call(&f.alice, "wa_send_text", retry.clone())
            .await
            .unwrap()["state"],
        "unknown"
    );
    retry.text = Some("different".into());
    assert_eq!(
        f.service
            .call(&f.alice, "wa_send_text", retry)
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );
    f.admin.cancel_expired_workspace_work().await.unwrap();
    let row = sqlx::query("SELECT protocol_id,state FROM outbox WHERE id=$1")
        .bind(
            op["operation_id"]
                .as_str()
                .unwrap()
                .parse::<Uuid>()
                .unwrap(),
        )
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("state"), "unknown");
    f.admin
        .receipt(
            f.alice.owner,
            f.account,
            &row.get::<String, _>("protocol_id"),
            &source().id,
            "read",
            Utc::now(),
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE workspace_access SET paid_until=now()+interval '30 days' WHERE owner_id=$1",
    )
    .bind(f.alice.owner)
    .execute(&f.admin.pool)
    .await
    .unwrap();
    assert_eq!(
        f.service
            .store
            .workspace_access(f.alice.owner)
            .await
            .unwrap()
            .state,
        "paid"
    );
    dispatch_one(&f.admin, f.alice.owner, f.account, &mock)
        .await
        .unwrap();
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    let mut a = args(f.account);
    a.text = Some("first".into());
    a.idempotency_key = Some("first".into());
    assert_eq!(
        f.service.call(&f.alice, "wa_send_text", a).await.unwrap()["state"],
        "read"
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn entitlement_table_is_read_only_to_runtime_api_and_tenant_isolated() {
    let f = fixture().await;
    let mut tx = f.service.store.tenant(f.alice.owner).await.unwrap();
    assert!(
        sqlx::query(
            "UPDATE workspace_access SET paid_until=now()+interval '1 year' WHERE owner_id=$1"
        )
        .bind(f.alice.owner)
        .execute(&mut *tx)
        .await
        .is_err()
    );
    drop(tx);
    let mut tx = f.service.store.tenant(f.alice.owner).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM workspace_access WHERE owner_id=$1")
        .bind(f.bob.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(n, 0);
    drop(tx);
    let token = format!("wu_{}", whatsup::crypto::secret());
    sqlx::query("UPDATE grants SET key_hash=$2 WHERE id=$1")
        .bind(f.alice.grant)
        .bind(digest(&token))
        .execute(&f.admin.pool)
        .await
        .unwrap();
    expire_trial(&f).await;
    let app = whatsup::api::router(f.service.clone());
    for uri in [
        "/api/v1/tools/wa_get_messages",
        &format!(
            "/api/v1/accounts/{}/media/{}/content",
            f.account,
            Uuid::new_v4()
        ),
    ] {
        let mut request = Request::builder()
            .uri(uri)
            .header("authorization", format!("Bearer {token}"));
        let body = if uri.ends_with("wa_get_messages") {
            request = request
                .method("POST")
                .header("content-type", "application/json");
            Body::from(serde_json::to_string(&args(f.account)).unwrap())
        } else {
            Body::empty()
        };
        let response = app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYMENT_REQUIRED);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["code"],
            "trial_expired"
        );
    }
}
