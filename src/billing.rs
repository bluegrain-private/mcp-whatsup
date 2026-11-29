//! Explicitly configured Stripe test checkout. No entitlement writer or live mode.
use crate::{
    error::{Error, Result},
    model::Principal,
    store::Store,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use reqwest::Method;
use serde_json::{Value, json};
use sqlx::Row;
use std::{env, sync::Arc};
use uuid::Uuid;

const API_VERSION: &str = "2025-06-30.basil";

pub struct Settings {
    secret: String,
    price: String,
    portal: String,
}
impl Settings {
    pub fn test(secret: String, price: String, portal: String) -> anyhow::Result<Self> {
        anyhow::ensure!(
            identifier(&secret, "sk_test_")
                && identifier(&price, "price_")
                && identifier(&portal, "bpc_"),
            "Stripe test key, Price ID and portal configuration are required; live billing is unavailable"
        );
        Ok(Self {
            secret,
            price,
            portal,
        })
    }
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        match env::var("BILLING_MODE").as_deref().unwrap_or("disabled") {
            "disabled" => Ok(None),
            "stripe_test" => Ok(Some(Self::test(
                env::var("STRIPE_TEST_SECRET_KEY").unwrap_or_default(),
                env::var("STRIPE_TEST_PRICE_ID").unwrap_or_default(),
                env::var("STRIPE_TEST_PORTAL_CONFIGURATION").unwrap_or_default(),
            )?)),
            _ => anyhow::bail!(
                "BILLING_MODE must be disabled or stripe_test; live billing is unavailable"
            ),
        }
    }
}
fn identifier(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
        && value.len() > prefix.len()
        && value.len() < 255
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

#[async_trait]
pub trait Stripe: Send + Sync {
    async fn request(
        &self,
        method: Method,
        path: &str,
        parameters: &[(String, String)],
        key: Option<Uuid>,
    ) -> Result<Value>;
}
struct HttpStripe {
    client: reqwest::Client,
    secret: String,
}
#[async_trait]
impl Stripe for HttpStripe {
    async fn request(
        &self,
        method: Method,
        path: &str,
        parameters: &[(String, String)],
        key: Option<Uuid>,
    ) -> Result<Value> {
        let mut request = self
            .client
            .request(method.clone(), format!("https://api.stripe.com/v1/{path}"))
            .basic_auth(&self.secret, Some(""))
            .header("Stripe-Version", API_VERSION);
        request = if method == Method::GET {
            request.query(parameters)
        } else {
            request.form(parameters)
        };
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key.to_string());
        }
        // Never log provider bodies, bearer URLs, credentials or request parameters.
        let mut response = request
            .send()
            .await
            .map_err(|_| provider_error())?
            .error_for_status()
            .map_err(|_| provider_error())?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| provider_error())? {
            if bytes.len() + chunk.len() > 262144 {
                return Err(provider_error());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| provider_error())
    }
}
fn provider_error() -> Error {
    Error { status: axum::http::StatusCode::BAD_GATEWAY, message: "Test billing provider unavailable or configuration invalid. Retry the same request; contact the operator if it persists.".into() }
}
fn test_object(v: &Value) -> Result<()> {
    if v["livemode"] != false {
        return Err(provider_error());
    }
    Ok(())
}
fn object_id(v: &Value, prefix: &str) -> Result<String> {
    v["id"]
        .as_str()
        .filter(|s| identifier(s, prefix))
        .map(str::to_owned)
        .ok_or_else(provider_error)
}
fn redirect_url(v: &Value, host: &str) -> Result<String> {
    let raw = v["url"].as_str().ok_or_else(provider_error)?;
    let u = url::Url::parse(raw).map_err(|_| provider_error())?;
    if u.scheme() != "https"
        || u.host_str() != Some(host)
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
    {
        return Err(provider_error());
    }
    Ok(raw.to_owned())
}
fn retry_window(started: DateTime<Utc>) -> Result<()> {
    // Stripe may prune idempotency keys after 24 hours. Never turn an old,
    // unacknowledged attempt into a new customer/subscription automatically.
    if started < Utc::now() - Duration::hours(23) {
        return Err(Error::conflict(
            "Billing attempt needs operator reconciliation before another checkout can be created",
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub struct Billing {
    store: Store,
    public_url: String,
    settings: Arc<Settings>,
    stripe: Arc<dyn Stripe>,
}
impl Billing {
    pub fn new(store: Store, public_url: String, settings: Settings) -> anyhow::Result<Self> {
        let stripe = HttpStripe {
            secret: settings.secret.clone(),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        };
        Ok(Self::with_provider(
            store,
            public_url,
            settings,
            Arc::new(stripe),
        ))
    }
    pub fn with_provider(
        store: Store,
        public_url: String,
        settings: Settings,
        stripe: Arc<dyn Stripe>,
    ) -> Self {
        Self {
            store,
            public_url,
            settings: Arc::new(settings),
            stripe,
        }
    }
    async fn authorize(&self, p: &Principal) -> Result<()> {
        if !p.console {
            return Err(Error::denied());
        }
        self.store.check_grant(p, false).await
    }
    pub async fn describe(&self, owner: Uuid, access: &mut Value) -> Result<()> {
        let mut tx = self.store.tenant(owner).await?;
        let portal: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM billing_workspaces WHERE owner_id=$1 AND customer_id IS NOT NULL)")
            .bind(owner).fetch_one(&mut *tx).await?;
        access["checkout_available"] = json!(access["state"] == "expired");
        access["billing_test_mode"] = json!(true);
        access["portal_available"] = json!(portal);
        Ok(())
    }
    async fn customer(&self, owner: Uuid) -> Result<String> {
        // Persist the random key BEFORE the first external side effect.
        let mut tx = self.store.tenant(owner).await?;
        sqlx::query("INSERT INTO billing_workspaces(owner_id,customer_key) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(owner).bind(Uuid::new_v4()).execute(&mut *tx).await?;
        tx.commit().await?;
        let mut tx = self.store.tenant(owner).await?;
        let row = sqlx::query("SELECT * FROM billing_workspaces WHERE owner_id=$1 FOR UPDATE")
            .bind(owner)
            .fetch_one(&mut *tx)
            .await?;
        if let Some(id) = row.get::<Option<String>, _>("customer_id") {
            return Ok(id);
        }
        retry_window(row.get("customer_started_at"))?;
        let customer = self
            .stripe
            .request(
                Method::POST,
                "customers",
                &[("metadata[workspace_id]".into(), owner.to_string())],
                Some(row.get("customer_key")),
            )
            .await?;
        test_object(&customer)?;
        let id = object_id(&customer, "cus_")?;
        sqlx::query("UPDATE billing_workspaces SET customer_id=$2 WHERE owner_id=$1")
            .bind(owner)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(id)
    }
    pub async fn checkout(&self, p: &Principal, quantity: u8) -> Result<Value> {
        self.authorize(p).await?;
        if !(1..=3).contains(&quantity) {
            return Err(Error::bad("Choose one to three account slots"));
        }
        if !self.store.workspace_access(p.owner).await?.expired() {
            return Err(Error::conflict(
                "Checkout is available after the workspace trial ends",
            ));
        }
        let price = self
            .stripe
            .request(
                Method::GET,
                &format!("prices/{}", self.settings.price),
                &[],
                None,
            )
            .await?;
        test_object(&price)?;
        if price["id"] != self.settings.price
            || price["active"] != true
            || price["currency"] != "usd"
            || price["unit_amount"] != 1000
            || price["billing_scheme"] != "per_unit"
            || price["recurring"]["interval"] != "month"
            || price["recurring"]["interval_count"] != 1
            || price["recurring"]["usage_type"] != "licensed"
            || !price["transform_quantity"].is_null()
            || !price["recurring"]["trial_period_days"].is_null()
        {
            return Err(provider_error());
        }
        let customer = self.customer(p.owner).await?;
        loop {
            let mut tx = self.store.tenant(p.owner).await?;
            let row = sqlx::query("SELECT * FROM billing_workspaces WHERE owner_id=$1 FOR UPDATE")
                .bind(p.owner)
                .fetch_one(&mut *tx)
                .await?;
            // Serialize slot selection with account creation/removal's owner lock.
            sqlx::query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
                .bind(p.owner)
                .fetch_one(&mut *tx)
                .await?;
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM accounts WHERE owner_id=$1 AND desired_state='active'",
            )
            .bind(p.owner)
            .fetch_one(&mut *tx)
            .await?;
            if count > i64::from(quantity) {
                return Err(Error::conflict(
                    "Choose enough slots for the workspace's linked accounts",
                ));
            }
            if row.get::<Option<String>, _>("subscription_id").is_some() {
                return Err(Error::conflict(
                    "A completed checkout already exists; use the billing portal",
                ));
            }
            let mut expired = false;
            if let Some(id) = row.get::<Option<String>, _>("session_id") {
                let session = self
                    .stripe
                    .request(Method::GET, &format!("checkout/sessions/{id}"), &[], None)
                    .await?;
                test_object(&session)?;
                if session["customer"] != customer
                    || session["client_reference_id"] != p.owner.to_string()
                    || session["mode"] != "subscription"
                    || session["id"] != id
                {
                    return Err(provider_error());
                }
                match session["status"].as_str() {
                    Some("complete") => {
                        let subscription = session["subscription"]
                            .as_str()
                            .filter(|s| identifier(s, "sub_"))
                            .ok_or_else(provider_error)?;
                        sqlx::query(
                            "UPDATE billing_workspaces SET subscription_id=$2 WHERE owner_id=$1",
                        )
                        .bind(p.owner)
                        .bind(subscription)
                        .execute(&mut *tx)
                        .await?;
                        tx.commit().await?;
                        return Err(Error::conflict(
                            "Checkout completed in test mode; paid activation is not available",
                        ));
                    }
                    Some("open") => {
                        if row.get::<Option<i32>, _>("checkout_quantity")
                            != Some(i32::from(quantity))
                        {
                            return Err(Error::conflict(
                                "An existing checkout uses another slot count; complete or expire it before changing slots",
                            ));
                        }
                        return Ok(
                            json!({"url":redirect_url(&session, "checkout.stripe.com")?,"test_mode":true}),
                        );
                    }
                    Some("expired") => expired = true,
                    _ => return Err(provider_error()),
                }
            }
            let subscriptions = self
                .stripe
                .request(
                    Method::GET,
                    "subscriptions",
                    &[
                        ("customer".into(), customer.clone()),
                        ("status".into(), "all".into()),
                        ("limit".into(), "100".into()),
                    ],
                    None,
                )
                .await?;
            let data = subscriptions["data"]
                .as_array()
                .ok_or_else(provider_error)?;
            if subscriptions["has_more"] != false {
                return Err(provider_error());
            }
            for subscription in data {
                test_object(subscription)?;
                if !matches!(
                    subscription["status"].as_str(),
                    Some("canceled" | "incomplete_expired")
                ) {
                    return Err(Error::conflict(
                        "An existing subscription needs reconciliation; use the billing portal",
                    ));
                }
            }
            if expired || row.get::<Option<Uuid>, _>("checkout_key").is_none() {
                let parameters = vec![
                    ("customer".to_owned(), customer.clone()),
                    ("client_reference_id".into(), p.owner.to_string()),
                    ("metadata[workspace_id]".into(), p.owner.to_string()),
                    (
                        "subscription_data[metadata][workspace_id]".into(),
                        p.owner.to_string(),
                    ),
                    ("mode".into(), "subscription".into()),
                    ("line_items[0][price]".into(), self.settings.price.clone()),
                    ("line_items[0][quantity]".into(), quantity.to_string()),
                    (
                        "success_url".into(),
                        format!("{}/billing?checkout=returned", self.public_url),
                    ),
                    (
                        "cancel_url".into(),
                        format!("{}/billing?checkout=cancelled", self.public_url),
                    ),
                ];
                sqlx::query("UPDATE billing_workspaces SET checkout_key=$2,checkout_quantity=$3,checkout_parameters=$4,checkout_started_at=clock_timestamp(),session_id=NULL WHERE owner_id=$1")
                    .bind(p.owner).bind(Uuid::new_v4()).bind(i32::from(quantity)).bind(json!(parameters)).execute(&mut *tx).await?;
                tx.commit().await?;
                continue;
            }
            if row.get::<i32, _>("checkout_quantity") != i32::from(quantity) {
                return Err(Error::conflict(
                    "Retry the original slot count until its checkout is reconciled",
                ));
            }
            retry_window(row.get("checkout_started_at"))?;
            let parameters: Vec<(String, String)> =
                serde_json::from_value(row.get("checkout_parameters"))
                    .map_err(|_| Error::internal())?;
            let session = self
                .stripe
                .request(
                    Method::POST,
                    "checkout/sessions",
                    &parameters,
                    Some(row.get("checkout_key")),
                )
                .await?;
            test_object(&session)?;
            let id = object_id(&session, "cs_test_")?;
            if session["customer"] != customer
                || session["mode"] != "subscription"
                || session["client_reference_id"] != p.owner.to_string()
            {
                return Err(provider_error());
            }
            sqlx::query("UPDATE billing_workspaces SET session_id=$2 WHERE owner_id=$1")
                .bind(p.owner)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            // Save the provider identifier even if validation of its redirect fails.
            tx.commit().await?;
            return Ok(
                json!({"url":redirect_url(&session,"checkout.stripe.com")?,"test_mode":true}),
            );
        }
    }
    pub async fn portal(&self, p: &Principal) -> Result<Value> {
        self.authorize(p).await?;
        let mut tx = self.store.tenant(p.owner).await?;
        let customer: Option<String> =
            sqlx::query_scalar("SELECT customer_id FROM billing_workspaces WHERE owner_id=$1")
                .bind(p.owner)
                .fetch_optional(&mut *tx)
                .await?
                .flatten();
        let customer = customer.ok_or_else(Error::missing)?;
        let config = self
            .stripe
            .request(
                Method::GET,
                &format!("billing_portal/configurations/{}", self.settings.portal),
                &[],
                None,
            )
            .await?;
        test_object(&config)?;
        if config["id"] != self.settings.portal
            || config["active"] != true
            || config["features"]["subscription_update"]["enabled"] != false
            || config["features"]["subscription_cancel"]["enabled"] != true
            || config["features"]["subscription_cancel"]["mode"] != "at_period_end"
        {
            return Err(provider_error());
        }
        let session = self
            .stripe
            .request(
                Method::POST,
                "billing_portal/sessions",
                &[
                    ("customer".into(), customer.clone()),
                    ("configuration".into(), self.settings.portal.clone()),
                    ("return_url".into(), format!("{}/billing", self.public_url)),
                ],
                Some(Uuid::new_v4()),
            )
            .await?;
        test_object(&session)?;
        if session["customer"] != customer {
            return Err(provider_error());
        }
        Ok(json!({"url":redirect_url(&session,"billing.stripe.com")?,"test_mode":true}))
    }
}
