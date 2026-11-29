//! Isolated Stripe protocol fixtures; no provider credentials or real charges.
use async_trait::async_trait;
use axum::http::StatusCode;
use reqwest::Method;
use serde_json::{Value, json};
use sqlx::Row;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;
use whatsup::{
    billing::{Billing, Settings, Stripe},
    error::{Error, Result},
    model::Principal,
    store::Store,
};

#[derive(Default)]
struct State {
    customers: HashMap<Uuid, Value>,
    sessions: HashMap<Uuid, Value>,
    customer_calls: Vec<Uuid>,
    checkout_calls: Vec<(Uuid, Value)>,
    portal_customers: Vec<String>,
    lose_customer: bool,
    lose_checkout: bool,
    wrong_price: bool,
    live_price: bool,
    unsafe_portal: bool,
    subscriptions: Vec<Value>,
}
#[derive(Default)]
struct Fake(Mutex<State>);
#[async_trait]
impl Stripe for Fake {
    async fn request(
        &self,
        method: Method,
        path: &str,
        parameters: &[(String, String)],
        key: Option<Uuid>,
    ) -> Result<Value> {
        let mut s = self.0.lock().unwrap();
        let p: Value =
            serde_json::to_value(parameters.iter().cloned().collect::<HashMap<_, _>>()).unwrap();
        match (method, path) {
            (Method::GET, "prices/price_test") => Ok(
                json!({"id":"price_test","livemode":s.live_price,"active":true,"currency":"usd","unit_amount":if s.wrong_price {2000}else{1000},"billing_scheme":"per_unit","recurring":{"interval":"month","interval_count":1,"usage_type":"licensed"}}),
            ),
            (Method::POST, "customers") => {
                let key = key.unwrap();
                s.customer_calls.push(key);
                let customer = s
                    .customers
                    .entry(key)
                    .or_insert_with(
                        || json!({"id":format!("cus_{}",key.simple()),"livemode":false}),
                    )
                    .clone();
                if std::mem::take(&mut s.lose_customer) {
                    return Err(Error::internal());
                }
                Ok(customer)
            }
            (Method::GET, "subscriptions") => Ok(json!({"data":s.subscriptions,"has_more":false})),
            (Method::POST, "checkout/sessions") => {
                let key = key.unwrap();
                s.checkout_calls.push((key, p.clone()));
                let session = s.sessions.entry(key).or_insert_with(||json!({"id":format!("cs_test_{}",key.simple()),"livemode":false,"mode":"subscription","customer":p["customer"],"client_reference_id":p["client_reference_id"],"status":"open","url":"https://checkout.stripe.com/c/pay/test"})).clone();
                if std::mem::take(&mut s.lose_checkout) {
                    return Err(Error::internal());
                }
                Ok(session)
            }
            (Method::GET, p) if p.starts_with("checkout/sessions/") => Ok(s
                .sessions
                .values()
                .find(|v| v["id"].as_str() == p.strip_prefix("checkout/sessions/"))
                .unwrap()
                .clone()),
            (Method::GET, "billing_portal/configurations/bpc_test") => Ok(
                json!({"id":"bpc_test","livemode":false,"active":true,"features":{"subscription_update":{"enabled":s.unsafe_portal},"subscription_cancel":{"enabled":true,"mode":"at_period_end"}}}),
            ),
            (Method::POST, "billing_portal/sessions") => {
                let customer = p["customer"].as_str().unwrap().to_owned();
                s.portal_customers.push(customer.clone());
                Ok(
                    json!({"customer":customer,"livemode":false,"url":"https://billing.stripe.com/p/session/test"}),
                )
            }
            _ => panic!("unexpected Stripe request: {path}"),
        }
    }
}
struct Fixture {
    admin: Store,
    app: Store,
    p: Principal,
    fake: Arc<Fake>,
    billing: Billing,
}
async fn fixture() -> Fixture {
    let url = std::env::var("TEST_DATABASE_URL").expect("disposable TEST_DATABASE_URL");
    let admin = Store::connect(&url, &[7; 32]).await.unwrap();
    sqlx::migrate::Migrator::new(std::path::Path::new("migrations"))
        .await
        .unwrap()
        .run(&admin.pool)
        .await
        .unwrap();
    sqlx::raw_sql("DO $$ BEGIN IF NOT EXISTS(SELECT 1 FROM pg_roles WHERE rolname='whatsup_billing_test_api') THEN CREATE ROLE whatsup_billing_test_api LOGIN PASSWORD 'local-test-only' NOSUPERUSER NOBYPASSRLS; END IF; END $$; GRANT USAGE ON SCHEMA public TO whatsup_billing_test_api; GRANT SELECT,INSERT,UPDATE ON ALL TABLES IN SCHEMA public TO whatsup_billing_test_api; REVOKE INSERT,UPDATE,DELETE ON workspace_access FROM whatsup_billing_test_api;").execute(&admin.pool).await.unwrap();
    let mut u = url::Url::parse(&url).unwrap();
    u.set_username("whatsup_billing_test_api").unwrap();
    u.set_password(Some("local-test-only")).unwrap();
    let app = Store::connect(u.as_str(), &[7; 32]).await.unwrap();
    let owner = admin.user(&Uuid::new_v4().to_string()).await.unwrap();
    let grant = Uuid::new_v4();
    sqlx::query("INSERT INTO grants(id,owner_id,client_id,label) VALUES($1,$2,$3,'billing test')")
        .bind(grant)
        .bind(owner)
        .bind(grant.to_string())
        .execute(&admin.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE workspace_access SET trial_started_at=now()-interval '8 days' WHERE owner_id=$1",
    )
    .bind(owner)
    .execute(&admin.pool)
    .await
    .unwrap();
    let p = Principal {
        owner,
        grant,
        console: true,
        write_scope: false,
    };
    let fake = Arc::new(Fake::default());
    let billing = Billing::with_provider(
        app.clone(),
        "https://whatsup.example".into(),
        settings(),
        fake.clone(),
    );
    Fixture {
        admin,
        app,
        p,
        fake,
        billing,
    }
}
fn settings() -> Settings {
    Settings::test(
        "sk_test_fixture".into(),
        "price_test".into(),
        "bpc_test".into(),
    )
    .unwrap()
}

