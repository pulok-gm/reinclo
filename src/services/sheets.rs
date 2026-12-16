use serde_json::json;
use sqlx::SqlitePool;

use crate::models::{OrderWithItems, StoreSettingsRow};

pub const USD_TO_BDT: f64 = 120.0;
pub const USD_TO_GBP: f64 = 0.79;

pub fn format_price_from_usd(usd_amount: f64, currency: &str) -> String {
    match currency {
        "BDT" => format!("৳{}", (usd_amount * USD_TO_BDT).round() as i64),
        "GBP" => format!("£{}", (usd_amount * USD_TO_GBP).round() as i64),
        _ => format!("${}", usd_amount.round() as i64),
    }
}

pub async fn push_order_to_sheet(
    client: &reqwest::Client,
    webhook_url: &str,
    data: &OrderWithItems,
) -> Result<(), String> {
    let url = webhook_url.trim();
    if url.is_empty() {
        return Err("Webhook URL is not configured".to_string());
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Invalid webhook URL scheme".to_string());
    }

    let items_summary = data
        .items
        .iter()
        .map(|i| format!("{}x {} ({})", i.qty, i.name, i.size))
        .collect::<Vec<_>>()
        .join("; ");

    let date_str = chrono::DateTime::from_timestamp_millis(data.order.created_at)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| data.order.created_at.to_string());

    let payload = json!({
        "orderId": data.order.order_id,
        "date": date_str,
        "customer": data.order.customer_name,
        "email": data.order.email,
        "phone": data.order.phone,
        "address": format!("{}, {} ({})", data.order.address, data.order.city, data.order.shipping_zone),
        "items": items_summary,
        "total": format_price_from_usd(data.order.total_usd, &data.order.currency),
        "totalUSD": format!("{:.2}", data.order.total_usd),
        "currency": data.order.currency,
        "payment": format!("{} ({})", data.order.payment_method, data.order.payment_status),
        "status": data.order.status,
    });

    let resp = client
        .post(url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }

    Ok(())
}

pub async fn sync_order_and_record(
    pool: &SqlitePool,
    client: &reqwest::Client,
    order_with_items: OrderWithItems,
) {
    let settings = sqlx::query_as::<_, StoreSettingsRow>(
        "SELECT id, announcement_text, edition_tag, hero_headline, hero_subtext, featured_promo_code, sheet_webhook_url, sheet_auto_sync FROM store_settings WHERE id = 1",
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(settings) = settings else {
        return;
    };

    if !settings.sheet_auto_sync || settings.sheet_webhook_url.trim().is_empty() {
        return;
    }

    match push_order_to_sheet(client, &settings.sheet_webhook_url, &order_with_items).await {
        Ok(()) => {
            let _ = sqlx::query(
                "UPDATE orders SET sheet_sync_status = 'Synced', sheet_sync_error = NULL WHERE order_id = ?",
            )
            .bind(&order_with_items.order.order_id)
            .execute(pool)
            .await;
        }
        Err(err) => {
            let _ = sqlx::query(
                "UPDATE orders SET sheet_sync_status = 'Failed', sheet_sync_error = ? WHERE order_id = ?",
            )
            .bind(&err)
            .bind(&order_with_items.order.order_id)
            .execute(pool)
            .await;
        }
    }
}
