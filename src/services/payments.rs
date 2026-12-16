use chrono::Utc;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

use crate::{
    db::{fetch_order_with_items, restore_order_stock_tx, ORDER_COLS},
    error::AppError,
    models::{OrderItemRecord, OrderRow, OrderWithItems},
    services::sheets::{sync_order_and_record, USD_TO_BDT},
    state::AppState,
};

type HmacSha256 = Hmac<Sha256>;

pub struct PaymentSessionResult {
    pub provider: String,
    pub session_id: String,
    pub payment_url: String,
}

pub fn sign_sandbox_token(
    secret: &[u8],
    order_id: &str,
    expires_at: i64,
) -> Result<String, AppError> {
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| AppError::Internal(format!("HMAC error: {e}")))?;
    mac.update(format!("{order_id}:{expires_at}").as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

pub fn verify_sandbox_token(secret: &[u8], order_id: &str, expires_at: i64, sig_hex: &str) -> bool {
    let Ok(sig_bytes) = hex::decode(sig_hex) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return false;
    };
    mac.update(format!("{order_id}:{expires_at}").as_bytes());
    mac.verify_slice(&sig_bytes).is_ok()
}

pub fn verify_stripe_signature(webhook_secret: &str, sig_header: &str, raw_body: &[u8]) -> bool {
    let mut timestamp: Option<i64> = None;
    let mut signatures: Vec<&str> = Vec::new();

    for part in sig_header.split(',') {
        let part = part.trim();
        if let Some(t) = part.strip_prefix("t=") {
            timestamp = t.parse::<i64>().ok();
        } else if let Some(v1) = part.strip_prefix("v1=") {
            signatures.push(v1);
        }
    }

    let Some(ts) = timestamp else {
        return false;
    };
    let now_secs = Utc::now().timestamp();
    if (now_secs - ts).abs() > 300 {
        return false;
    }

    let mut signed_payload = format!("{ts}.").into_bytes();
    signed_payload.extend_from_slice(raw_body);

    for sig_hex in signatures {
        let Ok(sig_bytes) = hex::decode(sig_hex) else {
            continue;
        };
        let Ok(mut mac) = HmacSha256::new_from_slice(webhook_secret.as_bytes()) else {
            continue;
        };
        mac.update(&signed_payload);
        if mac.verify_slice(&sig_bytes).is_ok() {
            return true;
        }
    }

    false
}

#[derive(Deserialize)]
struct StripeSessionResponse {
    id: String,
    url: Option<String>,
}

#[derive(Deserialize)]
struct SslCommerzInitResponse {
    status: Option<String>,
    #[serde(rename = "GatewayPageURL")]
    gateway_page_url: Option<String>,
    sessionkey: Option<String>,
    failedreason: Option<String>,
}

