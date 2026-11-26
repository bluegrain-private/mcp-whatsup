//! Cryptographic negative tests use an intentionally public, test-only signing key.
use axum::{Json, Router, routing::get};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};
use whatsup::{auth::Auth, config::Config, crypto::Vault, service::Service, store::Store};
async fn auth() -> (Auth, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/realms/test/protocol/openid-connect/certs",
        get(|| async {
            Json(serde_json::from_str::<Value>(include_str!("fixtures/oidc-jwks.json")).unwrap())
        }),
    );
    let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let config = Config {
        database_url: String::new(),
        public_url: "https://whatsup.example".into(),
        issuer: format!("http://{addr}/realms/test"),
        client_id: "console".into(),
        client_secret: "unused".into(),
        encryption_key: [0; 32],
        data_dir: "unused".into(),
        bind: String::new(),
        requests_per_minute: 60,
        sends_hour: 20,
        sends_day: 100,
        active_account_limit: 20,
        admission_per_minute: 1200,
        auth_concurrency: 32,
        sse_per_grant: 2,
    };
    let store = Store {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .unwrap(),
        vault: Vault::new(&[0; 32]),
        limits: Default::default(),
    };
    (Auth::new(Service { store, config }), server)
}
fn token(claims: &Value, alg: Algorithm, kid: &str) -> String {
    let mut h = Header::new(alg);
    h.kid = Some(kid.into());
    encode(
        &h,
        claims,
        &EncodingKey::from_rsa_pem(include_bytes!("fixtures/oidc-test-key.pem")).unwrap(),
    )
    .unwrap()
}
#[tokio::test]
async fn issuer_audience_expiry_signature_and_algorithm_are_enforced() {
    let (auth, server) = auth().await;
    let resource = auth.service.config.resource();
    let claims = json!({"sub":"owner-subject","azp":"test-connector","scope":"wa:read","iss":auth.service.config.issuer,"aud":resource,"exp":chrono::Utc::now().timestamp()+60});
    let valid = token(&claims, Algorithm::RS256, "whatsup-test");
    assert_eq!(
        auth.verify(&valid, &resource).await.unwrap().sub,
        "owner-subject"
    );
    assert!(
        auth.verify(&valid, "https://wrong.example/mcp")
            .await
            .is_err()
    );
    for (field, value) in [
        ("iss", json!("https://wrong.example")),
        ("exp", json!(chrono::Utc::now().timestamp() - 60)),
        ("aud", json!("other")),
    ] {
        let mut modified = claims.clone();
        modified[field] = value;
        assert!(
            auth.verify(
                &token(&modified, Algorithm::RS256, "whatsup-test"),
                &resource
            )
            .await
            .is_err(),
            "{field}"
        );
    }
    assert!(
        auth.verify(&token(&claims, Algorithm::RS512, "whatsup-test"), &resource)
            .await
            .is_err()
    );
    assert!(
        auth.verify(&token(&claims, Algorithm::RS256, "unknown-key"), &resource)
            .await
            .is_err()
    );
    let mut signature = valid.into_bytes();
    let n = signature.len();
    signature[n - 5] = if signature[n - 5] == b'A' { b'B' } else { b'A' };
    assert!(
        auth.verify(std::str::from_utf8(&signature).unwrap(), &resource)
            .await
            .is_err()
    );
    server.abort();
}
