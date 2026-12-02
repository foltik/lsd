use std::sync::Arc;

use tokio_schedule::{Job, every};

use crate::db::rsvp_session::RsvpSession;
use crate::db::user::User;
use crate::utils::types::SharedAppState;
use crate::{Config, alert, finance};

pub async fn init(state: SharedAppState, config: Config) {
    let config = Arc::new(config.clone());
    let tz = config.app.tz;

    let state_ = state.clone();
    tokio::spawn(
        every(1)
            .minute()
            .at(0)
            .in_timezone(&tz)
            .perform(move || expire_rsvp_sessions(state_.clone())),
    );

    let state_ = state.clone();
    tokio::spawn(
        every(1)
            .hour()
            .at(0, 0)
            .in_timezone(&tz)
            .perform(move || sync_stripe(state_.clone())),
    );
}
async fn sync_stripe(state: SharedAppState) {
    if let Err(err) = finance::sync(&state.db, &state.stripe).await {
        alert!("Stripe sync failed: {err:?}");
    }
}
async fn expire_rsvp_sessions(state: SharedAppState) {
    let _ = RsvpSession::delete_expired(&state.db).await;
    let _ = User::delete_orphaned(&state.db).await;
}
