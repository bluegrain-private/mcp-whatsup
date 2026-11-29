use crate::{
    crypto::{digest, secret},
    error::{Error, Result},
    model::Principal,
    service::Service,
};
use axum::{
    Json,
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::{sync::Arc, time::Duration as StdDuration};
use tokio::{
    sync::{Mutex, Semaphore},
    time::Instant,
};
use uuid::Uuid;
#[derive(Default)]
struct KeyCache {
    keys: Option<JwkSet>,
    refreshed: Option<Instant>,
    last_attempt: Option<Instant>,
}

#[derive(Clone)]
pub struct Auth {
    pub service: Service,
    pub http: reqwest::Client,
    keys: Arc<Mutex<KeyCache>>,
    permits: Arc<Semaphore>,
}
#[derive(Deserialize, Clone)]
pub struct Claims {
    pub sub: String,
    #[serde(default)]
    pub azp: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub sid: String,
    #[serde(default)]
    pub nonce: Option<String>,
    pub exp: u64,
}
#[derive(Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub id_token: String,
}
#[derive(Deserialize)]
pub struct Callback {
    pub code: String,
    pub state: String,
}
impl Auth {
    pub fn new(service: Service) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(service.config.auth_concurrency)),
            keys: Arc::new(Mutex::new(KeyCache::default())),
            service,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
        }
    }
    pub async fn verify(&self, token: &str, aud: &str) -> Result<Claims> {
        if token.len() > 16384
            || token.split('.').count() != 3
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(Error::unauthorized());
        }
        let parts: Vec<_> = token.split('.').collect();
        let payload = URL_SAFE_NO_PAD
            .decode(parts[1])
            .map_err(|_| Error::unauthorized())?;
        serde_json::from_slice::<Claims>(&payload).map_err(|_| Error::unauthorized())?;
        let signature = URL_SAFE_NO_PAD
            .decode(parts[2])
            .map_err(|_| Error::unauthorized())?;
        if parts[0].len() > 2048 || !(128..=1024).contains(&signature.len()) {
            return Err(Error::unauthorized());
        }
        let h = decode_header(token).map_err(|_| Error::unauthorized())?;
        if h.alg != Algorithm::RS256 {
            return Err(Error::unauthorized());
        }
        let kid = h
            .kid
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .ok_or_else(Error::unauthorized)?;
        let jwk = self.signing_key(kid).await?;
        let mut v = Validation::new(Algorithm::RS256);
        v.set_issuer(&[&self.service.config.issuer]);
        v.set_audience(&[aud]);
        v.leeway = 5;
        decode::<Claims>(
            token,
            &DecodingKey::from_jwk(&jwk).map_err(|_| Error::unauthorized())?,
            &v,
        )
        .map(|d| d.claims)
        .map_err(|error| {
            use jsonwebtoken::errors::ErrorKind;
            let reason = match error.kind() {
                ErrorKind::InvalidIssuer => "issuer",
                ErrorKind::InvalidAudience => "audience",
                ErrorKind::ExpiredSignature => "expiry",
                ErrorKind::InvalidSignature => "signature",
                ErrorKind::Json(_) => "claims_shape",
                _ => "invalid_token",
            };
            tracing::warn!(kind = "authentication", reason, "token validation failed");
            Error::unauthorized()
        })
    }
    async fn signing_key(&self, kid: &str) -> Result<jsonwebtoken::jwk::Jwk> {
        // Hold one lock across refresh: concurrent callers reuse the result (or
        // the throttled failure), including after an expired-cache outage.
        let mut cache = self.keys.lock().await;
        let fresh = cache
            .refreshed
            .is_some_and(|t| t.elapsed() < StdDuration::from_secs(300));
        if fresh && let Some(key) = cache.keys.as_ref().and_then(|keys| keys.find(kid)) {
            return Ok(key.clone());
        }
        if cache
            .last_attempt
            .is_some_and(|t| t.elapsed() < StdDuration::from_secs(10))
        {
            return Err(Error::unauthorized());
        }
        cache.last_attempt = Some(Instant::now());
        let response = self
            .http
            .get(format!(
                "{}/protocol/openid-connect/certs",
                self.service.config.issuer
            ))
            .send()
            .await
            .map_err(|_| Error::unauthorized())?
            .error_for_status()
            .map_err(|_| Error::unauthorized())?;
        if response.content_length().is_some_and(|n| n > 262144) {
            return Err(Error::unauthorized());
        }
        let mut response = response.bytes_stream();
        let mut bytes = Vec::new();
        use futures_util::StreamExt;
        while let Some(chunk) = response.next().await {
            let chunk = chunk.map_err(|_| Error::unauthorized())?;
            if bytes.len() + chunk.len() > 262144 {
                return Err(Error::unauthorized());
            }
            bytes.extend_from_slice(&chunk);
        }
        let keys: JwkSet = serde_json::from_slice(&bytes).map_err(|_| Error::unauthorized())?;
        let key = keys.find(kid).cloned();
        cache.keys = Some(keys);
        cache.refreshed = Some(Instant::now());
        key.ok_or_else(Error::unauthorized)
    }
    pub async fn grant(
        &self,
        owner: Uuid,
        client: &str,
        session: &str,
        console: bool,
        write: bool,
    ) -> Result<Principal> {
        if client.is_empty() || client == "__console__" {
            return Err(Error::unauthorized());
        }
        let cid = if console { "__console__" } else { client };
        let mut tx = self.service.store.tenant(owner).await?;
        let r=sqlx::query("INSERT INTO grants(id,owner_id,client_id,label,session_id) VALUES($1,$2,$3,$4,$5) ON CONFLICT(owner_id,client_id,session_id) DO UPDATE SET client_id=excluded.client_id RETURNING id,revoked_at").bind(Uuid::new_v4()).bind(owner).bind(cid).bind(if console{"Web console"}else{client}).bind(session).fetch_one(&mut *tx).await?;
        if r.get::<Option<chrono::DateTime<Utc>>, _>("revoked_at")
            .is_some()
        {
            return Err(Error::denied());
        }
        let p = Principal {
            owner,
            grant: r.get("id"),
            write_scope: write,
            console,
        };
        tx.commit().await?;
        Ok(p)
    }
    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        allow_cookie: bool,
        mutation: bool,
    ) -> Result<Principal> {
        let _permit = self
            .permits
            .try_acquire()
            .map_err(|_| Error::limited("authentication capacity reached"))?;
        if headers
            .get(header::AUTHORIZATION)
            .is_some_and(|v| v.len() > 16400)
            || headers.get(header::COOKIE).is_some_and(|v| v.len() > 8192)
        {
            return Err(Error::unauthorized());
        }
        if let Some(v) = headers.get(header::AUTHORIZATION) {
            let t = v
                .to_str()
                .map_err(|_| Error::unauthorized())?
                .strip_prefix("Bearer ")
                .ok_or_else(Error::unauthorized)?;
            if let Some(key) = t.strip_prefix("wu_") {
                if t.len() != 67 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(Error::unauthorized());
                }
                let r = sqlx::query("SELECT * FROM key_principal($1)")
                    .bind(digest(t))
                    .fetch_optional(&self.service.store.pool)
                    .await?
                    .ok_or_else(Error::unauthorized)?;
                let p = Principal {
                    owner: r.get("owner_id"),
                    grant: r.get("id"),
                    write_scope: true,
                    console: false,
                };
                self.service.store.check_grant(&p, false).await?;
                return Ok(p);
            }
            let c = self.verify(t, &self.service.config.resource()).await?;
            if !c.scope.split_whitespace().any(|s| s == "wa:read") {
                return Err(Error::denied());
            }
            let owner = self.service.store.user(&c.sub).await?;
            let client = if c.azp.is_empty() {
                &c.client_id
            } else {
                &c.azp
            };
            if c.sid.is_empty() {
                return Err(Error::unauthorized());
            }
            return self
                .grant(
                    owner,
                    client,
                    &c.sid,
                    false,
                    c.scope.split_whitespace().any(|s| s == "wa:send"),
                )
                .await;
        }
        if !allow_cookie {
            return Err(Error::unauthorized());
        }
        let raw = cookie(headers, "wu_session").ok_or_else(Error::unauthorized)?;
        let hash = digest(raw);
        let owner: Uuid = sqlx::query_scalar("SELECT session_owner($1)")
            .bind(&hash)
            .fetch_optional(&self.service.store.pool)
            .await?
            .flatten()
            .ok_or_else(Error::unauthorized)?;
        let mut tx = self.service.store.tenant(owner).await?;
        let r=sqlx::query("SELECT tokens,csrf FROM browser_sessions WHERE owner_id=$1 AND hash=$2 AND expires_at>now() FOR UPDATE").bind(owner).bind(&hash).fetch_optional(&mut *tx).await?.ok_or_else(Error::unauthorized)?;
        if mutation
            && (headers.get(header::ORIGIN).and_then(|x| x.to_str().ok())
                != Some(self.service.config.public_url.as_str())
                || headers.get("x-csrf-token").and_then(|x| x.to_str().ok())
                    != Some(r.get::<String, _>("csrf").as_str()))
        {
            return Err(Error::denied());
        }
        let mut t: Tokens = serde_json::from_slice(
            &self
                .service
                .store
                .vault
                .open(&r.get::<Vec<u8>, _>("tokens"))?,
        )
        .map_err(|_| Error::unauthorized())?;
        let c = match self
            .verify(&t.access_token, &self.service.config.resource())
            .await
        {
            Ok(c) if c.exp > Utc::now().timestamp() as u64 + 30 => c,
            _ => {
                t = self
                    .http
                    .post(format!(
                        "{}/protocol/openid-connect/token",
                        self.service.config.issuer
                    ))
                    .form(&[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", t.refresh_token.as_str()),
                        ("client_id", self.service.config.client_id.as_str()),
                        ("client_secret", self.service.config.client_secret.as_str()),
                    ])
                    .send()
                    .await
                    .map_err(|_| Error::unauthorized())?
                    .error_for_status()
                    .map_err(|_| Error::unauthorized())?
                    .json()
                    .await
                    .map_err(|_| Error::unauthorized())?;
                let c = self
                    .verify(&t.access_token, &self.service.config.resource())
                    .await?;
                sqlx::query("UPDATE browser_sessions SET tokens=$3 WHERE owner_id=$1 AND hash=$2")
                    .bind(owner)
                    .bind(&hash)
                    .bind(
                        self.service
                            .store
                            .vault
                            .seal(&serde_json::to_vec(&t).map_err(|_| Error::internal())?)?,
                    )
                    .execute(&mut *tx)
                    .await?;
                c
            }
        };
        // Introspection catches an authorization-server session revocation before JWT expiry.
        let active: serde_json::Value = self
            .http
            .post(format!(
                "{}/protocol/openid-connect/token/introspect",
                self.service.config.issuer
            ))
            .form(&[
                ("token", t.access_token.as_str()),
                ("client_id", self.service.config.client_id.as_str()),
                ("client_secret", self.service.config.client_secret.as_str()),
            ])
            .send()
            .await
            .map_err(|_| Error::unauthorized())?
            .json()
            .await
            .map_err(|_| Error::unauthorized())?;
        if active["active"] != true || self.service.store.user(&c.sub).await? != owner {
            return Err(Error::unauthorized());
        }
        tx.commit().await?;
        self.grant(
            owner,
            &self.service.config.client_id,
            "",
            true,
            c.scope.split_whitespace().any(|s| s == "wa:send"),
        )
        .await
    }
    pub async fn login(&self) -> Result<Response> {
        let _permit = self
            .permits
            .try_acquire()
            .map_err(|_| Error::limited("authentication capacity reached"))?;
        let state = secret();
        let verifier = secret();
        let nonce = secret();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        sqlx::query("INSERT INTO oauth_flows(hash,verifier,nonce,expires_at) VALUES($1,$2,$3,$4)")
            .bind(digest(&state))
            .bind(self.service.store.vault.seal(verifier.as_bytes())?)
            .bind(&nonce)
            .bind(Utc::now() + Duration::minutes(10))
            .execute(&self.service.store.pool)
            .await?;
        let mut u = url::Url::parse(&format!(
            "{}/protocol/openid-connect/auth",
            self.service.config.issuer
        ))
        .map_err(|_| Error::internal())?;
        u.query_pairs_mut().extend_pairs([
            ("client_id", self.service.config.client_id.as_str()),
            ("response_type", "code"),
            (
                "redirect_uri",
                &format!("{}/auth/callback", self.service.config.public_url),
            ),
            ("scope", "openid profile email wa:read wa:send"),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("kc_idp_hint", "google"),
        ]);
        let mut r = Redirect::to(u.as_str()).into_response();
        r.headers_mut().insert(
            header::SET_COOKIE,
            self.set_cookie("wu_flow", &state, 600).parse().unwrap(),
        );
        Ok(r)
    }
    pub async fn callback(&self, headers: &HeaderMap, q: Callback) -> Result<Response> {
        let _permit = self
            .permits
            .try_acquire()
            .map_err(|_| Error::limited("authentication capacity reached"))?;
        if q.code.len() > 8192 || q.state.len() > 128 {
            return Err(Error::unauthorized());
        }
        if cookie(headers, "wu_flow") != Some(q.state.as_str()) {
            return Err(Error::unauthorized());
        }
        let row = sqlx::query(
            "DELETE FROM oauth_flows WHERE hash=$1 AND expires_at>now() RETURNING verifier,nonce",
        )
        .bind(digest(&q.state))
        .fetch_optional(&self.service.store.pool)
        .await?
        .ok_or_else(Error::unauthorized)?;
        let verifier = String::from_utf8(
            self.service
                .store
                .vault
                .open(&row.get::<Vec<u8>, _>("verifier"))?,
        )
        .map_err(|_| Error::internal())?;
        let t: Tokens = self
            .http
            .post(format!(
                "{}/protocol/openid-connect/token",
                self.service.config.issuer
            ))
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", q.code.as_str()),
                ("code_verifier", &verifier),
                (
                    "redirect_uri",
                    &format!("{}/auth/callback", self.service.config.public_url),
                ),
                ("client_id", &self.service.config.client_id),
                ("client_secret", &self.service.config.client_secret),
            ])
            .send()
            .await
            .map_err(|_| Error::unauthorized())?
            .error_for_status()
            .map_err(|_| Error::unauthorized())?
            .json()
            .await
            .map_err(|_| Error::unauthorized())?;
        let id = self
            .verify(&t.id_token, &self.service.config.client_id)
            .await?;
        if id.nonce.as_deref() != Some(row.get::<String, _>("nonce").as_str()) {
            return Err(Error::unauthorized());
        }
        let access = self
            .verify(&t.access_token, &self.service.config.resource())
            .await?;
        if id.sub != access.sub {
            return Err(Error::unauthorized());
        }
        let owner = self.service.store.user(&id.sub).await?;
        let raw = secret();
        let csrf = secret();
        let mut tx = self.service.store.tenant(owner).await?;
        sqlx::query("INSERT INTO browser_sessions(hash,owner_id,tokens,expires_at,csrf) VALUES($1,$2,$3,$4,$5)").bind(digest(&raw)).bind(owner).bind(self.service.store.vault.seal(&serde_json::to_vec(&t).map_err(|_|Error::internal())?)?).bind(Utc::now()+Duration::hours(12)).bind(csrf).execute(&mut *tx).await?;
        tx.commit().await?;
        let mut r = Redirect::to("/console").into_response();
        r.headers_mut().append(
            header::SET_COOKIE,
            self.set_cookie("wu_session", &raw, 43200).parse().unwrap(),
        );
        r.headers_mut().append(
            header::SET_COOKIE,
            self.set_cookie("wu_flow", "", 0).parse().unwrap(),
        );
        Ok(r)
    }
    pub fn set_cookie(&self, name: &str, value: &str, age: u64) -> String {
        format!(
            "{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{}",
            if self.service.config.public_url.starts_with("https://") {
                "; Secure"
            } else {
                ""
            }
        )
    }
    pub async fn me(&self, headers: &HeaderMap, p: &Principal) -> Result<Json<serde_json::Value>> {
        let mut tx = self.service.store.tenant(p.owner).await?;
        let csrf: Option<String> =
            sqlx::query_scalar("SELECT csrf FROM browser_sessions WHERE owner_id=$1 AND hash=$2")
                .bind(p.owner)
                .bind(digest(cookie(headers, "wu_session").unwrap_or("")))
                .fetch_optional(&mut *tx)
                .await?;
        drop(tx);
        let access = self.service.store.workspace_access(p.owner).await?;
        Ok(Json(
            json!({"owner_id":p.owner,"csrf":csrf,"mcp_url":self.service.config.resource(),"access":access}),
        ))
    }
}
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|s| {
            s.trim()
                .split_once('=')
                .filter(|(k, _)| *k == name)
                .map(|(_, v)| v)
        })
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use axum::{Router, extract::State, routing::get};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    #[derive(Clone)]
    struct Keys {
        hits: Arc<AtomicUsize>,
        failed: Arc<AtomicBool>,
        kid: Arc<Mutex<String>>,
    }
    fn signed(auth: &Auth, kid: &str) -> String {
        let mut header = jsonwebtoken::Header::new(Algorithm::RS256);
        header.kid = Some(kid.into());
        jsonwebtoken::encode(&header,&json!({"sub":"test","aud":auth.service.config.resource(),"iss":auth.service.config.issuer,"exp":Utc::now().timestamp()+600}),&jsonwebtoken::EncodingKey::from_rsa_pem(include_bytes!("../tests/fixtures/oidc-test-key.pem")).unwrap()).unwrap()
    }
    #[tokio::test]
    async fn cache_coalesces_rotation_failures_and_unknown_key_floods() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Keys {
            hits: Arc::default(),
            failed: Arc::default(),
            kid: Arc::new(Mutex::new("whatsup-test".into())),
        };
        let app = Router::new()
            .route(
                "/protocol/openid-connect/certs",
                get(|State(s): State<Keys>| async move {
                    s.hits.fetch_add(1, Ordering::SeqCst);
                    if s.failed.load(Ordering::SeqCst) {
                        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    let mut keys: serde_json::Value =
                        serde_json::from_str(include_str!("../tests/fixtures/oidc-jwks.json"))
                            .unwrap();
                    keys["keys"][0]["kid"] = json!(s.kid.lock().await.clone());
                    Json(keys).into_response()
                }),
            )
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = crate::config::Config {
            database_url: String::new(),
            public_url: "https://example.test".into(),
            issuer: format!("http://{addr}"),
            client_id: "console".into(),
            client_secret: String::new(),
            encryption_key: [0; 32],
            data_dir: "unused".into(),
            bind: String::new(),
            requests_per_minute: 60,
            sends_hour: 20,
            sends_day: 100,
            active_account_limit: 20,
            admission_per_minute: 1200,
            auth_concurrency: 2,
            sse_per_grant: 2,
        };
        let store = crate::store::Store {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://localhost/unused")
                .unwrap(),
            vault: crate::crypto::Vault::new(&[0; 32]),
            limits: Default::default(),
        };
        let auth = Auth::new(Service { store, config });
        let token = signed(&auth, "whatsup-test");
        // Signing RSA tokens inside the flood loop can consume the entire
        // ten-second refresh throttle on a busy runner. Reuse one unknown-key
        // token so this measures cache throttling rather than signing speed.
        let unknown = signed(&auth, "unknown");
        let aud = auth.service.config.resource();
        let results =
            futures_util::future::join_all((0..32).map(|_| auth.verify(&token, &aud))).await;
        assert!(results.iter().all(Result::is_ok));
        assert_eq!(state.hits.load(Ordering::SeqCst), 1);
        for _ in 0..100 {
            assert!(auth.verify(&unknown, &aud).await.is_err());
        }
        assert_eq!(state.hits.load(Ordering::SeqCst), 1);
        *state.kid.lock().await = "rotated".into();
        auth.keys.lock().await.last_attempt = Some(Instant::now() - StdDuration::from_secs(11));
        assert!(auth.verify(&signed(&auth, "rotated"), &aud).await.is_ok());
        assert_eq!(state.hits.load(Ordering::SeqCst), 2);
        {
            let mut c = auth.keys.lock().await;
            c.refreshed = Some(Instant::now() - StdDuration::from_secs(301));
            c.last_attempt = Some(Instant::now() - StdDuration::from_secs(11));
        }
        state.failed.store(true, Ordering::SeqCst);
        let token = signed(&auth, "rotated");
        let results =
            futures_util::future::join_all((0..32).map(|_| auth.verify(&token, &aud))).await;
        assert!(results.iter().all(Result::is_err));
        assert_eq!(state.hits.load(Ordering::SeqCst), 3);
        assert!(auth.verify(&"x".repeat(16385), &aud).await.is_err());
        assert!(auth.verify("a.b", &aud).await.is_err());
        assert_eq!(state.hits.load(Ordering::SeqCst), 3);
        state.failed.store(false, Ordering::SeqCst);
        auth.keys.lock().await.last_attempt = Some(Instant::now() - StdDuration::from_secs(11));
        assert!(auth.verify(&token, &aud).await.is_ok());
        let _permits = auth.permits.acquire_many(2).await.unwrap();
        assert_eq!(
            auth.authenticate(&HeaderMap::new(), true, false)
                .await
                .err()
                .unwrap()
                .status,
            axum::http::StatusCode::TOO_MANY_REQUESTS
        );
        server.abort();
    }
}
