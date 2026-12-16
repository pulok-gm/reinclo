use rand::RngCore;
use std::{net::SocketAddr, path::PathBuf};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use reinclo::{
    build_router, db,
    services::payments::expire_stale_reservations,
    state::{AppState, PaymentConfig},
};

fn load_or_create_session_secret(data_dir: &std::path::Path) -> Vec<u8> {
    if let Ok(secret) = std::env::var("SESSION_SECRET") {
        if secret.len() >= 32 {
            return secret.into_bytes();
        }
    }
    let secret_path = data_dir.join(".session_secret");
    if let Ok(hex_str) = std::fs::read_to_string(&secret_path) {
        if let Ok(bytes) = hex::decode(hex_str.trim()) {
            if bytes.len() >= 32 {
                return bytes;
            }
        }
    }
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let _ = std::fs::write(&secret_path, hex::encode(bytes));
    bytes.to_vec()
}

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "reinclo=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let data_dir = PathBuf::from("data");
    std::fs::create_dir_all(&data_dir).expect("Failed to create data directory");

    let uploads_dir = PathBuf::from("uploads");
    std::fs::create_dir_all(&uploads_dir).expect("Failed to create uploads directory");

    let db_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://data/reinclo.db".to_string());

    let db = db::init_db(&db_url)
        .await
        .expect("Failed to initialize SQLite database");

    let session_secret = load_or_create_session_secret(&data_dir);
    let cookie_secure = std::env::var("COOKIE_SECURE")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);

    let http_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .expect("Failed to build HTTP client");

    let state = AppState {
        db,
        session_secret,
        http_client,
        uploads_dir,
        cookie_secure,
        payments: PaymentConfig::from_env(),
    };

    // Background reservation reaper for unpaid gateway checkouts
    let reaper_state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            if let Ok(released) = expire_stale_reservations(&reaper_state).await {
                if released > 0 {
                    tracing::info!(released, "Released expired unpaid order reservations");
                }
            }
        }
    });

    let app = build_router(state);

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8080);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));

    tracing::info!("REINCLO Rust server listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Failed to bind TCP listener");

    axum::serve(listener, app)
        .await
        .expect("Server crashed");
}