#[test]
fn live_keys_and_incomplete_configuration_are_rejected() {
    assert!(
        Settings::test(
            "sk_live_secret".into(),
            "price_test".into(),
            "bpc_test".into()
        )
        .is_err()
    );
    assert!(Settings::test("sk_test_secret".into(), "".into(), "bpc_test".into()).is_err());
    assert!(
        Settings::test(
            "sk_test_secret".into(),
            "price_test".into(),
            "../portal".into()
        )
        .is_err()
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn checkout_concurrency_reuses_one_session_and_does_not_grant_access() {
    let f = fixture().await;
    let (a, b) = tokio::join!(f.billing.checkout(&f.p, 2), f.billing.checkout(&f.p, 2));
    assert_eq!(a.unwrap(), b.unwrap());
    assert_eq!(f.fake.0.lock().unwrap().customers.len(), 1);
    assert_eq!(f.fake.0.lock().unwrap().sessions.len(), 1);
    assert_eq!(
        f.billing.checkout(&f.p, 1).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    {
        let state = f.fake.0.lock().unwrap();
        let (_, p) = &state.checkout_calls[0];
        assert_eq!(p["line_items[0][price]"], "price_test");
        assert_eq!(p["line_items[0][quantity]"], "2");
        assert_eq!(
            p["success_url"],
            "https://whatsup.example/billing?checkout=returned"
        );
    }
    let access = f.app.workspace_access(f.p.owner).await.unwrap();
    assert!(access.expired());
    assert!(access.paid_until.is_none());
    let mut tx = f.app.tenant(f.p.owner).await.unwrap();
    assert!(
        sqlx::query(
            "UPDATE workspace_access SET paid_until=now()+interval '1 month' WHERE owner_id=$1"
        )
        .bind(f.p.owner)
        .execute(&mut *tx)
        .await
        .is_err()
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn lost_responses_reuse_persisted_customer_and_checkout_keys_after_reopening() {
    let f = fixture().await;
    f.fake.0.lock().unwrap().lose_customer = true;
    assert!(f.billing.checkout(&f.p, 1).await.is_err());
    f.fake.0.lock().unwrap().lose_checkout = true;
    assert!(f.billing.checkout(&f.p, 1).await.is_err());
    let reopened = Billing::with_provider(
        f.app.clone(),
        "https://whatsup.example".into(),
        settings(),
        f.fake.clone(),
    );
    assert!(reopened.checkout(&f.p, 1).await.is_ok());
    let s = f.fake.0.lock().unwrap();
    assert_eq!(s.customer_calls.len(), 2);
    assert_eq!(s.customer_calls[0], s.customer_calls[1]);
    assert_eq!(s.checkout_calls.len(), 2);
    assert_eq!(s.checkout_calls[0], s.checkout_calls[1]);
    assert_eq!(s.customers.len(), 1);
    assert_eq!(s.sessions.len(), 1);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn uncertain_attempts_older_than_provider_idempotency_window_need_reconciliation() {
    let f = fixture().await;
    f.fake.0.lock().unwrap().lose_customer = true;
    assert!(f.billing.checkout(&f.p, 1).await.is_err());
    sqlx::query("UPDATE billing_workspaces SET customer_started_at=now()-interval '24 hours' WHERE owner_id=$1").bind(f.p.owner).execute(&f.admin.pool).await.unwrap();
    assert_eq!(
        f.billing.checkout(&f.p, 1).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    assert_eq!(f.fake.0.lock().unwrap().customer_calls.len(), 1);
    let f = fixture().await;
    f.fake.0.lock().unwrap().lose_checkout = true;
    assert!(f.billing.checkout(&f.p, 1).await.is_err());
    sqlx::query("UPDATE billing_workspaces SET checkout_started_at=now()-interval '24 hours' WHERE owner_id=$1").bind(f.p.owner).execute(&f.admin.pool).await.unwrap();
    assert_eq!(
        f.billing.checkout(&f.p, 1).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    assert_eq!(f.fake.0.lock().unwrap().checkout_calls.len(), 1);
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn only_provider_confirmed_expiry_allows_a_new_session_and_completion_is_terminal() {
    let f = fixture().await;
    f.billing.checkout(&f.p, 1).await.unwrap();
    f.fake
        .0
        .lock()
        .unwrap()
        .sessions
        .values_mut()
        .next()
        .unwrap()["status"] = json!("expired");
    f.billing.checkout(&f.p, 2).await.unwrap();
    assert_eq!(f.fake.0.lock().unwrap().sessions.len(), 2);
    let id: String =
        sqlx::query_scalar("SELECT session_id FROM billing_workspaces WHERE owner_id=$1")
            .bind(f.p.owner)
            .fetch_one(&f.admin.pool)
            .await
            .unwrap();
    for v in f.fake.0.lock().unwrap().sessions.values_mut() {
        if v["id"] == id {
            v["status"] = json!("complete");
            v["subscription"] = json!(format!("sub_{}", f.p.owner.simple()));
        }
    }
    assert_eq!(
        f.billing.checkout(&f.p, 2).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    let sub: String =
        sqlx::query_scalar("SELECT subscription_id FROM billing_workspaces WHERE owner_id=$1")
            .bind(f.p.owner)
            .fetch_one(&f.admin.pool)
            .await
            .unwrap();
    assert_eq!(sub, format!("sub_{}", f.p.owner.simple()));
    assert!(
        f.app
            .workspace_access(f.p.owner)
            .await
            .unwrap()
            .paid_until
            .is_none()
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn wrong_prices_live_objects_and_existing_subscriptions_fail_closed() {
    let f = fixture().await;
    f.fake.0.lock().unwrap().wrong_price = true;
    assert!(f.billing.checkout(&f.p, 1).await.is_err());
    {
        let mut s = f.fake.0.lock().unwrap();
        s.wrong_price = false;
        s.live_price = true;
    }
    assert!(f.billing.checkout(&f.p, 1).await.is_err());
    assert!(f.fake.0.lock().unwrap().customers.is_empty());
    {
        let mut s = f.fake.0.lock().unwrap();
        s.live_price = false;
        s.subscriptions = vec![json!({"livemode":false,"status":"active"})];
    }
    assert_eq!(
        f.billing.checkout(&f.p, 1).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    assert!(f.fake.0.lock().unwrap().sessions.is_empty());
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn workspace_isolation_console_authorization_and_portal_customer_are_enforced() {
    let f = fixture().await;
    assert_eq!(
        f.billing.portal(&f.p).await.unwrap_err().status,
        StatusCode::NOT_FOUND
    );
    let mut agent = f.p.clone();
    agent.console = false;
    assert_eq!(
        f.billing.checkout(&agent, 1).await.unwrap_err().status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.billing.portal(&agent).await.unwrap_err().status,
        StatusCode::FORBIDDEN
    );
    assert!(f.billing.checkout(&f.p, 0).await.is_err());
    assert!(f.billing.checkout(&f.p, 4).await.is_err());
    f.billing.checkout(&f.p, 1).await.unwrap();
    assert!(f.billing.portal(&f.p).await.is_ok());
    let owner = f.admin.user(&Uuid::new_v4().to_string()).await.unwrap();
    let mut tx = f.app.tenant(owner).await.unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM billing_workspaces WHERE owner_id=$1")
            .bind(f.p.owner)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(count, 0);
    assert!(
        sqlx::query("INSERT INTO billing_workspaces(owner_id,customer_key) VALUES($1,$2)")
            .bind(f.p.owner)
            .bind(Uuid::new_v4())
            .execute(&mut *tx)
            .await
            .is_err()
    );
    let row = sqlx::query("SELECT customer_id FROM billing_workspaces WHERE owner_id=$1")
        .bind(f.p.owner)
        .fetch_one(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(
        f.fake.0.lock().unwrap().portal_customers,
        vec![row.get::<String, _>("customer_id")]
    );
    f.fake.0.lock().unwrap().unsafe_portal = true;
    assert!(f.billing.portal(&f.p).await.is_err());
    sqlx::query("UPDATE grants SET revoked_at=now() WHERE id=$1")
        .bind(f.p.grant)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(
        f.billing.portal(&f.p).await.unwrap_err().status,
        StatusCode::FORBIDDEN
    );
}
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn saved_sessions_reject_foreign_customers_live_mode_and_untrusted_redirects() {
    let f = fixture().await;
    f.billing.checkout(&f.p, 1).await.unwrap();
    let original = f
        .fake
        .0
        .lock()
        .unwrap()
        .sessions
        .values()
        .next()
        .unwrap()
        .clone();
    for (field, value) in [
        ("customer", json!("cus_someoneelse")),
        ("livemode", json!(true)),
        (
            "url",
            json!("https://checkout.stripe.com.attacker.example/pay"),
        ),
    ] {
        {
            let mut state = f.fake.0.lock().unwrap();
            let session = state.sessions.values_mut().next().unwrap();
            *session = original.clone();
            session[field] = value;
        }
        assert!(f.billing.checkout(&f.p, 1).await.is_err());
    }
    assert_eq!(f.fake.0.lock().unwrap().sessions.len(), 1);
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn trial_and_account_counts_are_checked_before_checkout() {
    let f = fixture().await;
    sqlx::query("UPDATE workspace_access SET trial_started_at=NULL WHERE owner_id=$1")
        .bind(f.p.owner)
        .execute(&f.admin.pool)
        .await
        .unwrap();
    assert_eq!(
        f.billing.checkout(&f.p, 1).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    sqlx::query(
        "UPDATE workspace_access SET trial_started_at=now()-interval '8 days' WHERE owner_id=$1",
    )
    .bind(f.p.owner)
    .execute(&f.admin.pool)
    .await
    .unwrap();
    for _ in 0..2 {
        sqlx::query("INSERT INTO accounts(id,owner_id,expected_phone) VALUES($1,$2,$3)")
            .bind(Uuid::new_v4())
            .bind(f.p.owner)
            .bind(format!(
                "+1809{}",
                &Uuid::new_v4().as_u128().to_string()[..7]
            ))
            .execute(&f.admin.pool)
            .await
            .unwrap();
    }
    assert_eq!(
        f.billing.checkout(&f.p, 1).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    assert!(f.fake.0.lock().unwrap().sessions.is_empty());
}
