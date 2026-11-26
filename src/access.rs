//! Workspace trial/paid access is checked server-side, independently of grants.
use crate::{
    error::{Error, Result},
    store::Store,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceAccess {
    pub state: String,
    pub trial_started_at: Option<DateTime<Utc>>,
    pub trial_ends_at: Option<DateTime<Utc>>,
    pub paid_until: Option<DateTime<Utc>>,
    pub server_time: DateTime<Utc>,
    pub trial_days: u8,
    pub card_required: bool,
    pub checkout_available: bool,
    pub unit_amount_cents: i64,
    pub currency: &'static str,
    pub billing_interval: &'static str,
    pub linked_accounts: i64,
    pub monthly_subtotal_cents: i64,
}
impl WorkspaceAccess {
    pub fn expired(&self) -> bool {
        self.state == "expired"
    }
}
impl Store {
    pub async fn workspace_access(&self, owner: Uuid) -> Result<WorkspaceAccess> {
        let mut tx = self.tenant(owner).await?;
        let r=sqlx::query("SELECT trial_started_at,trial_started_at+interval '168 hours' trial_ends_at,paid_until,clock_timestamp() server_time,(SELECT count(*) FROM accounts WHERE owner_id=$1 AND desired_state='active' AND phone IS NOT NULL) linked_accounts FROM workspace_access WHERE owner_id=$1").bind(owner).fetch_optional(&mut *tx).await?.ok_or_else(Error::denied)?;
        let started: Option<DateTime<Utc>> = r.get("trial_started_at");
        let ends: Option<DateTime<Utc>> = r.get("trial_ends_at");
        let paid: Option<DateTime<Utc>> = r.get("paid_until");
        let now = r.get("server_time");
        let linked_accounts: i64 = r.get("linked_accounts");
        Ok(WorkspaceAccess {
            state: if paid.is_some_and(|t| t > now) {
                "paid"
            } else if ends.is_some_and(|t| t > now) {
                "trial"
            } else if started.is_none() {
                "not_started"
            } else {
                "expired"
            }
            .into(),
            trial_started_at: started,
            trial_ends_at: ends,
            paid_until: paid,
            server_time: now,
            trial_days: 7,
            card_required: false,
            checkout_available: false,
            unit_amount_cents: 1000,
            currency: "USD",
            billing_interval: "month",
            linked_accounts,
            monthly_subtotal_cents: linked_accounts * 1000,
        })
    }
    pub async fn require_workspace_access(&self, owner: Uuid) -> Result<()> {
        if self.workspace_access(owner).await?.expired() {
            return Err(Error::trial_expired());
        }
        Ok(())
    }
    /// Supervisor-only maintenance. Never requeue an uncertain send on expiry or
    /// future payment activation; only genuinely queued work is cancelled.
    pub async fn cancel_expired_workspace_work(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE outbox o SET state='cancelled',payload='{}',updated_at=now(),receipt=receipt || jsonb_build_object('reason','trial_expired') FROM workspace_access w WHERE o.owner_id=w.owner_id AND o.state='queued' AND w.trial_started_at+interval '168 hours'<=clock_timestamp() AND (w.paid_until IS NULL OR w.paid_until<=clock_timestamp())").execute(&mut *tx).await?;
        sqlx::query("UPDATE jobs j SET state='failed',payload='{}',result='{\"error\":\"Trial ended; work cancelled\",\"code\":\"trial_expired\"}',updated_at=now() FROM workspace_access w WHERE j.owner_id=w.owner_id AND j.state IN ('queued','running') AND w.trial_started_at+interval '168 hours'<=clock_timestamp() AND (w.paid_until IS NULL OR w.paid_until<=clock_timestamp())").execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}
