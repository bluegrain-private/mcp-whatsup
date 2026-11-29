use crate::{
    auth::{Auth, Callback},
    crypto::{digest, secret},
    error::{Error, Result},
    mcp,
    model::*,
    service::Service,
    store::value,
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{delete, get, patch, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use std::{convert::Infallible, time::Duration};
use uuid::Uuid;
#[derive(Clone)]
pub struct App {
    pub service: Service,
    pub auth: Auth,
    pub admission: crate::admission::Admission,
    pub billing: Option<crate::billing::Billing>,
}
pub fn router(service: Service) -> Router {
    router_with_billing(service, None)
}
pub fn router_with_billing(
    service: Service,
    configured_billing: Option<crate::billing::Billing>,
) -> Router {
    let app = App {
        billing: configured_billing,
        admission: crate::admission::Admission::new(
            service.config.admission_per_minute,
            service.config.sse_per_grant,
        ),
        auth: Auth::new(service.clone()),
        service: service.clone(),
    };
    let private = Router::new()
        .route("/me", get(me))
        .route("/billing", get(billing))
        .route("/billing/checkout", post(checkout))
        .route("/billing/portal", post(portal))
        .route("/tools/{tool}", post(tool))
        .route("/accounts", get(accounts).post(link))
        .route("/accounts/{account}", delete(unlink))
        .route("/accounts/{account}/reconnect", post(reconnect))
        .route("/accounts/{account}/events", get(events))
        .route("/accounts/{account}/media", post(upload))
        .route("/accounts/{account}/media/{media}/content", get(download))
        .route("/accounts/{account}/chats", get(rest_chats))
        .route("/accounts/{account}/contacts", get(rest_contacts))
        .route("/accounts/{account}/messages", get(rest_messages))
        .route("/accounts/{account}/search", get(rest_search))
        .route("/accounts/{account}/history", post(rest_history))
        .route("/accounts/{account}/send/text", post(rest_send_text))
        .route("/accounts/{account}/send/media", post(rest_send_media))
        .route("/accounts/{account}/jobs/{job}", get(rest_job))
        .route(
            "/accounts/{account}/outbox/{operation}",
            get(rest_operation),
        )
        .route("/metrics", get(metrics))
        .route("/accounts/{account}/jobs", get(jobs))
        .route("/accounts/{account}/outbox", get(outbox))
        .route("/grants", get(grants))
        .route("/grants/{grant}", patch(change_grant).delete(revoke))
        .route("/keys", post(api_key))
        .route("/workspace", delete(delete_workspace))
        .route("/logout", post(logout))
        .layer(middleware::from_fn_with_state(app.clone(), protect));
    Router::new()
        .nest("/api/v1", private)
        .route_service("/mcp", mcp::transport(service))
        .layer(middleware::from_fn_with_state(app.clone(), protect_mcp))
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .route("/.well-known/oauth-protected-resource", get(discovery))
        .route("/.well-known/oauth-protected-resource/mcp", get(discovery))
        .route("/api/v1/openapi.json", get(|| async { Json(openapi()) }))
        .fallback_service(
            tower_http::services::ServeDir::new("web/dist")
                .not_found_service(tower_http::services::ServeFile::new("web/dist/index.html")),
        )
        .layer(DefaultBodyLimit::max(MAX_MEDIA + 65536))
        .layer(middleware::from_fn_with_state(app.clone(), headers))
        .with_state(app)
}
async fn headers(State(app): State<App>, req: Request, next: Next) -> Response {
    let correlation = Uuid::new_v4().to_string();
    let mut r = match app.admission.request() {
        Ok(()) => {
            use tracing::Instrument;
            next.run(req)
                .instrument(tracing::info_span!("request",correlation_id=%correlation))
                .await
        }
        Err(error) => error.into_response(),
    };
    r.headers_mut()
        .insert("x-request-id", correlation.parse().unwrap());
    if r.status().is_server_error() {
        tracing::warn!(kind="request_failure",correlation_id=%correlation,status=r.status().as_u16(),"request failed");
    }
    if r.status() == StatusCode::UNAUTHORIZED {
        r.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            format!(
                "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
                app.service.config.public_url
            )
            .parse()
            .unwrap(),
        );
    }
    for (k, v) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cache-control", "no-store"),
        (
            "content-security-policy",
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    ] {
        r.headers_mut()
            .insert(header::HeaderName::from_static(k), v.parse().unwrap());
    }
    r
}
async fn protect(State(app): State<App>, mut req: Request, next: Next) -> Result<Response> {
    let p = app
        .auth
        .authenticate(
            req.headers(),
            true,
            !matches!(*req.method(), Method::GET | Method::HEAD),
        )
        .await?;
    app.service.store.check_grant(&p, false).await?;
    app.service
        .store
        .rate(
            &p.grant.to_string(),
            60,
            app.service.config.requests_per_minute,
        )
        .await?;
    req.extensions_mut().insert(p);
    Ok(next.run(req).await)
}
async fn protect_mcp(State(app): State<App>, mut req: Request, next: Next) -> Result<Response> {
    if req.uri().path() != "/mcp" {
        return Ok(next.run(req).await);
    }
    let p = app.auth.authenticate(req.headers(), false, false).await?;
    app.service.store.check_grant(&p, false).await?;
    app.service
        .store
        .rate(
            &p.grant.to_string(),
            60,
            app.service.config.requests_per_minute,
        )
        .await?;
    req.extensions_mut().insert(p);
    Ok(next.run(req).await)
}
fn console(p: &Principal) -> Result<()> {
    if p.console {
        Ok(())
    } else {
        Err(Error::denied())
    }
}
async fn health() -> StatusCode {
    StatusCode::OK
}
async fn ready(State(app): State<App>) -> Result<StatusCode> {
    sqlx::query("SELECT 1")
        .execute(&app.service.store.pool)
        .await?;
    Ok(StatusCode::OK)
}
async fn discovery(State(app): State<App>) -> Json<Value> {
    Json(
        json!({"resource":app.service.config.resource(),"authorization_servers":[app.service.config.issuer],"scopes_supported":["wa:read","wa:send"],"bearer_methods_supported":["header"],"resource_name":"Whatsup"}),
    )
}
async fn login(State(app): State<App>) -> Result<Response> {
    app.auth.login().await
}
async fn callback(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<Callback>,
) -> Result<Response> {
    app.auth.callback(&headers, q).await
}
async fn me(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    console(&p)?;
    let mut me = app.auth.me(&h, &p).await?;
    if let Some(billing) = &app.billing {
        billing.describe(p.owner, &mut me.0["access"]).await?;
    }
    Ok(me)
}
async fn billing(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
) -> Result<Json<Value>> {
    console(&p)?;
    let mut access = serde_json::to_value(app.service.store.workspace_access(p.owner).await?)
        .map_err(|_| Error::internal())?;
    if let Some(billing) = &app.billing {
        billing.describe(p.owner, &mut access).await?;
    }
    Ok(Json(access))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkout {
    quantity: u8,
}
async fn checkout(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Json(input): Json<Checkout>,
) -> Result<Json<Value>> {
    console(&p)?;
    let billing = app
        .billing
        .as_ref()
        .ok_or_else(|| Error::conflict("Checkout is not configured"))?;
    Ok(Json(billing.checkout(&p, input.quantity).await?))
}
async fn portal(State(app): State<App>, Extension(p): Extension<Principal>) -> Result<Json<Value>> {
    console(&p)?;
    let billing = app
        .billing
        .as_ref()
        .ok_or_else(|| Error::conflict("Billing portal is not configured"))?;
    Ok(Json(billing.portal(&p).await?))
}
async fn tool(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    Json(args): Json<ToolArgs>,
) -> Result<Json<Value>> {
    Ok(Json(app.service.call(&p, &name, args).await?))
}
async fn accounts(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
) -> Result<Json<Value>> {
    Ok(Json(
        app.service
            .call(&p, "wa_list_accounts", ToolArgs::default())
            .await?,
    ))
}
#[derive(Deserialize)]
struct Link {
    expected_phone: String,
    whole_account_consent: bool,
    #[serde(default)]
    pair_code: bool,
}
async fn link(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Json(a): Json<Link>,
) -> Result<Json<Value>> {
    console(&p)?;
    if !a.whole_account_consent || !valid_phone(&a.expected_phone) {
        return Err(Error::bad(
            "whole-account consent and E.164 number required",
        ));
    }
    let id = app
        .service
        .store
        .link_account(
            p.owner,
            &a.expected_phone,
            a.pair_code,
            app.service.config.active_account_limit,
        )
        .await?;
    Ok(Json(json!({"account_id":id,"state":"waiting_worker"})))
}
async fn unlink(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    console(&p)?;
    app.service.store.check_account(p.owner, id).await?;
    let mut tx = app.service.store.tenant(p.owner).await?;
    sqlx::query(
        "UPDATE accounts SET desired_state='delete',updated_at=now() WHERE owner_id=$1 AND id=$2",
    )
    .bind(p.owner)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE outbox SET state='cancelled',payload='{}' WHERE owner_id=$1 AND account_id=$2 AND state='queued'").bind(p.owner).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"state":"deleting"})))
}
async fn reconnect(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    console(&p)?;
    let id = app
        .service
        .store
        .enqueue(p.owner, id, "reconnect", json!({}))
        .await?;
    Ok(Json(json!({"job_id":id})))
}
async fn events(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(account): Path<Uuid>,
    h: HeaderMap,
) -> Result<Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>>> {
    console(&p)?;
    let permit = app.admission.stream(p.grant)?;
    app.service.store.check_account(p.owner, account).await?;
    let stream = futures_util::stream::unfold(
        (app, p, account, h, 0u64, permit),
        |(app, p, account, h, n, permit)| async move {
            if n >= 600
                || app.auth.authenticate(&h, true, false).await.is_err()
                || app
                    .service
                    .store
                    .check_account(p.owner, account)
                    .await
                    .is_err()
            {
                return None;
            }
            let mut tx = app.service.store.tenant(p.owner).await.ok()?;
            let r = sqlx::query(
                "SELECT state,status,updated_at FROM accounts WHERE owner_id=$1 AND id=$2",
            )
            .bind(p.owner)
            .bind(account)
            .fetch_optional(&mut *tx)
            .await
            .ok()??;
            let mut status: Value = r.get("status");
            for key in ["qr", "pair_code"] {
                if let Some(s) = status.get(key).and_then(Value::as_str) {
                    status[key] = match hex::decode(s)
                        .ok()
                        .and_then(|b| app.service.store.vault.open(&b).ok())
                        .and_then(|b| String::from_utf8(b).ok())
                    {
                        Some(s) => json!(s),
                        None => Value::Null,
                    };
                }
            }
            if status["expires_at"]
                .as_i64()
                .is_some_and(|t| t <= chrono::Utc::now().timestamp())
            {
                status["qr"] = Value::Null;
                status["pair_code"] = Value::Null;
            }
            let data = json!({"state":r.get::<String,_>("state"),"status":status,"updated_at":r.get::<chrono::DateTime<chrono::Utc>,_>("updated_at")});
            drop(tx);
            if n > 0 {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Some((
                Ok(Event::default().event("status").json_data(data).unwrap()),
                (app, p, account, h, n + 1, permit),
            ))
        },
    );
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
#[derive(Deserialize)]
struct Upload {
    kind: String,
    mime: String,
    #[serde(default)]
    filename: String,
}
async fn upload(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(account): Path<Uuid>,
    Query(a): Query<Upload>,
    bytes: bytes::Bytes,
) -> Result<Json<Value>> {
    if !p.console {
        app.service.store.check_grant(&p, true).await?;
    }
    let id = app
        .service
        .store
        .upload(
            p.owner,
            account,
            &Attachment {
                kind: a.kind,
                mime: a.mime,
                filename: a.filename,
                caption: String::new(),
            },
            &bytes,
        )
        .await?;
    Ok(Json(json!({"media_id":id})))
}
async fn download(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path((account, id)): Path<(Uuid, Uuid)>,
) -> Result<Response> {
    app.service.store.require_workspace_access(p.owner).await?;
    app.service.store.check_account(p.owner, account).await?;
    let r = app.service.store.media(p.owner, account, id).await?;
    let content = r
        .get::<Option<Vec<u8>>, _>("content")
        .ok_or_else(|| Error::bad("download not ready"))?;
    let b = app.service.store.vault.open(&content)?;
    let mut response = b.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/octet-stream".parse().unwrap(),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        "attachment; filename=\"whatsup-attachment\""
            .parse()
            .unwrap(),
    );
    Ok(response)
}
async fn jobs(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(a): Path<Uuid>,
) -> Result<Json<Value>> {
    list_work(&app, &p, a, "jobs").await
}
async fn outbox(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(a): Path<Uuid>,
) -> Result<Json<Value>> {
    list_work(&app, &p, a, "outbox").await
}
async fn list_work(app: &App, p: &Principal, a: Uuid, table: &str) -> Result<Json<Value>> {
    app.service.store.check_account(p.owner, a).await?;
    let mut tx = app.service.store.tenant(p.owner).await?;
    let q = format!(
        "SELECT {} FROM {table} t WHERE owner_id=$1 AND account_id=$2 ORDER BY created_at DESC LIMIT 100",
        crate::store::work_projection(table)
    );
    let r = sqlx::query(&q)
        .bind(p.owner)
        .bind(a)
        .fetch_all(&mut *tx)
        .await?;
    Ok(Json(
        json!({"items":r.iter().map(value).collect::<Vec<_>>(),"truncated":r.len()==100}),
    ))
}
async fn grants(State(app): State<App>, Extension(p): Extension<Principal>) -> Result<Json<Value>> {
    console(&p)?;
    let mut tx = app.service.store.tenant(p.owner).await?;
    let r=sqlx::query("SELECT to_jsonb(g)-'owner_id'-'key_hash' FROM grants g WHERE owner_id=$1 ORDER BY created_at").bind(p.owner).fetch_all(&mut *tx).await?;
    Ok(Json(
        json!({"items":r.iter().map(value).collect::<Vec<_>>()}),
    ))
}
#[derive(Deserialize)]
struct GrantChange {
    can_send: bool,
}
async fn change_grant(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(id): Path<Uuid>,
    Json(a): Json<GrantChange>,
) -> Result<Json<Value>> {
    console(&p)?;
    if a.can_send {
        app.service.store.require_workspace_access(p.owner).await?;
    }
    let mut tx = app.service.store.tenant(p.owner).await?;
    let n = sqlx::query(
        "UPDATE grants SET can_send=$3 WHERE owner_id=$1 AND id=$2 AND revoked_at IS NULL",
    )
    .bind(p.owner)
    .bind(id)
    .bind(a.can_send)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Error::missing());
    }
    tx.commit().await?;
    Ok(Json(json!({"can_send":a.can_send})))
}
async fn revoke(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    console(&p)?;
    let mut tx = app.service.store.tenant(p.owner).await?;
    let n = sqlx::query(
        "UPDATE grants SET revoked_at=now(),can_send=false WHERE owner_id=$1 AND id=$2",
    )
    .bind(p.owner)
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Error::missing());
    }
    sqlx::query("UPDATE outbox SET state='cancelled',payload='{}' WHERE owner_id=$1 AND grant_id=$2 AND state='queued'").bind(p.owner).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"revoked":true})))
}
#[derive(Deserialize)]
struct KeyRequest {
    label: String,
}
async fn api_key(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Json(a): Json<KeyRequest>,
) -> Result<Json<Value>> {
    console(&p)?;
    if a.label.trim().is_empty() || a.label.len() > 100 {
        return Err(Error::bad("label required, max 100 bytes"));
    }
    let key = format!("wu_{}", secret());
    let id = Uuid::new_v4();
    let mut tx = app.service.store.tenant(p.owner).await?;
    sqlx::query("INSERT INTO grants(id,owner_id,client_id,label,key_hash) VALUES($1,$2,$3,$4,$5)")
        .bind(id)
        .bind(p.owner)
        .bind(format!("key:{id}"))
        .bind(a.label)
        .bind(digest(&key))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"key":key,"can_send":false})))
}
async fn delete_workspace(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
) -> Result<Json<Value>> {
    console(&p)?;
    let mut tx = app.service.store.tenant(p.owner).await?;
    sqlx::query("UPDATE accounts SET desired_state='delete' WHERE owner_id=$1")
        .bind(p.owner)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE grants SET revoked_at=now(),can_send=false WHERE owner_id=$1")
        .bind(p.owner)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE outbox SET state='cancelled',payload='{}',updated_at=now() WHERE owner_id=$1 AND state='queued'").bind(p.owner).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM browser_sessions WHERE owner_id=$1")
        .bind(p.owner)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"state":"deleting"})))
}
async fn logout(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    h: HeaderMap,
) -> Result<Response> {
    console(&p)?;
    let mut tx = app.service.store.tenant(p.owner).await?;
    sqlx::query("DELETE FROM browser_sessions WHERE owner_id=$1 AND hash=$2")
        .bind(p.owner)
        .bind(digest(crate::auth::cookie(&h, "wu_session").unwrap_or("")))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(
        header::SET_COOKIE,
        app.auth.set_cookie("wu_session", "", 0).parse().unwrap(),
    );
    Ok(r)
}

