use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;

use chrono_tz::Tz;
use hmac::{Hmac, Mac};
use lettre::message::Mailbox;
use sha2::Sha256;

use crate::prelude::*;

/// Global app config, set once at startup.
pub static CONFIG: OnceLock<Config> = OnceLock::new();
pub fn config() -> &'static Config {
    CONFIG.get().unwrap()
}

impl Config {
    /// Load a `.toml` file from disk and parse it as a [`Config`].
    #[allow(unused)]
    pub async fn load(file: &str) -> Result<Config> {
        let contents = tokio::fs::read_to_string(file).await?;
        Ok(toml::from_str(&contents)?)
    }

    /// Parse a string as a [`Config`].
    #[allow(unused)]
    pub fn parse(contents: &str) -> Result<Config> {
        Ok(toml::from_str(contents)?)
    }
}

/// Bag of app configuration values, parsed from a TOML file with serde.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Config {
    pub app: AppConfig,
    pub db: DbConfig,
    pub net: NetConfig,
    pub acme: Option<AcmeConfig>,
    pub email: EmailConfig,
    pub stripe: StripeConfig,
    pub telnyx: Option<TelnyxConfig>,
    pub ses: Option<SesConfig>,
    pub cloudflare: CloudflareConfig,
    pub alerts: Option<AlertsConfig>,
    pub clicker: Option<ClickerConfig>,
}

/// Webapp configuration.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct AppConfig {
    /// Public facing domain, e.g. `site.com`.
    pub domain: String,
    /// Public facing URL, e.g. `https://site.com`.
    pub url: String,
    /// Local timezone.
    pub tz: Tz,
    /// How long until a login session expires.
    pub session_expiry_days: u32,
    /// Generic 32 byte hex HMAC-SHA256 key (for deriving other keys).
    #[serde(deserialize_with = "hmac_sha256_hex")]
    pub secret: Hmac<Sha256>,
}

/// Database configuration.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct DbConfig {
    /// Path to sqlite3 database file.
    pub file: PathBuf,
    pub seed_data: Option<PathBuf>,
}

/// Networking configuration.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct NetConfig {
    /// HTTP server bind address.
    pub http_addr: SocketAddr,
    /// HTTS server bind address.
    pub https_addr: SocketAddr,
}

/// LetsEncrypt ACME TLS certificate configuration.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct AcmeConfig {
    /// Domains to request a cert for.
    pub domains: Vec<String>,
    /// Contact email.
    pub email: String,
    /// Directory to store certs and credentials in.
    pub dir: String,
    /// Whether to use the production or staging ACME server.
    pub prod: bool,
}

/// Email configuration.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct EmailConfig {
    /// SMTP address, starting with `smtp://`.
    pub smtp_addr: String,
    /// SMTP username.
    pub smtp_username: Option<String>,
    /// SMTP password.
    pub smtp_password: Option<String>,
    /// Maximum number of emails to send per second.
    #[serde(default = "default_ratelimit")]
    pub ratelimit: usize,
    /// Mailbox to send email from.
    pub from: Mailbox,
    /// Mailbox to list as ReplyTo for the newsletter.
    pub newsletter_reply_to: Option<Mailbox>,
    /// Mailbox to send contact form submissions to.
    pub contact_to: Option<Mailbox>,
}
fn default_ratelimit() -> usize {
    10
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct StripeConfig {
    pub publishable_key: String,
    pub secret_key: String,
    pub webhook_key: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct TelnyxConfig {
    pub api_key: String,
    pub public_key: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct SesConfig {
    pub webhook_secret: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct CloudflareConfig {
    pub turnstile_site_key: String,
    pub turnstile_secret_key: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct AlertsConfig {
    pub telegram: Option<AlertsTelegramConfig>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct AlertsTelegramConfig {
    pub api_key: String,
    pub chat_id: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct ClickerConfig {
    /// UDP listen address.
    pub addr: SocketAddr,
    /// 32 byte hex HMAC-SHA256 key.
    #[serde(deserialize_with = "hmac_sha256_hex", rename = "key")]
    pub hmac: Hmac<Sha256>,
}

fn hmac_sha256_hex<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Hmac<Sha256>, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    let key = hex::decode(s).map_err(serde::de::Error::custom)?;
    Hmac::new_from_slice(&key).map_err(serde::de::Error::custom)
}
