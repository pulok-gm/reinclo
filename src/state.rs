use std::path::PathBuf;
use sqlx::SqlitePool;

#[derive(Clone)]
pub struct PaymentConfig {
    pub public_base_url: String,
    pub stripe_secret_key: Option<String>,
    pub stripe_webhook_secret: Option<String>,
    pub sslcommerz_store_id: Option<String>,
    pub sslcommerz_store_passwd: Option<String>,
    pub sslcommerz_sandbox: bool,
    pub reservation_ttl_mins: i64,
}

impl PaymentConfig {
    pub fn from_env() -> Self {
        let non_empty = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };

        Self {
            public_base_url: non_empty("PUBLIC_BASE_URL")
                .unwrap_or_else(|| "http://localhost:8080".to_string())
                .trim_end_matches('/')
                .to_string(),
            stripe_secret_key: non_empty("STRIPE_SECRET_KEY"),
            stripe_webhook_secret: non_empty("STRIPE_WEBHOOK_SECRET"),
            sslcommerz_store_id: non_empty("SSLCOMMERZ_STORE_ID"),
            sslcommerz_store_passwd: non_empty("SSLCOMMERZ_STORE_PASSWD"),
            sslcommerz_sandbox: std::env::var("SSLCOMMERZ_SANDBOX")
                .map(|v| v != "false" && v != "0")
                .unwrap_or(true),
            reservation_ttl_mins: std::env::var("PAYMENT_RESERVATION_TTL_MINS")
                .ok()
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|&m| (1..=1440).contains(&m))
                .unwrap_or(30),
        }
    }

    pub fn has_stripe(&self) -> bool {
        self.stripe_secret_key.is_some()
    }

    pub fn has_sslcommerz(&self) -> bool {
        self.sslcommerz_store_id.is_some() && self.sslcommerz_store_passwd.is_some()
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub session_secret: Vec<u8>,
    pub http_client: reqwest::Client,
    pub uploads_dir: PathBuf,
    pub cookie_secure: bool,
    pub payments: PaymentConfig,
}
