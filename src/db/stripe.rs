use sqlx::SqliteConnection;

use crate::prelude::*;

/// A stripe payout to our bank account.
pub struct StripePayout {
    pub id: String,
    /// Last 4 digits of the destination bank account.
    pub account_last4: Option<String>,
    pub created_at: NaiveDateTime,
    /// Amount in cents.
    pub amount: i64,
    /// Stripe's status.
    pub status: String,
    /// Stripe's reconciliation status, `completed` once stripe finalizes which transactions it includes.
    pub reconciliation_status: String,
    /// Arrival date estimated by stripe when first synced.
    pub estimated_date: NaiveDateTime,
    /// Actual arrival date, once paid.
    pub settled_date: Option<NaiveDateTime>,
}

/// A stripe balance transaction (charge, refund, dispute, etc).
pub struct StripeBalanceTransaction {
    pub id: String,
    pub created_at: NaiveDateTime,
    /// Date the funds become available for payout.
    pub available_on: NaiveDateTime,
    /// Stripe's category.
    pub category: String,
    /// Amount in cents.
    pub amount: i64,
    /// Stripe fee in cents.
    pub fee: i64,
    pub stripe_payment_intent_id: Option<String>,
    /// Event slug, for charges made by the old event system.
    pub event_slug: Option<String>,
    /// Payout this was included in, if any yet.
    pub payout_id: Option<String>,
    /// Manually set reason to skip reconciling this transaction.
    pub ack: Option<String>,
}

impl StripePayout {
    pub async fn list(db: &Db) -> Result<Vec<StripePayout>> {
        Ok(
            sqlx::query_as!(StripePayout, "SELECT * FROM stripe_payouts ORDER BY estimated_date, id")
                .fetch_all(db)
                .await?,
        )
    }

    /// Creation time of the oldest payout which may still change.
    pub async fn sync_since(db: &Db) -> Result<Option<NaiveDateTime>> {
        Ok(sqlx::query_scalar!(
            r#"SELECT COALESCE(
                   MIN(CASE WHEN status IN ('pending', 'in_transit') OR reconciliation_status = 'in_progress' THEN created_at END),
                   MAX(created_at)
               ) AS "created_at: NaiveDateTime"
               FROM stripe_payouts"#
        )
        .fetch_one(db)
        .await?)
    }

    /// Create or update a payout (keeping the original estimated date).
    pub async fn upsert(conn: &mut SqliteConnection, payout: &StripePayout) -> Result<bool> {
        let res = sqlx::query!(
            "INSERT INTO stripe_payouts
             (id, created_at, amount, status, reconciliation_status, account_last4, estimated_date, settled_date)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET
                 created_at = excluded.created_at,
                 status = excluded.status,
                 reconciliation_status = excluded.reconciliation_status,
                 settled_date = excluded.settled_date
             WHERE created_at != excluded.created_at
                OR status != excluded.status
                OR reconciliation_status != excluded.reconciliation_status
                OR settled_date IS NOT excluded.settled_date",
            payout.id,
            payout.created_at,
            payout.amount,
            payout.status,
            payout.reconciliation_status,
            payout.account_last4,
            payout.estimated_date,
            payout.settled_date,
        )
        .execute(conn)
        .await?;
        Ok(res.rows_affected() > 0)
    }
}

/// Stripe account balance at the time of a sync.
pub struct StripeBalance {
    pub fetched_at: NaiveDateTime,
    /// Available for payout, in cents.
    pub available: i64,
    /// Not yet available for payout, in cents.
    pub pending: i64,
}

impl StripeBalance {
    pub async fn create(db: &Db, balance: &StripeBalance) -> Result<()> {
        sqlx::query!(
            "INSERT INTO stripe_balances (fetched_at, available, pending) VALUES (?, ?, ?)",
            balance.fetched_at,
            balance.available,
            balance.pending,
        )
        .execute(db)
        .await?;
        Ok(())
    }
}

impl StripeBalanceTransaction {
    pub async fn list(db: &Db) -> Result<Vec<StripeBalanceTransaction>> {
        Ok(
            sqlx::query_as!(StripeBalanceTransaction, "SELECT * FROM stripe_balance_transactions")
                .fetch_all(db)
                .await?,
        )
    }

    pub async fn newest_created_at(db: &Db) -> Result<Option<NaiveDateTime>> {
        Ok(sqlx::query_scalar!(
            r#"SELECT MAX(created_at) AS "created_at: NaiveDateTime" FROM stripe_balance_transactions"#
        )
        .fetch_one(db)
        .await?)
    }

    /// Create a balance transaction, unless it already exists..
    pub async fn create(conn: &mut SqliteConnection, txn: &StripeBalanceTransaction) -> Result<bool> {
        let res = sqlx::query!(
            "INSERT OR IGNORE INTO stripe_balance_transactions
             (id, created_at, available_on, category, amount, fee, stripe_payment_intent_id, event_slug, payout_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            txn.id,
            txn.created_at,
            txn.available_on,
            txn.category,
            txn.amount,
            txn.fee,
            txn.stripe_payment_intent_id,
            txn.event_slug,
            txn.payout_id,
        )
        .execute(conn)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn set_payout(conn: &mut SqliteConnection, id: &str, payout_id: &str) -> Result<()> {
        sqlx::query!(
            "UPDATE stripe_balance_transactions SET payout_id = ? WHERE id = ?",
            payout_id,
            id
        )
        .execute(conn)
        .await?;
        Ok(())
    }
}
