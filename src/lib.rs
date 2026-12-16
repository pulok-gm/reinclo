pub mod auth;
pub mod db;
pub mod error;
pub mod handlers;
pub mod models;
pub mod services;
pub mod state;

use axum::{
    extract::{DefaultBodyLimit, Path, State},
    response::Html,
    routing::{delete, get, patch, post, put},
    Router,
};
use tower_http::{services::ServeDir, trace::TraceLayer};

use crate::{models::ProductRow, state::AppState};

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn product_deep_link(State(state): State<AppState>, Path(id): Path<String>) -> Html<String> {
    let base_html = tokio::fs::read_to_string("static/index.html")
        .await
        .unwrap_or_else(|_| "<h1>REINCLO</h1>".to_string());

    let row = sqlx::query_as::<_, ProductRow>(
        "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products WHERE id = ? OR UPPER(sku) = UPPER(?)",
    )
    .bind(&id)
    .bind(&id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();

    if let Some(p) = row {
        let title = format!(
            "{} ({}) — REINCLO // ARCHIVE 01",
            html_escape(&p.name),
            html_escape(&p.sku)
        );
        let desc = html_escape(&p.description);
        let meta = format!(
            "<title>{title}</title>\n  <meta name=\"description\" content=\"{desc}\" />\n  <meta property=\"og:title\" content=\"{title}\" />\n  <meta property=\"og:description\" content=\"{desc}\" />"
        );
        let updated = base_html.replacen(
            "<title>REINCLO // ARCHIVE 01 — Heavyweight Streetwear Jerseys</title>",
            &meta,
            1,
        );
        Html(updated)
    } else {
        Html(base_html)
    }
}

pub fn build_router(state: AppState) -> Router {
    let uploads_dir = state.uploads_dir.clone();

    let api_routes = Router::new()
        .route("/health", get(handlers::storefront::health))
        .route("/bootstrap", get(handlers::storefront::get_bootstrap))
        .route("/products", get(handlers::storefront::list_products))
        .route("/products/:id", get(handlers::storefront::get_product))
        .route(
            "/promo/validate",
            post(handlers::storefront::validate_promo),
        )
        .route("/checkout", post(handlers::storefront::checkout))
        .route("/orders/track", get(handlers::storefront::track_order))
        // Payment Gateways & Webhooks
        .route(
            "/payments/stripe/webhook",
            post(handlers::payments::stripe_webhook),
        )
        .route(
            "/payments/stripe/cancel",
            get(handlers::payments::stripe_cancel),
        )
        .route(
            "/payments/sslcommerz/ipn",
            post(handlers::payments::sslcommerz_ipn),
        )
        .route(
            "/payments/sslcommerz/success",
            post(handlers::payments::sslcommerz_success),
        )
        .route(
            "/payments/sslcommerz/fail",
            post(handlers::payments::sslcommerz_fail),
        )
        .route(
            "/payments/sslcommerz/cancel",
            post(handlers::payments::sslcommerz_cancel),
        )
        .route(
            "/payments/sandbox/complete",
            post(handlers::payments::sandbox_complete),
        )
        // Auth & Account
        .route("/auth/register", post(handlers::auth::register))
        .route("/auth/login", post(handlers::auth::login))
        .route("/auth/logout", post(handlers::auth::logout))
        .route("/auth/me", get(handlers::auth::me))
        .route(
            "/auth/password/forgot",
            post(handlers::auth::forgot_password),
        )
        .route("/auth/password/reset", post(handlers::auth::reset_password))
        .route("/account/profile", put(handlers::auth::update_profile))
        .route("/account/orders", get(handlers::auth::my_orders))
        .route(
            "/account/orders/:order_id/cancel",
            post(handlers::auth::cancel_my_order),
        )
        // Admin Operations
        .route("/admin/dashboard", get(handlers::admin::get_dashboard))
        .route("/admin/orders", get(handlers::admin::list_orders))
        .route(
            "/admin/orders/export.csv",
            get(handlers::admin::export_orders_csv),
        )
        .route("/admin/orders/:id", patch(handlers::admin::update_order))
        .route(
            "/admin/orders/:id/refund",
            post(handlers::admin::refund_order),
        )
        .route("/admin/products", post(handlers::admin::upsert_product))
        .route(
            "/admin/products/:id/stock",
            patch(handlers::admin::update_stock),
        )
        .route(
            "/admin/products/:id",
            delete(handlers::admin::delete_product),
        )
        .route(
            "/admin/upload",
            post(handlers::admin::upload_image).layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        )
        .route(
            "/admin/promos",
            get(handlers::admin::list_promos).post(handlers::admin::upsert_promo),
        )
        .route("/admin/promos/:code", delete(handlers::admin::delete_promo))
        .route(
            "/admin/settings",
            get(handlers::admin::get_settings).put(handlers::admin::update_settings),
        )
        .route("/admin/sheets/test", post(handlers::admin::test_sheet))
        .route(
            "/admin/sheets/sync-pending",
            post(handlers::admin::sync_pending_sheets),
        )
        .route(
            "/admin/payments/expire-stale",
            post(handlers::admin::expire_stale_payments),
        );

    Router::new()
        .nest("/api", api_routes)
        .route("/products/:id", get(product_deep_link))
        .route("/payments/sandbox", get(handlers::payments::sandbox_page))
        .nest_service("/uploads", ServeDir::new(uploads_dir))
        .fallback_service(ServeDir::new("static"))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