pub async fn create_payment_session(
    state: &AppState,
    order: &OrderWithItems,
) -> Result<PaymentSessionResult, AppError> {
    let o = &order.order;
    let base = &state.payments.public_base_url;

    // 1. Live Stripe Checkout for Card payments when configured
    if o.payment_method == "Card" {
        if let Some(secret_key) = &state.payments.stripe_secret_key {
            let amount_cents = ((o.total_usd * 100.0).round() as i64).max(50);
            let success_url = format!("{base}/?payment=success&orderId={}", o.order_id);
            let cancel_url = format!("{base}/api/payments/stripe/cancel?orderId={}", o.order_id);
            let item_name = format!("REINCLO Order {}", o.order_id);
            let amount_str = amount_cents.to_string();

            let params = [
                ("mode", "payment"),
                ("client_reference_id", o.order_id.as_str()),
                ("customer_email", o.email.as_str()),
                ("success_url", success_url.as_str()),
                ("cancel_url", cancel_url.as_str()),
                ("line_items[0][price_data][currency]", "usd"),
                (
                    "line_items[0][price_data][unit_amount]",
                    amount_str.as_str(),
                ),
                (
                    "line_items[0][price_data][product_data][name]",
                    item_name.as_str(),
                ),
                ("line_items[0][quantity]", "1"),
                ("metadata[order_id]", o.order_id.as_str()),
            ];

            let resp = state
                .http_client
                .post("https://api.stripe.com/v1/checkout/sessions")
                .bearer_auth(secret_key)
                .form(&params)
                .send()
                .await
                .map_err(|e| AppError::Internal(format!("Stripe request failed: {e}")))?;

            if !resp.status().is_success() {
                let err_text = resp.text().await.unwrap_or_default();
                return Err(AppError::Internal(format!("Stripe init error: {err_text}")));
            }

            let session: StripeSessionResponse = resp
                .json()
                .await
                .map_err(|e| AppError::Internal(format!("Stripe parse error: {e}")))?;
            let url = session.url.ok_or_else(|| {
                AppError::Internal("Stripe did not return checkout URL".to_string())
            })?;

            return Ok(PaymentSessionResult {
                provider: "stripe".to_string(),
                session_id: session.id,
                payment_url: url,
            });
        }
    }

    // 2. Live SSLCommerz Checkout for bKash / Nagad (or Card fallback) when configured
    if let (Some(store_id), Some(store_passwd)) = (
        &state.payments.sslcommerz_store_id,
        &state.payments.sslcommerz_store_passwd,
    ) {
        let endpoint = if state.payments.sslcommerz_sandbox {
            "https://sandbox.sslcommerz.com/gwprocess/v4/api.php"
        } else {
            "https://securepay.sslcommerz.com/gwprocess/v4/api.php"
        };

        let bdt_amount = ((o.total_usd * USD_TO_BDT).round() as i64)
            .max(10)
            .to_string();
        let success_url = format!("{base}/api/payments/sslcommerz/success");
        let fail_url = format!("{base}/api/payments/sslcommerz/fail");
        let cancel_url = format!("{base}/api/payments/sslcommerz/cancel");
        let ipn_url = format!("{base}/api/payments/sslcommerz/ipn");
        let product_names = order
            .items
            .iter()
            .map(|i| format!("{} ({})", i.name, i.size))
            .collect::<Vec<_>>()
            .join(", ");

        let params = [
            ("store_id", store_id.as_str()),
            ("store_passwd", store_passwd.as_str()),
            ("total_amount", bdt_amount.as_str()),
            ("currency", "BDT"),
            ("tran_id", o.order_id.as_str()),
            ("success_url", success_url.as_str()),
            ("fail_url", fail_url.as_str()),
            ("cancel_url", cancel_url.as_str()),
            ("ipn_url", ipn_url.as_str()),
            ("shipping_method", "Courier"),
            ("product_name", product_names.as_str()),
            ("product_category", "Streetwear"),
            ("product_profile", "physical-goods"),
            ("cus_name", o.customer_name.as_str()),
            ("cus_email", o.email.as_str()),
            ("cus_add1", o.address.as_str()),
            ("cus_city", o.city.as_str()),
            ("cus_country", "Bangladesh"),
            ("cus_phone", o.phone.as_str()),
            ("num_of_item", "1"),
        ];

        let resp = state
            .http_client
            .post(endpoint)
            .form(&params)
            .send()
            .await
            .map_err(|e| AppError::Internal(format!("SSLCommerz request failed: {e}")))?;

        let parsed: SslCommerzInitResponse = resp
            .json()
            .await
            .map_err(|e| AppError::Internal(format!("SSLCommerz parse error: {e}")))?;

        if parsed.status.as_deref() != Some("SUCCESS") {
            let reason = parsed
                .failedreason
                .unwrap_or_else(|| "Unknown error".to_string());
            return Err(AppError::Internal(format!(
                "SSLCommerz init failed: {reason}"
            )));
        }

        let url = parsed
            .gateway_page_url
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::Internal("SSLCommerz missing GatewayPageURL".to_string()))?;

        return Ok(PaymentSessionResult {
            provider: "sslcommerz".to_string(),
            session_id: parsed.sessionkey.unwrap_or_default(),
            payment_url: url,
        });
    }

    // 3. Built-in Signed Sandbox Gateway when live keys are not configured
    let expires_at = o.payment_expires_at.unwrap_or_else(|| {
        Utc::now().timestamp_millis() + state.payments.reservation_ttl_mins * 60_000
    });
    let sig = sign_sandbox_token(&state.session_secret, &o.order_id, expires_at)?;
    let url = format!(
        "/payments/sandbox?orderId={}&expires={expires_at}&sig={sig}",
        o.order_id
    );

    Ok(PaymentSessionResult {
        provider: "sandbox".to_string(),
        session_id: format!("sbx-{}", o.order_id),
        payment_url: url,
    })
}

