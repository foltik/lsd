//! Reconciliation of our payment records against stripe's balance transactions and payouts.

use std::collections::BTreeMap;

use chrono::{NaiveDate, TimeZone};

use crate::db::event::Event;
use crate::db::rsvp_session::RsvpSession;
use crate::db::stripe::{StripeBalance, StripeBalanceTransaction, StripePayout};
use crate::prelude::*;
use crate::utils::stripe::{BalanceTransaction, Stripe};

/// Sync new balance transactions and payouts from stripe into the db.
pub async fn sync(db: &Db, stripe: &Stripe) -> Result<()> {
    let Some(first_payment_at) = RsvpSession::first_payment_at(db).await? else {
        return Ok(());
    };

    let balance = stripe.balance().await?;
    let balance = StripeBalance {
        fetched_at: Utc::now().naive_utc(),
        available: balance.available,
        pending: balance.pending,
    };
    StripeBalance::create(db, &balance).await?;

    let payouts_since = StripePayout::sync_since(db).await?.unwrap_or(first_payment_at);
    let payouts = stripe.payouts(payouts_since).await?;

    let txns_since = StripeBalanceTransaction::newest_created_at(db)
        .await?
        .unwrap_or(first_payment_at);
    let txns = stripe.balance_transactions(txns_since).await?;

    let mut conn = db.begin().await?;
    let mut txns_stored = 0;
    for txn in &txns {
        if let Some(txn) = balance_transaction_row(txn)
            && StripeBalanceTransaction::create(&mut conn, &txn).await?
        {
            txns_stored += 1;
        }
    }
    conn.commit().await?;
    tracing::info!("Finance: stored {txns_stored} new balance transactions since {txns_since}");

    let stored: HashMap<String, String> = StripePayout::list(db)
        .await?
        .into_iter()
        .map(|payout| (payout.id, payout.reconciliation_status))
        .collect();
    for payout in payouts {
        let mut txns = vec![];

        // Fetch a payout's transactions once Stripe marks it as reconciliation complete.
        let was_completed = stored.get(&payout.id).is_some_and(|status| status == "completed");
        if payout.reconciliation_status == "completed" && !was_completed {
            txns = stripe
                .payout_balance_transactions(&payout.id)
                .await?
                .iter()
                .filter_map(balance_transaction_row)
                .collect();
        }

        // Skip payouts made entirely of transactions from before our first payment
        if !txns.is_empty() && txns.iter().all(|txn| txn.created_at < first_payment_at) {
            continue;
        }

        let arrival_date = payout.arrival_date.naive_utc();
        let settled_date = match payout.status.as_str() {
            "paid" => Some(arrival_date),
            _ => None,
        };

        let payout = StripePayout {
            id: payout.id,
            created_at: payout.created.naive_utc(),
            amount: payout.amount,
            status: payout.status,
            reconciliation_status: payout.reconciliation_status,
            account_last4: payout.destination.and_then(|destination| destination.last4),
            estimated_date: arrival_date,
            settled_date,
        };

        let mut conn = db.begin().await?;
        for txn in &txns {
            StripeBalanceTransaction::create(&mut conn, txn).await?;
            StripeBalanceTransaction::set_payout(&mut conn, &txn.id, &payout.id).await?;
        }
        let changed = StripePayout::upsert(&mut conn, &payout).await?;
        conn.commit().await?;
        if changed {
            tracing::info!(
                "Finance: stored payout {} status={} reconciliation_status={} which settles {} transactions",
                payout.id,
                payout.status,
                payout.reconciliation_status,
                txns.len()
            );
        }
    }
    Ok(())
}

/// Convert a stripe balance transaction to a db row.
fn balance_transaction_row(txn: &BalanceTransaction) -> Option<StripeBalanceTransaction> {
    // Skip the payout itself
    if txn.reporting_category == "payout" {
        return None;
    }
    Some(StripeBalanceTransaction {
        id: txn.id.clone(),
        created_at: txn.created.naive_utc(),
        available_on: txn.available_on.naive_utc(),
        category: txn.reporting_category.clone(),
        amount: txn.amount,
        fee: txn.fee,
        stripe_payment_intent_id: txn.payment_intent().map(str::to_owned),
        event_slug: txn.event_slug().map(str::to_owned),
        payout_id: None,
        ack: None,
    })
}

pub struct Report {
    pub events: Vec<EventTotals>,
    pub deposits: Vec<Deposit>,
    pub deposit_events: Vec<DepositEvent>,
}

#[derive(Default)]
pub struct EventTotals {
    pub id: Option<i64>,
    pub name: String,
    pub date: Option<NaiveDate>,
    pub capacity: Option<i64>,
    pub rsvps: i64,
    pub gross: i64,
    pub fees: i64,
    pub refunds: i64,
    pub unreconciled: i64,
}

pub struct Deposit {
    pub id: String,
    pub account_last4: Option<String>,
    pub net: i64,
    pub estimated_date: NaiveDate,
    /// Actual settlement date, or None if pending.
    pub settled_date: Option<NaiveDate>,
}