#[derive(Deserialize)]
struct RestQuery {
    kind: Option<SourceKind>,
    source_id: Option<String>,
    query: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}
impl RestQuery {
    fn args(self, account: Uuid) -> Result<ToolArgs> {
        let source = match (self.kind, self.source_id) {
            (Some(kind), Some(id)) => Some(SourceRef { kind, id }),
            (None, None) => None,
            _ => return Err(Error::bad("kind and source_id must be supplied together")),
        };
        Ok(ToolArgs {
            account_id: Some(account),
            source,
            query: self.query,
            cursor: self.cursor,
            limit: self.limit,
            ..Default::default()
        })
    }
}
macro_rules! rest_get {
    ($function:ident,$tool:expr) => {
        async fn $function(
            State(app): State<App>,
            Extension(p): Extension<Principal>,
            Path(a): Path<Uuid>,
            Query(q): Query<RestQuery>,
        ) -> Result<Json<Value>> {
            Ok(Json(app.service.call(&p, $tool, q.args(a)?).await?))
        }
    };
}
rest_get!(rest_chats, "wa_list_chats");
rest_get!(rest_contacts, "wa_find_contacts");
rest_get!(rest_messages, "wa_get_messages");
rest_get!(rest_search, "wa_search_messages");
macro_rules! rest_post {
    ($function:ident,$tool:expr) => {
        async fn $function(
            State(app): State<App>,
            Extension(p): Extension<Principal>,
            Path(account): Path<Uuid>,
            Json(mut a): Json<ToolArgs>,
        ) -> Result<Json<Value>> {
            if a.account_id.is_some_and(|id| id != account) {
                return Err(Error::bad("account scope mismatch"));
            }
            a.account_id = Some(account);
            Ok(Json(app.service.call(&p, $tool, a).await?))
        }
    };
}
rest_post!(rest_history, "wa_load_history");
rest_post!(rest_send_text, "wa_send_text");
rest_post!(rest_send_media, "wa_send_media");
async fn rest_job(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path((a, j)): Path<(Uuid, Uuid)>,
) -> Result<Json<Value>> {
    Ok(Json(
        app.service
            .call(
                &p,
                "wa_get_job",
                ToolArgs {
                    account_id: Some(a),
                    job_id: Some(j),
                    ..Default::default()
                },
            )
            .await?,
    ))
}
async fn rest_operation(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    Path((a, j)): Path<(Uuid, Uuid)>,
) -> Result<Json<Value>> {
    Ok(Json(
        app.service
            .call(
                &p,
                "wa_get_send_status",
                ToolArgs {
                    account_id: Some(a),
                    operation_id: Some(j),
                    ..Default::default()
                },
            )
            .await?,
    ))
}
async fn metrics(State(app): State<App>, Extension(p): Extension<Principal>) -> Result<Response> {
    let mut tx = app.service.store.tenant(p.owner).await?;
    let mut text = String::new();
    for (name, sql) in [
        (
            "whatsup_accounts_connected",
            "SELECT count(*)::bigint FROM accounts WHERE owner_id=$1 AND state='connected' AND desired_state='active'",
        ),
        (
            "whatsup_jobs_backlog",
            "SELECT count(*)::bigint FROM jobs WHERE owner_id=$1 AND state IN ('queued','running')",
        ),
        (
            "whatsup_jobs_failed",
            "SELECT count(*)::bigint FROM jobs WHERE owner_id=$1 AND state='failed'",
        ),
        (
            "whatsup_outbox_unknown",
            "SELECT count(*)::bigint FROM outbox WHERE owner_id=$1 AND state='unknown'",
        ),
        (
            "whatsup_outbox_queued",
            "SELECT count(*)::bigint FROM outbox WHERE owner_id=$1 AND state='queued'",
        ),
        (
            "whatsup_messages_retained",
            "SELECT count(*)::bigint FROM messages WHERE owner_id=$1 AND NOT deleted AND expires_at>now()",
        ),
        (
            "whatsup_media_bytes",
            "SELECT coalesce(sum(octet_length(content)),0)::bigint FROM media WHERE owner_id=$1",
        ),
        (
            "whatsup_oldest_pending_job_seconds",
            "SELECT coalesce(extract(epoch from now()-min(created_at)),0)::bigint FROM jobs WHERE owner_id=$1 AND state IN ('queued','running')",
        ),
        (
            "whatsup_oldest_queued_send_seconds",
            "SELECT coalesce(extract(epoch from now()-min(created_at)),0)::bigint FROM outbox WHERE owner_id=$1 AND state='queued'",
        ),
        (
            "whatsup_sync_lag_seconds",
            "SELECT coalesce(extract(epoch from now()-max(timestamp)),0)::bigint FROM messages WHERE owner_id=$1",
        ),
    ] {
        let n: i64 = sqlx::query_scalar(sql)
            .bind(p.owner)
            .fetch_one(&mut *tx)
            .await?;
        text.push_str(&format!("# TYPE {name} gauge\n{name} {n}\n"));
    }
    let active: i64 = sqlx::query_scalar("SELECT active_account_count()")
        .fetch_one(&mut *tx)
        .await?;
    text.push_str(&format!(
        "whatsup_account_capacity_warning {}\nwhatsup_media_quota_bytes {}\n",
        i32::from(active >= app.service.config.active_account_limit),
        app.service.store.limits.media_bytes
    ));
    let mut response = text.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "text/plain; version=0.0.4".parse().unwrap(),
    );
    Ok(response)
}
pub fn openapi() -> Value {
    let tools = mcp::tools();
    let mut paths = serde_json::Map::new();
    let mut schemas = serde_json::Map::new();
    for tool in tools {
        let name = tool.name.to_string();
        schemas.insert(
            name.clone(),
            serde_json::to_value(&tool.input_schema).unwrap(),
        );
        paths.insert(format!("/api/v1/tools/{name}"),json!({"post":{"operationId":name,"summary":tool.description,"requestBody":{"required":true,"content":{"application/json":{"schema":{"$ref":format!("#/components/schemas/{name}")}}}},"responses":{"200":{"description":"Tool result"},"400":{"description":"Invalid arguments"},"401":{"description":"Authentication required"},"402":{"description":"Trial ended; workspace activity paused (code trial_expired)"},"403":{"description":"Grant or scope denied"},"404":{"description":"Owner-scoped resource missing"},"409":{"description":"Idempotency conflict or media quota exceeded"},"429":{"description":"Admission, authentication, stream or queue limit; Retry-After seconds"},"503":{"description":"Pilot account capacity reached; Retry-After seconds"}}}}));
    }
    for (path, methods) in [
        ("/me", vec!["get"]),
        ("/billing", vec!["get"]),
        ("/billing/checkout", vec!["post"]),
        ("/billing/portal", vec!["post"]),
        ("/accounts", vec!["get", "post"]),
        ("/accounts/{account}", vec!["delete"]),
        ("/accounts/{account}/reconnect", vec!["post"]),
        ("/accounts/{account}/events", vec!["get"]),
        ("/accounts/{account}/chats", vec!["get"]),
        ("/accounts/{account}/contacts", vec!["get"]),
        ("/accounts/{account}/messages", vec!["get"]),
        ("/accounts/{account}/search", vec!["get"]),
        ("/accounts/{account}/history", vec!["post"]),
        ("/accounts/{account}/media", vec!["post"]),
        ("/accounts/{account}/media/{media}/content", vec!["get"]),
        ("/accounts/{account}/jobs", vec!["get"]),
        ("/accounts/{account}/jobs/{job}", vec!["get"]),
        ("/accounts/{account}/outbox", vec!["get"]),
        ("/accounts/{account}/outbox/{operation}", vec!["get"]),
        ("/accounts/{account}/send/text", vec!["post"]),
        ("/accounts/{account}/send/media", vec!["post"]),
        ("/grants", vec!["get"]),
        ("/grants/{grant}", vec!["patch", "delete"]),
        ("/keys", vec!["post"]),
        ("/workspace", vec!["delete"]),
        ("/logout", vec!["post"]),
        ("/metrics", vec!["get"]),
    ] {
        let mut item = serde_json::Map::new();
        for method in methods {
            let mut params = Vec::new();
            for part in path.split('/') {
                if part.starts_with('{') {
                    params.push(json!({"name":part.trim_matches(['{','}']),"in":"path","required":true,"schema":{"type":"string","format":"uuid"}}));
                }
            }
            if method == "get"
                && ["chats", "contacts", "messages", "search"]
                    .iter()
                    .any(|suffix| path.ends_with(suffix))
            {
                for name in ["kind", "source_id", "query", "cursor", "limit"] {
                    params.push(json!({"name":name,"in":"query","schema":if name=="limit"{json!({"type":"integer","minimum":1,"maximum":100})}else{json!({"type":"string"})}}));
                }
            }
            let mut operation = json!({"parameters":params,"responses":{"200":{"description":"Owner-scoped response"},"401":{"description":"Authentication required"},"402":{"description":"Trial ended; workspace activity paused (code trial_expired)"},"403":{"description":"Permission denied"},"404":{"description":"Resource missing"},"409":{"description":"Idempotency conflict or media quota exceeded"},"429":{"description":"Rate or concurrency limit; Retry-After seconds"},"503":{"description":"Pilot capacity reached; Retry-After seconds"}}});
            if method == "post" || method == "patch" {
                let schema = match path {
                    "/billing/checkout" => Some(
                        json!({"type":"object","additionalProperties":false,"required":["quantity"],"properties":{"quantity":{"type":"integer","minimum":1,"maximum":3}}}),
                    ),
                    "/accounts" => Some(
                        json!({"type":"object","required":["expected_phone","whole_account_consent"],"properties":{"expected_phone":{"type":"string","pattern":"^\\+[1-9][0-9]{6,14}$"},"whole_account_consent":{"type":"boolean","const":true},"pair_code":{"type":"boolean","default":false}}}),
                    ),
                    "/grants/{grant}" => Some(
                        json!({"type":"object","required":["can_send"],"properties":{"can_send":{"type":"boolean"}}}),
                    ),
                    "/keys" => Some(
                        json!({"type":"object","required":["label"],"properties":{"label":{"type":"string","minLength":1,"maxLength":100}}}),
                    ),
                    "/accounts/{account}/send/text"
                    | "/accounts/{account}/send/media"
                    | "/accounts/{account}/history" => {
                        let name = if path.ends_with("/text") {
                            "wa_send_text"
                        } else if path.ends_with("/media") {
                            "wa_send_media"
                        } else {
                            "wa_load_history"
                        };
                        let mut schema = schemas[name].clone();
                        schema["properties"]
                            .as_object_mut()
                            .unwrap()
                            .remove("account_id");
                        schema["required"]
                            .as_array_mut()
                            .unwrap()
                            .retain(|v| v != "account_id");
                        Some(schema)
                    }
                    _ => None,
                };
                if let Some(schema) = schema {
                    operation["requestBody"] =
                        json!({"required":true,"content":{"application/json":{"schema":schema}}});
                }
                if path == "/accounts/{account}/media" {
                    for (name, required) in [("kind", true), ("mime", true), ("filename", false)] {
                        operation["parameters"].as_array_mut().unwrap().push(json!({"name":name,"in":"query","required":required,"schema":{"type":"string"}}));
                    }
                    operation["requestBody"] = json!({"required":true,"content":{"application/octet-stream":{"schema":{"type":"string","format":"binary","maxLength":33554432}}}});
                }
            }
            if path == "/accounts/{account}/events" {
                operation["responses"]["200"] = json!({"description":"Expiring pairing and connection status events","content":{"text/event-stream":{"schema":{"type":"string"}}}});
            }
            if path == "/accounts/{account}/media/{media}/content" {
                operation["responses"]["200"] = json!({"description":"Private attachment download","content":{"application/octet-stream":{"schema":{"type":"string","format":"binary"}}}});
            }
            if path.starts_with("/grants")
                || path.starts_with("/billing/")
                || matches!(
                    path,
                    "/me"
                        | "/billing"
                        | "/keys"
                        | "/workspace"
                        | "/logout"
                        | "/accounts/{account}/events"
                )
                || (path == "/accounts" && method == "post")
                || method == "delete"
                || path.ends_with("/reconnect")
            {
                operation["security"] = json!([{"session":[]}]);
                if method != "get" {
                    operation["parameters"].as_array_mut().unwrap().extend([json!({"name":"Origin","in":"header","required":true,"schema":{"type":"string"}}),json!({"name":"X-CSRF-Token","in":"header","required":true,"schema":{"type":"string"}})]);
                }
            }
            item.insert(method.into(), operation);
        }
        paths.insert(format!("/api/v1{path}"), Value::Object(item));
    }
    json!({"openapi":"3.1.0","info":{"title":"Whatsup API","version":"0.1.0","description":"Browser-only management endpoints require an authenticated session and X-CSRF-Token plus matching Origin. MCP and read/send REST use current grants. See docs/rest.md for request examples."},"paths":paths,"components":{"schemas":schemas,"securitySchemes":{"bearer":{"type":"http","scheme":"bearer"},"session":{"type":"apiKey","in":"cookie","name":"wu_session"}}},"security":[{"bearer":[]},{"session":[]}]})
}