pub async fn mark_order_paid(
    state: &AppState,
    order_id: &str,
    provider: &str,
    provider_ref: &str,
    amount: f64,
    currency: &str,
    raw_payload: &str,
) -> Result<OrderWithItems, AppError> {
    let now = Utc::now().timestamp_millis();
    let mut tx = state.db.begin().await?;

    let sql = format!("SELECT {ORDER_COLS} FROM orders WHERE UPPER(order_id) = UPPER(?)");
    let order = sqlx::query_as::<_, OrderRow>(&sql)
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Order {order_id} not found")))?;

    // Idempotent return if already paid
    if order.payment_status == "Paid" {
        tx.commit().await?;
        return fetch_order_with_items(&state.db, &order.order_id)
            .await?
            .ok_or_else(|| AppError::NotFound("Order not found".to_string()));
    }

    if order.status == "Cancelled" {
        return Err(AppError::Conflict(
            "Order was cancelled or expired before payment completed".to_string(),
        ));
    }

    let note = format!(
        "Payment verified via {} ({})",
        provider.to_uppercase(),
        provider_ref
    );

    sqlx::query(
        r#"
        UPDATE orders SET
            payment_provider = ?,
            payment_status = 'Paid',
            payment_ref = ?,
            payment_expires_at = NULL,
            status = CASE WHEN status = 'Order Placed' THEN 'Confirmed' ELSE status END,
            tracking_note = ?,
            updated_at = ?
        WHERE order_id = ?
        "#,
    )
    .bind(provider)
    .bind(provider_ref)
    .bind(&note)
    .bind(now)
    .bind(&order.order_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO payment_events (order_id, provider, event_type, provider_ref, amount, currency, status, raw_payload, created_at) VALUES (?, ?, 'payment_succeeded', ?, ?, ?, 'Paid', ?, ?)",
    )
    .bind(&order.order_id)
    .bind(provider)
    .bind(provider_ref)
    .bind(amount)
    .bind(currency)
    .bind(raw_payload)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let full = fetch_order_with_items(&state.db, &order.order_id)
        .await?
        .ok_or_else(|| AppError::NotFound("Order not found".to_string()))?;

    let pool_clone = state.db.clone();
    let client_clone = state.http_client.clone();
    let order_clone = full.clone();
    tokio::spawn(async move {
        sync_order_and_record(&pool_clone, &client_clone, order_clone).await;
    });

    Ok(full)
}

pub async fn cancel_unpaid_order_and_restore_stock(
    state: &AppState,
    order_id: &str,
    next_payment_status: &str,
    tracking_note: &str,
    provider: &str,
    raw_payload: &str,
) -> Result<Option<OrderWithItems>, AppError> {
    let now = Utc::now().timestamp_millis();
    let mut tx = state.db.begin().await?;

    let sql = format!("SELECT {ORDER_COLS} FROM orders WHERE UPPER(order_id) = UPPER(?)");
    let Some(order) = sqlx::query_as::<_, OrderRow>(&sql)
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(None);
    };

    if order.status != "Order Placed" || order.payment_status != "Pending Payment" {
        tx.commit().await?;
        return fetch_order_with_items(&state.db, &order.order_id)
            .await
            .map_err(AppError::from);
    }

    let items = sqlx::query_as::<_, OrderItemRecord>(
        "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
    )
    .bind(&order.order_id)
    .fetch_all(&mut *tx)
    .await?;

    restore_order_stock_tx(&mut tx, &items, now).await?;

    sqlx::query(
        r#"
        UPDATE orders SET
            status = 'Cancelled',
            payment_status = ?,
            payment_expires_at = NULL,
            tracking_note = ?,
            updated_at = ?
        WHERE order_id = ?
        "#,
    )
    .bind(next_payment_status)
    .bind(tracking_note)
    .bind(now)
    .bind(&order.order_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO payment_events (order_id, provider, event_type, provider_ref, amount, currency, status, raw_payload, created_at) VALUES (?, ?, 'payment_closed', '', ?, ?, ?, ?, ?)",
    )
    .bind(&order.order_id)
    .bind(provider)
    .bind(order.total_usd)
    .bind(&order.currency)
    .bind(next_payment_status)
    .bind(raw_payload)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    fetch_order_with_items(&state.db, &order.order_id)
        .await
        .map_err(AppError::from)
}

pub async fn expire_stale_reservations(state: &AppState) -> Result<usize, AppError> {
    let now = Utc::now().timestamp_millis();
    let stale_ids: Vec<String> = sqlx::query_scalar(
        "SELECT order_id FROM orders WHERE payment_status = 'Pending Payment' AND payment_expires_at IS NOT NULL AND payment_expires_at < ? AND status = 'Order Placed'",
    )
    .bind(now)
    .fetch_all(&state.db)
    .await?;

    let mut expired = 0usize;
    for oid in stale_ids {
        if let Ok(Some(res)) = cancel_unpaid_order_and_restore_stock(
            state,
            &oid,
            "Expired",
            "Payment window expired; reserved stock restored",
            "reaper",
            "",
        )
        .await
        {
            if res.order.status == "Cancelled" {
                expired += 1;
            }
        }
    }
    Ok(expired)
}
