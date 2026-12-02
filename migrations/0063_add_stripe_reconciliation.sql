CREATE TABLE stripe_payouts (
    id TEXT PRIMARY KEY NOT NULL,
    account_last4 TEXT,
    created_at TIMESTAMP NOT NULL,
    amount INTEGER NOT NULL,
    status TEXT NOT NULL,
    reconciliation_status TEXT NOT NULL,
    estimated_date TIMESTAMP NOT NULL,
    settled_date TIMESTAMP
);

CREATE TABLE stripe_balance_transactions (
    id TEXT PRIMARY KEY NOT NULL,
    created_at TIMESTAMP NOT NULL,
    available_on TIMESTAMP NOT NULL,
    category TEXT NOT NULL,
    amount INTEGER NOT NULL, -- cents
    fee INTEGER NOT NULL,    -- cents
    stripe_payment_intent_id TEXT,
    event_slug TEXT,
    payout_id TEXT,
    ack TEXT
);

CREATE TABLE stripe_balances (
    fetched_at TIMESTAMP PRIMARY KEY NOT NULL,
    available INTEGER NOT NULL, -- cents
    pending INTEGER NOT NULL    -- cents
);
