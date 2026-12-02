use crate::finance;
use crate::prelude::*;

/// Add all `downloads` routes to the router.
#[rustfmt::skip]
pub fn add_routes(router: AppRouter) -> AppRouter {
    router.restricted_routes(User::ADMIN, |r| {
        r.route("/downloads", get(downloads_page))
         .route("/downloads/deposits", get(deposits_csv))
    })
}

// Display the downloads page.
async fn downloads_page(user: User) -> HtmlResult {
    #[derive(Template, WebTemplate)]
    #[template(path = "downloads.html")]
    struct Html {
        user: Option<User>,
    }
    Ok(Html { user: Some(user) }.into_response())
}

// Events and deposits CSV report.
#[derive(serde::Serialize)]
struct DepositCsvs {
    date: String,
    events: String,
    deposits: String,
    deposit_events: String,
}
async fn deposits_csv(State(state): State<SharedAppState>) -> JsonResult<DepositCsvs> {
    finance::sync(&state.db, &state.stripe).await?;
    let report = finance::report(&state.db).await?;

    let mut events = String::from("id,name,date,capacity,rsvps,gross,fees,refunds,net,unreconciled\n");
    for event in &report.events {
        writeln!(
            events,
            "{},{},{},{},{},{},{},{},{},{}",
            event.id.map(|id| id.to_string()).unwrap_or_default(),
            quoted(&event.name),
            event.date.map(|date| date.to_string()).unwrap_or_default(),
            event.capacity.map(|capacity| capacity.to_string()).unwrap_or_default(),
            event.rsvps,
            dollars(event.gross),
            dollars(event.fees),
            dollars(event.refunds),
            dollars(event.gross - event.fees - event.refunds),
            dollars(event.unreconciled),
        )
        .unwrap();
    }

    let mut deposits = String::from("id,account_last4,net,estimated_date,settled_date\n");
    for deposit in &report.deposits {
        writeln!(
            deposits,
            "{},{},{},{},{}",
            deposit.id,
            deposit.account_last4.as_deref().unwrap_or_default(),
            dollars(deposit.net),
            deposit.estimated_date,
            deposit.settled_date.map(|date| date.to_string()).unwrap_or_default(),
        )
        .unwrap();
    }

    let mut deposit_events = String::from("deposit_id,event_id,net\n");
    for portion in &report.deposit_events {
        writeln!(
            deposit_events,
            "{},{},{}",
            portion.deposit_id,
            portion.event_id.map(|id| id.to_string()).unwrap_or_default(),
            dollars(portion.net),
        )
        .unwrap();
    }

    let date = Utc::now().with_timezone(&config().app.tz).date_naive().to_string();
    Ok(Json(DepositCsvs { date, events, deposits, deposit_events }))
}

fn dollars(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    format!("{sign}{}.{:02}", cents.abs() / 100, cents.abs() % 100)
}

fn quoted(field: &str) -> String {
    format!("\"{}\"", field.replace('"', "\"\""))
}
