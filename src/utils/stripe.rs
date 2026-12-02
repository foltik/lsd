use crate::db::rsvp_session::RsvpSession;
use crate::prelude::*;

const API_VERSION: &str = "2025-07-30.basil";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Stripe {
    app_url: String,
    secret_key: String,
    http: reqwest::Client,
}

#[derive(Debug)]
pub struct CheckoutSession {
    pub id: String,
    pub client_secret: String,
}

/// Stripe balance transaction object
#[derive(Debug, serde::Deserialize)]
pub struct BalanceTransaction {
    pub id: String,
    #[serde(with = "chrono::serde::ts_seconds")]
    pub created: chrono::DateTime<Utc>,
    #[serde(with = "chrono::serde::ts_seconds")]
    pub available_on: chrono::DateTime<Utc>,
    pub reporting_category: String,
    pub amount: i64,
    pub fee: i64,
    source: Option<BalanceTransactionSource>,
}

/// Expanded source fields of a Stripe balance transaction object (charge, refund, dispute, etc.)
#[derive(Debug, serde::Deserialize)]
struct BalanceTransactionSource {
    payment_intent: Option<String>,
    metadata: Option<HashMap<String, String>>,
}

impl BalanceTransaction {
    pub fn payment_intent(&self) -> Option<&str> {
        self.source.as_ref()?.payment_intent.as_deref()
    }

    /// Event slug from user provided metadata fields.
    pub fn event_slug(&self) -> Option<&str> {
        Some(self.source.as_ref()?.metadata.as_ref()?.get("slug")?.as_str())
    }
}

/// Stripe payout object
#[derive(Debug, serde::Deserialize)]
pub struct Payout {
    pub id: String,
    pub amount: i64,
    pub status: String,
    /// Estimated until the payout is paid.
    #[serde(with = "chrono::serde::ts_seconds")]
    pub arrival_date: chrono::DateTime<Utc>,
    #[serde(with = "chrono::serde::ts_seconds")]
    pub created: chrono::DateTime<Utc>,
    /// One of completed, in_progress, not_applicable.
    pub reconciliation_status: String,
    /// Missing if the bank account was deleted.
    pub destination: Option<PayoutDestination>,
}

/// Bank account a payout was sent to.
#[derive(Debug, serde::Deserialize)]
pub struct PayoutDestination {
    pub last4: Option<String>,
}

/// Stripe account balance.
#[derive(Debug)]
pub struct Balance {
    /// Amount available for payout (cents)
    pub available: i64,
    /// Amount not yet available for payout (cents)
    pub pending: i64,
}

#[derive(Debug)]
pub struct LineItem {
    pub name: String,
    /// Units
    pub quantity: i64,
    /// Unit price (dollars)
    pub price: i64,
}

impl Stripe {
    pub fn new(config: &Config) -> Self {
        Self {
            app_url: config.app.url.clone(),
            secret_key: config.stripe.secret_key.clone(),
            http: reqwest::Client::new(),
        }
    }

