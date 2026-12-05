CREATE INDEX rsvps_session_id ON rsvps(session_id);
CREATE INDEX rsvp_sessions_event_id ON rsvp_sessions(event_id);
CREATE INDEX rsvp_sessions_parent_session_id ON rsvp_sessions(parent_session_id);
CREATE INDEX rsvp_sessions_coupon_id ON rsvp_sessions(coupon_id);
CREATE INDEX rsvp_sessions_stripe_payment_intent_id ON rsvp_sessions(stripe_payment_intent_id);
CREATE INDEX events_start ON events(start);