/// Portion of a deposit from a given event.
pub struct DepositEvent {
    pub deposit_id: String,
    /// None for money not tied to any event.
    pub event_id: Option<i64>,
    pub net: i64,
}

#[derive(Default)]
struct Payment<'a> {
    event_id: Option<i64>,
    ack: Option<&'a str>,
    our_charged: i64,
    our_refunded: i64,
    stripe_charged: i64,
    stripe_refunded: i64,
}

fn payment_key(txn: &StripeBalanceTransaction) -> &str {
    txn.stripe_payment_intent_id.as_deref().unwrap_or(&txn.id)
}

/// Compare our records against synced Stripe data.
pub async fn report(db: &Db) -> Result<Report> {
    let summaries = Event::list_summaries(db).await?;
    let event_ids_by_slug: HashMap<&str, i64> = summaries.iter().map(|e| (e.slug.as_str(), e.id)).collect();

    let mut payments: HashMap<&str, Payment> = HashMap::new();
    let mut events: BTreeMap<Option<i64>, EventTotals> = BTreeMap::new();

    // Our records
    let sessions = RsvpSession::list_payments(db).await?;
    for session in &sessions {
        let Some(payment_intent_id) = &session.payment_intent_id else {
            continue;
        };

        let charged = session.contribution * 100;
        let mut payment = Payment {
            event_id: Some(session.event_id),
            our_charged: charged,
            ..Default::default()
        };
        match session.status.as_str() {
            RsvpSession::REFUND_PENDING | RsvpSession::REFUND_CONFIRMED => payment.our_refunded = charged,
            _ => {}
        }

        payments.insert(payment_intent_id, payment);
    }

    // Stripe's records
    let txns = StripeBalanceTransaction::list(db).await?;
    for txn in &txns {
        let payment = payments.entry(payment_key(txn)).or_default();

        // Automatic ack for events from before our first Stripe transaction imported from the old events system.
        if let Some(slug) = &txn.event_slug {
            payment.event_id = event_ids_by_slug.get(slug.as_str()).copied();
            payment.ack = Some("old event system");
        }

        // Manual acks
        if let Some(ack) = &txn.ack {
            payment.ack = Some(ack);
        }
    }

    let mut deposit_events: HashMap<&str, BTreeMap<Option<i64>, i64>> = HashMap::new();
    for txn in &txns {
        let payment = payments.get_mut(payment_key(txn)).unwrap();
        let event = events.entry(payment.event_id).or_default();

        if txn.amount >= 0 {
            payment.stripe_charged += txn.amount;
            event.gross += txn.amount;
        } else {
            payment.stripe_refunded -= txn.amount;
            event.refunds -= txn.amount;
        }

        event.fees += txn.fee;

        if let Some(payout_id) = txn.payout_id.as_deref() {
            *deposit_events
                .entry(payout_id)
                .or_default()
                .entry(payment.event_id)
                .or_default() += txn.amount - txn.fee;
        }
    }

    for payment in payments.values() {
        if payment.ack.is_some() {
            continue;
        }

        let charge_diff = (payment.our_charged - payment.stripe_charged).abs();
        let refund_diff = (payment.our_refunded - payment.stripe_refunded).abs();
        events.entry(payment.event_id).or_default().unreconciled += charge_diff + refund_diff;
    }

    for session in &sessions {
        match (session.status.as_str(), events.get_mut(&Some(session.event_id))) {
            (RsvpSession::REFUND_PENDING | RsvpSession::REFUND_CONFIRMED, _) => {}
            (_, None) => {}
            (_, Some(event)) => event.rsvps += session.paid_rsvps,
        }
    }

    let tz = config().app.tz;
    let summaries_by_id: HashMap<i64, _> = summaries.iter().map(|e| (e.id, e)).collect();
    for (id, event) in &mut events {
        event.id = *id;
        match id.map(|id| summaries_by_id.get(&id)) {
            Some(Some(summary)) => {
                event.name = summary.title.clone();
                event.date = Some(tz.from_utc_datetime(&summary.start).date_naive());
                event.capacity = Some(summary.capacity);
            }
            Some(None) => event.name = "(deleted event)".into(),
            None => event.name = "(no event)".into(),
        }
    }

    let mut report = Report {
        events: events.into_values().collect(),
        deposits: vec![],
        deposit_events: vec![],
    };

    for payout in StripePayout::list(db).await? {
        match payout.status.as_str() {
            "failed" | "canceled" => continue,
            _ => {}
        }

        let mut event_net = deposit_events.remove(payout.id.as_str()).unwrap_or_default();
        let no_event = payout.amount - event_net.values().sum::<i64>();
        *event_net.entry(None).or_default() += no_event;

        for (event_id, net) in event_net {
            if net != 0 {
                report
                    .deposit_events
                    .push(DepositEvent { deposit_id: payout.id.clone(), event_id, net });
            }
        }

        report.deposits.push(Deposit {
            id: payout.id,
            account_last4: payout.account_last4,
            net: payout.amount,
            estimated_date: payout.estimated_date.date(),
            settled_date: payout.settled_date.map(|date| date.date()),
        });
    }
    Ok(report)
}