    /// Begin a stripe transaction, returning (checkout_session_id, client_secret).
    pub async fn create_session(
        &self, session_id: i64, email: &str, line_items: Vec<LineItem>, return_path: String,
    ) -> Result<CheckoutSession> {
        let return_url = format!("{}{}", self.app_url, return_path);

        // Log line_items for debugging before we consume them
        let line_items_debug = format!("{:?}", line_items);

        // Gross but there doesn't seem to be any other supported way to build form data in the way
        // that stripe expects in particular for lists of objects.
        //
        // The v2 APIs will allow sending JSON data but currently checkout API doesn't support v2
        // as of 2025-06-10.
        //
        // See https://docs.stripe.com/api/checkout/sessions/create?api-version=2025-05-28.basil
        //
        let expires_at = Utc::now().timestamp() + (RsvpSession::STRIPE_EXPIRY_MINUTES * 60);
        let mut form_data = format!(
            "client_reference_id={session_id}\
            &customer_email={email}\
            &ui_mode=custom\
            &mode=payment\
            &currency=usd\
            &expires_at={expires_at}\
            &allow_promotion_codes=false\
            &payment_method_types[]=card\
            &return_url={return_url}"
        );

        for (i, LineItem { name, quantity, price }) in line_items.into_iter().enumerate() {
            let price_cents = price * 100;
            write!(
                &mut form_data,
                "&line_items[{i}][quantity]={quantity}\
                &line_items[{i}][price_data][currency]=usd\
                &line_items[{i}][price_data][unit_amount]={price_cents}\
                &line_items[{i}][price_data][product_data][name]={name}"
            )
            .unwrap(); // write!() to a String can't fail
        }

        #[derive(serde::Deserialize)]
        struct Response {
            id: Option<String>,
            client_secret: Option<String>,
            error: Option<StripeError>,
        }

        #[derive(serde::Deserialize)]
        struct StripeError {
            message: String,
            #[serde(rename = "type")]
            error_type: String,
        }

        #[rustfmt::skip]
        let res: Response = self.http
            .post("https://api.stripe.com/v1/checkout/sessions")
            .header("Stripe-Version", API_VERSION)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.secret_key))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form_data)
            .send().await?.json().await?;

        if let Some(err) = res.error {
            let msg = format!(
                "Stripe::create_session(): {} (type={}), session_id={session_id}, email={email}, line_items={line_items_debug}",
                err.message, err.error_type
            );
            alert!("{msg}");
            bail!(msg);
        }

        let id = res.id.ok_or_else(|| {
            let msg = format!(
                "Stripe::create_session(): response missing id, session_id={session_id}, email={email}, line_items={line_items_debug}"
            );
            alert!("{msg}");
            any!(msg)
        })?;
        let client_secret = res.client_secret.ok_or_else(|| {
            let msg = format!(
                "Stripe::create_session(): response missing client_secret, session_id={session_id}, email={email}, line_items={line_items_debug}"
            );
            alert!("{msg}");
            any!(msg)
        })?;
        Ok(CheckoutSession { id, client_secret })
    }

    /// Expire a checkout session so it can no longer be completed.
    pub async fn expire_session(&self, checkout_session_id: &str) -> Result<()> {
        let url = format!("https://api.stripe.com/v1/checkout/sessions/{checkout_session_id}/expire");

        #[derive(serde::Deserialize)]
        struct Response {
            error: Option<StripeError>,
        }

        #[derive(serde::Deserialize)]
        struct StripeError {
            message: String,
            #[serde(rename = "type")]
            error_type: String,
        }

        #[rustfmt::skip]
        let res: Response = self.http
            .post(&url)
            .header("Stripe-Version", API_VERSION)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.secret_key))
            .header(header::CONTENT_LENGTH, "0")
            .send().await?.json().await?;

        if let Some(err) = res.error {
            // "resource_missing" or "invalid_request_error" for already-expired sessions is ok
            tracing::warn!(
                "Stripe::expire_session(): {} (type={}), checkout_session_id={checkout_session_id}",
                err.message,
                err.error_type
            );
        }

        Ok(())
    }

    /// Issue a full refund for a payment intent. Returns the Stripe refund ID.
    pub async fn refund(&self, payment_intent_id: &str) -> Result<String> {
        let form_data = format!("payment_intent={payment_intent_id}&reason=requested_by_customer");

        #[derive(serde::Deserialize)]
        struct Response {
            id: Option<String>,
            error: Option<StripeError>,
        }

        #[derive(serde::Deserialize)]
        struct StripeError {
            message: String,
            #[serde(rename = "type")]
            error_type: String,
        }

        #[rustfmt::skip]
        let res: Response = self.http
            .post("https://api.stripe.com/v1/refunds")
            .header("Stripe-Version", API_VERSION)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.secret_key))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form_data)
            .send().await?.json().await?;

        if let Some(err) = res.error {
            let msg = format!(
                "Stripe::refund(): {} (type={}), payment_intent={payment_intent_id}",
                err.message, err.error_type
            );
            alert!("{msg}");
            bail!(msg);
        }

        res.id.ok_or_else(|| {
            let msg = format!("Stripe::refund(): response missing id, payment_intent={payment_intent_id}");
            alert!("{msg}");
            any!(msg)
        })
    }

    /// List balance transactions created since the given time.
    pub async fn balance_transactions(&self, since: NaiveDateTime) -> Result<Vec<BalanceTransaction>> {
        let since = since.and_utc().timestamp().to_string();
        self.list("balance_transactions", &[("created[gte]", &since), ("expand[]", "data.source")])
            .await
    }

    /// List payouts created since the given time.
    pub async fn payouts(&self, since: NaiveDateTime) -> Result<Vec<Payout>> {
        let since = since.and_utc().timestamp().to_string();
        self.list("payouts", &[("created[gte]", &since), ("expand[]", "data.destination")])
            .await
    }

    /// Fetch the current account balance.
    pub async fn balance(&self) -> Result<Balance> {
        #[derive(serde::Deserialize)]
        struct Response {
            available: Vec<Funds>,
            pending: Vec<Funds>,
        }
        #[derive(serde::Deserialize)]
        struct Funds {
            amount: i64,
        }

        #[rustfmt::skip]
        let res = self.http
            .get("https://api.stripe.com/v1/balance")
            .header("Stripe-Version", API_VERSION)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.secret_key))
            .timeout(REQUEST_TIMEOUT)
            .send().await?;

        let status = res.status();
        let body = res.text().await?;
        if !status.is_success() {
            bail!("Stripe::balance(): returned {}: {}", status, body);
        }

        let res: Response = serde_json::from_str(&body)?;
        Ok(Balance {
            available: res.available.iter().map(|funds| funds.amount).sum(),
            pending: res.pending.iter().map(|funds| funds.amount).sum(),
        })
    }

    /// List the balance transactions included in a payout.
    pub async fn payout_balance_transactions(&self, payout_id: &str) -> Result<Vec<BalanceTransaction>> {
        self.list("balance_transactions", &[("payout", payout_id), ("expand[]", "data.source")])
            .await
    }

    /// De-paginate a list endpoint.
    async fn list<T: serde::de::DeserializeOwned>(
        &self, path: &str, query: &[(&str, &str)],
    ) -> Result<Vec<T>> {
        #[derive(serde::Deserialize)]
        struct Page {
            data: Vec<serde_json::Value>,
            has_more: bool,
        }

        let mut items = Vec::new();
        let mut starting_after: Option<String> = None;
        loop {
            #[rustfmt::skip]
            let res = self.http
                .get(format!("https://api.stripe.com/v1/{path}"))
                .header("Stripe-Version", API_VERSION)
                .header(header::AUTHORIZATION, format!("Bearer {}", self.secret_key))
                .query(&[("limit", "100")])
                .query(query)
                .query(&[("starting_after", &starting_after)])
                .timeout(REQUEST_TIMEOUT)
                .send().await?;

            let status = res.status();
            let body = res.text().await?;
            if !status.is_success() {
                bail!("Stripe::list(): GET {} returned {}: {}", path, status, body);
            }

            let page: Page = serde_json::from_str(&body)?;
            starting_after = page.data.last().and_then(|item| item["id"].as_str()).map(str::to_owned);
            for item in page.data {
                items.push(serde_json::from_value(item)?);
            }
            tracing::info!("Stripe::list(): fetched {} {path} with query={query:?}", items.len());
            if !page.has_more {
                return Ok(items);
            }
        }
    }
}
