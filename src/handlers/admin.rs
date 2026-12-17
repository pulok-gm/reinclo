use axum::{
    extract::{Multipart, Path, State},
    http::{header, HeaderMap, HeaderValue},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};


use serde_json::json;
use uuid::Uuid;

use crate::{
    auth::AdminUser,
    db::{fetch_order_with_items, restore_order_stock_tx, ORDER_COLS},
    error::AppError,
    models::{
        OrderItemRecord, OrderRow, OrderWithItems, Product, ProductRow, PromoCode, StockMap,
        StoreSettingsRow, SvgConfig,
    },
    services::{
        payments::expire_stale_reservations,
        sheets::{format_price_from_usd, push_order_to_sheet},
    },
    state::AppState,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardStats {
    pub total_revenue_usd: f64,
    pub paid_revenue_usd: f64,
    pub pending_payments: usize,
    pub total_orders: usize,
    pub active_skus: usize,
    pub low_stock_alerts: usize,
    pub pending_sheet_sync: usize,
    pub stripe_live: bool,
    pub sslcommerz_live: bool,
    pub recent_orders: Vec<OrderWithItems>,
}

pub async fn get_dashboard(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<DashboardStats>, AppError> {
    let sql = format!("SELECT {ORDER_COLS} FROM orders ORDER BY created_at DESC");
    let orders = sqlx::query_as::<_, OrderRow>(&sql)
        .fetch_all(&state.db)
        .await?;

    let products = sqlx::query_as::<_, ProductRow>(
        "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products",
    )
    .fetch_all(&state.db)
    .await?;

    let total_revenue_usd: f64 = orders
        .iter()
        .filter(|o| o.status != "Cancelled")
        .map(|o| o.total_usd)
        .sum();

    let paid_revenue_usd: f64 = orders
        .iter()
        .filter(|o| o.status != "Cancelled" && o.payment_status == "Paid")
        .map(|o| o.total_usd)
        .sum();

    let pending_payments = orders
        .iter()
        .filter(|o| o.status != "Cancelled" && o.payment_status == "Pending Payment")
        .count();

    let mut low_stock_alerts = 0usize;
    for p in &products {
        for q in [p.stock_s, p.stock_m, p.stock_l, p.stock_xl, p.stock_xxl] {
            if q <= 2 {
                low_stock_alerts += 1;
            }
        }
    }

    let pending_sheet_sync = orders
        .iter()
        .filter(|o| o.sheet_sync_status != "Synced")
        .count();

    let mut recent_orders = Vec::new();
    for o in orders.iter().take(6) {
        let items = sqlx::query_as::<_, OrderItemRecord>(
            "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
        )
        .bind(&o.order_id)
        .fetch_all(&state.db)
        .await?;
        recent_orders.push(OrderWithItems {
            order: o.clone(),
            items,
        });
    }

    Ok(Json(DashboardStats {
        total_revenue_usd,
        paid_revenue_usd,
        pending_payments,
        total_orders: orders.len(),
        active_skus: products.len(),
        low_stock_alerts,
        pending_sheet_sync,
        stripe_live: state.payments.has_stripe(),
        sslcommerz_live: state.payments.has_sslcommerz(),
        recent_orders,
    }))
}

pub async fn expire_stale_payments(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<serde_json::Value>, AppError> {
    let released = expire_stale_reservations(&state).await?;
    Ok(Json(json!({ "released": released })))
}

pub async fn list_orders(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<Vec<OrderWithItems>>, AppError> {
    let sql = format!("SELECT {ORDER_COLS} FROM orders ORDER BY created_at DESC");
    let orders = sqlx::query_as::<_, OrderRow>(&sql)
        .fetch_all(&state.db)
        .await?;

    let mut out = Vec::with_capacity(orders.len());
    for o in orders {
        let items = sqlx::query_as::<_, OrderItemRecord>(
            "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
        )
        .bind(&o.order_id)
        .fetch_all(&state.db)
        .await?;
        out.push(OrderWithItems { order: o, items });
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOrderRequest {
    pub status: String,
    pub payment_status: Option<String>,
    pub courier_name: Option<String>,
    pub tracking_note: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundOrderRequest {
    pub reason: Option<String>,
}

pub async fn refund_order(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Path(order_id): Path<String>,
    Json(req): Json<RefundOrderRequest>,
) -> Result<Json<OrderWithItems>, AppError> {
    let mut tx = state.db.begin().await?;
    let find_sql = format!("SELECT {ORDER_COLS} FROM orders WHERE UPPER(order_id) = UPPER(?)");
    let existing = sqlx::query_as::<_, OrderRow>(&find_sql)
        .bind(&order_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound("Order not found".to_string()))?;

    if existing.payment_status == "Refunded" {
        tx.commit().await?;
        return fetch_order_with_items(&state.db, &existing.order_id)
            .await?
            .ok_or_else(|| AppError::NotFound("Order not found".to_string()))
            .map(Json);
    }

    if existing.payment_status != "Paid" {
        return Err(AppError::BadRequest(
            "Only paid orders can be refunded".to_string(),
        ));
    }

    let items = sqlx::query_as::<_, OrderItemRecord>(
        "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
    )
    .bind(&existing.order_id)
    .fetch_all(&mut *tx)
    .await?;

    if existing.status != "Cancelled" {
        let now = Utc::now().timestamp_millis();
        restore_order_stock_tx(&mut tx, &items, now).await?;
    }

    let now = Utc::now().timestamp_millis();
    let reason = req
        .reason
        .unwrap_or_else(|| "Refund requested by administrator".to_string());
    let tracking_note = format!("Refunded: {}", reason.trim());

    sqlx::query(
        "UPDATE orders SET payment_status = 'Refunded', status = 'Cancelled', tracking_note = ?, updated_at = ? WHERE order_id = ?",
    )
    .bind(&tracking_note)
    .bind(now)
    .bind(&existing.order_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO payment_events (order_id, provider, event_type, provider_ref, amount, currency, status, raw_payload, created_at) VALUES (?, 'admin', 'refund', '', ?, ?, 'Refunded', ?, ?)",
    )
    .bind(&existing.order_id)
    .bind(existing.total_usd)
    .bind(&existing.currency)
    .bind(&reason)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    fetch_order_with_items(&state.db, &existing.order_id)
        .await?
        .ok_or_else(|| AppError::NotFound("Order not found".to_string()))
        .map(Json)
}

pub async fn update_order(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Path(order_id): Path<String>,
    Json(req): Json<UpdateOrderRequest>,
) -> Result<Json<OrderWithItems>, AppError> {
    let status = req.status.trim();
    if !matches!(
        status,
        "Order Placed" | "Confirmed" | "Packed" | "Shipped" | "Delivered" | "Cancelled"
    ) {
        return Err(AppError::BadRequest(format!("Invalid status: {status}")));
    }

    let mut tx = state.db.begin().await?;
    let find_sql = format!("SELECT {ORDER_COLS} FROM orders WHERE UPPER(order_id) = UPPER(?)");
    let existing = sqlx::query_as::<_, OrderRow>(&find_sql)
        .bind(&order_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound("Order not found".to_string()))?;

    let items = sqlx::query_as::<_, OrderItemRecord>(
        "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
    )
    .bind(&existing.order_id)
    .fetch_all(&mut *tx)
    .await?;

    let now = Utc::now().timestamp_millis();

    // Restore stock when transitioning into Cancelled for the first time
    if status == "Cancelled" && existing.status != "Cancelled" {
        restore_order_stock_tx(&mut tx, &items, now).await?;
    }

    let next_payment_status = req
        .payment_status
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.payment_status);
    let next_courier = req
        .courier_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.courier_name);

    sqlx::query(
        "UPDATE orders SET status = ?, payment_status = ?, courier_name = ?, tracking_note = ?, updated_at = ? WHERE order_id = ?",
    )
    .bind(status)
    .bind(&next_payment_status)
    .bind(&next_courier)
    .bind(req.tracking_note.trim())
    .bind(now)
    .bind(&existing.order_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let get_sql = format!("SELECT {ORDER_COLS} FROM orders WHERE order_id = ?");
    let updated = sqlx::query_as::<_, OrderRow>(&get_sql)
        .bind(&existing.order_id)
        .fetch_one(&state.db)
        .await?;

    Ok(Json(OrderWithItems {
        order: updated,
        items,
    }))
}

fn csv_escape(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub async fn export_orders_csv(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<(HeaderMap, String), AppError> {
    let sql = format!("SELECT {ORDER_COLS} FROM orders ORDER BY created_at DESC");
    let orders = sqlx::query_as::<_, OrderRow>(&sql)
        .fetch_all(&state.db)
        .await?;

    let mut lines = vec![
        "Order ID,Date,Customer,Email,Phone,Address,Zone,Items,Subtotal USD,Discount USD,Shipping USD,Total,Currency,Payment,Payment Status,Status,Sheet Sync"
            .to_string(),
    ];

    for o in orders {
        let items = sqlx::query_as::<_, OrderItemRecord>(
            "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
        )
        .bind(&o.order_id)
        .fetch_all(&state.db)
        .await?;

        let items_str = items
            .iter()
            .map(|i| format!("{}x {} ({})", i.qty, i.name, i.size))
            .collect::<Vec<_>>()
            .join("; ");
        let date_str = chrono::DateTime::from_timestamp_millis(o.created_at)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_default();

        let row = [
            csv_escape(&o.order_id),
            csv_escape(&date_str),
            csv_escape(&o.customer_name),
            csv_escape(&o.email),
            csv_escape(&o.phone),
            csv_escape(&format!("{}, {}", o.address, o.city)),
            csv_escape(&o.shipping_zone),
            csv_escape(&items_str),
            csv_escape(&format!("{:.2}", o.subtotal_usd)),
            csv_escape(&format!("{:.2}", o.discount_usd)),
            csv_escape(&format!("{:.2}", o.shipping_usd)),
            csv_escape(&format_price_from_usd(o.total_usd, &o.currency)),
            csv_escape(&o.currency),
            csv_escape(&o.payment_method),
            csv_escape(&o.payment_status),
            csv_escape(&o.status),
            csv_escape(&o.sheet_sync_status),
        ]
        .join(",");
        lines.push(row);
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    let fname = format!(
        "attachment; filename=\"REINCLO-Orders-{}.csv\"",
        Utc::now().format("%Y-%m-%d")
    );
    if let Ok(val) = HeaderValue::from_str(&fname) {
        headers.insert(header::CONTENT_DISPOSITION, val);
    }

    Ok((headers, lines.join("\n")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertProductRequest {
    pub id: Option<String>,
    pub sku: String,
    pub name: String,
    pub category: String,
    pub price_usd: f64,
    pub badge: String,
    pub fabric: String,
    pub description: String,
    pub image_mode: String,
    pub image_url: String,
    pub gallery_urls: Option<Vec<String>>,
    pub svg_config: SvgConfig,
    pub stock: StockMap,
}

pub async fn upsert_product(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Json(req): Json<UpsertProductRequest>,
) -> Result<Json<Product>, AppError> {
    let sku = req.sku.trim().to_uppercase();
    let name = req.name.trim().to_string();
    if sku.is_empty() || name.is_empty() {
        return Err(AppError::BadRequest(
            "Product name and SKU are required".to_string(),
        ));
    }
    if req.price_usd <= 0.0 {
        return Err(AppError::BadRequest(
            "Price must be greater than 0".to_string(),
        ));
    }

    let id = req
        .id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let slug: String = sku
                .to_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            let suffix = &Uuid::new_v4().simple().to_string()[..4];
            format!("{slug}-{suffix}")
        });

    let now = Utc::now().timestamp_millis();
    let svg_json = serde_json::to_string(&req.svg_config)
        .map_err(|e| AppError::BadRequest(format!("Invalid SVG config: {e}")))?;
    let gallery_json = serde_json::to_string(&req.gallery_urls.unwrap_or_default())
        .map_err(|e| AppError::BadRequest(format!("Invalid gallery: {e}")))?;

    let existing: Option<i64> = sqlx::query_scalar("SELECT created_at FROM products WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await?;

    if existing.is_some() {
        sqlx::query(
            r#"
            UPDATE products SET
                sku = ?, name = ?, category = ?, price_usd = ?, badge = ?, fabric = ?,
                description = ?, image_mode = ?, image_url = ?, gallery_json = ?,
                svg_config_json = ?, stock_s = ?, stock_m = ?, stock_l = ?, stock_xl = ?,
                stock_xxl = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(&sku)
        .bind(&name)
        .bind(req.category.trim())
        .bind(req.price_usd)
        .bind(req.badge.trim())
        .bind(req.fabric.trim())
        .bind(req.description.trim())
        .bind(req.image_mode.trim())
        .bind(req.image_url.trim())
        .bind(&gallery_json)
        .bind(&svg_json)
        .bind(req.stock.s.max(0))
        .bind(req.stock.m.max(0))
        .bind(req.stock.l.max(0))
        .bind(req.stock.xl.max(0))
        .bind(req.stock.xxl.max(0))
        .bind(now)
        .bind(&id)
        .execute(&state.db)
        .await?;
    } else {
        sqlx::query(
            r#"
            INSERT INTO products (
                id, sku, name, category, price_usd, badge, fabric, description,
                image_mode, image_url, gallery_json, svg_config_json,
                stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&sku)
        .bind(&name)
        .bind(req.category.trim())
        .bind(req.price_usd)
        .bind(req.badge.trim())
        .bind(req.fabric.trim())
        .bind(req.description.trim())
        .bind(req.image_mode.trim())
        .bind(req.image_url.trim())
        .bind(&gallery_json)
        .bind(&svg_json)
        .bind(req.stock.s.max(0))
        .bind(req.stock.m.max(0))
        .bind(req.stock.l.max(0))
        .bind(req.stock.xl.max(0))
        .bind(req.stock.xxl.max(0))
        .bind(now)
        .bind(now)
        .execute(&state.db)
        .await?;
    }

    let row = sqlx::query_as::<_, ProductRow>(
        "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(row.into_product()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockUpdateRequest {
    pub stock: StockMap,
}

pub async fn update_stock(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Path(id): Path<String>,
    Json(req): Json<StockUpdateRequest>,
) -> Result<Json<Product>, AppError> {
    let now = Utc::now().timestamp_millis();
    let res = sqlx::query(
        "UPDATE products SET stock_s = ?, stock_m = ?, stock_l = ?, stock_xl = ?, stock_xxl = ?, updated_at = ? WHERE id = ?",
    )
    .bind(req.stock.s.max(0))
    .bind(req.stock.m.max(0))
    .bind(req.stock.l.max(0))
    .bind(req.stock.xl.max(0))
    .bind(req.stock.xxl.max(0))
    .bind(now)
    .bind(&id)
    .execute(&state.db)
    .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Product not found".to_string()));
    }

    let row = sqlx::query_as::<_, ProductRow>(
        "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(row.into_product()))
}

pub async fn delete_product(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let res = sqlx::query("DELETE FROM products WHERE id = ?")
        .bind(&id)
        .execute(&state.db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Product not found".to_string()));
    }
    Ok(Json(json!({ "deleted": id })))
}

fn detect_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else {
        None
    }
}

pub async fn upload_image(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    mut multipart: Multipart,
) -> Result<Json<serde_json::Value>, AppError> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("Multipart error: {e}")))?
    {
        if field.name() != Some("file") {
            continue;
        }
        let data = field
            .bytes()
            .await
            .map_err(|e| AppError::BadRequest(format!("Failed reading file: {e}")))?;

        if data.is_empty() || data.len() > 5 * 1024 * 1024 {
            return Err(AppError::BadRequest(
                "Image must be between 1 byte and 5 MB".to_string(),
            ));
        }

        let ext = detect_image_ext(&data).ok_or_else(|| {
            AppError::BadRequest("Only PNG, JPEG, WebP, and GIF images are supported".to_string())
        })?;

        let filename = format!("{}.{ext}", Uuid::new_v4());
        let dest = state.uploads_dir.join(&filename);
        tokio::fs::write(&dest, &data)
            .await
            .map_err(|e| AppError::Internal(format!("Failed saving image: {e}")))?;

        return Ok(Json(json!({ "url": format!("/uploads/{filename}") })));
    }

    Err(AppError::BadRequest(
        "Missing 'file' upload field".to_string(),
    ))
}

pub async fn list_promos(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<Vec<PromoCode>>, AppError> {
    let promos = sqlx::query_as::<_, PromoCode>(
        "SELECT code, discount_type, discount_value, min_order_usd, max_uses, uses_count, expires_at, active, created_at FROM promo_codes ORDER BY created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(promos))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertPromoRequest {
    pub code: String,
    pub discount_type: String,
    pub discount_value: f64,
    pub min_order_usd: f64,
    pub max_uses: Option<i64>,
    pub active: bool,
}

pub async fn upsert_promo(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Json(req): Json<UpsertPromoRequest>,
) -> Result<Json<PromoCode>, AppError> {
    let code = req.code.trim().to_uppercase();
    if code.len() < 3
        || !code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AppError::BadRequest(
            "Promo code must be at least 3 alphanumeric characters".to_string(),
        ));
    }
    let dtype = match req.discount_type.as_str() {
        "percent" | "fixed" => req.discount_type.as_str(),
        _ => return Err(AppError::BadRequest("Invalid discount type".to_string())),
    };
    if req.discount_value <= 0.0 || (dtype == "percent" && req.discount_value > 90.0) {
        return Err(AppError::BadRequest("Invalid discount value".to_string()));
    }

    let now = Utc::now().timestamp_millis();
    sqlx::query(
        r#"
        INSERT INTO promo_codes (code, discount_type, discount_value, min_order_usd, max_uses, uses_count, expires_at, active, created_at)
        VALUES (?, ?, ?, ?, ?, 0, NULL, ?, ?)
        ON CONFLICT(code) DO UPDATE SET
            discount_type = excluded.discount_type,
            discount_value = excluded.discount_value,
            min_order_usd = excluded.min_order_usd,
            max_uses = excluded.max_uses,
            active = excluded.active
        "#,
    )
    .bind(&code)
    .bind(dtype)
    .bind(req.discount_value)
    .bind(req.min_order_usd.max(0.0))
    .bind(req.max_uses)
    .bind(req.active)
    .bind(now)
    .execute(&state.db)
    .await?;

    let promo = sqlx::query_as::<_, PromoCode>(
        "SELECT code, discount_type, discount_value, min_order_usd, max_uses, uses_count, expires_at, active, created_at FROM promo_codes WHERE code = ?",
    )
    .bind(&code)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(promo))
}

pub async fn delete_promo(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Path(code): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let res = sqlx::query("DELETE FROM promo_codes WHERE UPPER(code) = UPPER(?)")
        .bind(code.trim())
        .execute(&state.db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Promo code not found".to_string()));
    }
    Ok(Json(json!({ "deleted": code.to_uppercase() })))
}

pub async fn get_settings(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<StoreSettingsRow>, AppError> {
    let s = sqlx::query_as::<_, StoreSettingsRow>(
        "SELECT id, announcement_text, edition_tag, hero_headline, hero_subtext, featured_promo_code, sheet_webhook_url, sheet_auto_sync FROM store_settings WHERE id = 1",
    )
    .fetch_one(&state.db)
    .await?;
    Ok(Json(s))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettingsRequest {
    pub announcement_text: String,
    pub edition_tag: String,
    pub hero_headline: String,
    pub hero_subtext: String,
    pub featured_promo_code: String,
    pub sheet_webhook_url: String,
    pub sheet_auto_sync: bool,
}

pub async fn update_settings(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Json(req): Json<UpdateSettingsRequest>,
) -> Result<Json<StoreSettingsRow>, AppError> {
    sqlx::query(
        r#"
        UPDATE store_settings SET
            announcement_text = ?, edition_tag = ?, hero_headline = ?,
            hero_subtext = ?, featured_promo_code = ?, sheet_webhook_url = ?, sheet_auto_sync = ?
        WHERE id = 1
        "#,
    )
    .bind(req.announcement_text.trim())
    .bind(req.edition_tag.trim())
    .bind(req.hero_headline.trim())
    .bind(req.hero_subtext.trim())
    .bind(req.featured_promo_code.trim().to_uppercase())
    .bind(req.sheet_webhook_url.trim())
    .bind(req.sheet_auto_sync)
    .execute(&state.db)
    .await?;

    get_settings(State(state), AdminUser(_admin)).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestSheetRequest {
    pub webhook_url: Option<String>,
}

pub async fn test_sheet(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
    Json(req): Json<TestSheetRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let settings = sqlx::query_as::<_, StoreSettingsRow>(
        "SELECT id, announcement_text, edition_tag, hero_headline, hero_subtext, featured_promo_code, sheet_webhook_url, sheet_auto_sync FROM store_settings WHERE id = 1",
    )
    .fetch_one(&state.db)
    .await?;

    let url = req
        .webhook_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(settings.sheet_webhook_url);

    let now = Utc::now().timestamp_millis();
    let sample = OrderWithItems {
        order: OrderRow {
            id: "RC-TEST".to_string(),
            order_id: "RC-TEST".to_string(),
            user_id: None,
            customer_name: "REINCLO Test Drop".to_string(),
            email: "ops@reinclo.com".to_string(),
            phone: "+880 1700-000000".to_string(),
            address: "Warehouse 01".to_string(),
            city: "Dhaka".to_string(),
            shipping_zone: "Inside Dhaka Express".to_string(),
            payment_method: "Cash on Delivery".to_string(),
            payment_provider: "cod".to_string(),
            payment_session_id: String::new(),
            payment_status: "Unpaid (COD)".to_string(),
            payment_ref: String::new(),
            payment_expires_at: None,
            promo_code: None,
            subtotal_usd: 62.0,
            discount_usd: 0.0,
            shipping_usd: 2.0,
            total_usd: 64.0,
            currency: "BDT".to_string(),
            status: "Order Placed".to_string(),
            courier_name: "REINCLO Dhaka Express".to_string(),
            tracking_note: "Test row from Rust Admin Studio".to_string(),
            sheet_sync_status: "Pending".to_string(),
            sheet_sync_error: None,
            created_at: now,
            updated_at: now,
        },
        items: vec![OrderItemRecord {
            id: 0,
            order_id: "RC-TEST".to_string(),
            product_id: "rcl-001".to_string(),
            sku: "RCL-001".to_string(),
            name: "Obsidian Pitch Jersey".to_string(),
            size: "L".to_string(),
            qty: 1,
            price_usd: 62.0,
        }],
    };

    push_order_to_sheet(&state.http_client, &url, &sample)
        .await
        .map_err(AppError::BadRequest)?;

    Ok(Json(
        json!({ "ok": true, "message": "Test row synced to Google Sheet" }),
    ))
}

pub async fn sync_pending_sheets(
    State(state): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<serde_json::Value>, AppError> {
    let settings = sqlx::query_as::<_, StoreSettingsRow>(
        "SELECT id, announcement_text, edition_tag, hero_headline, hero_subtext, featured_promo_code, sheet_webhook_url, sheet_auto_sync FROM store_settings WHERE id = 1",
    )
    .fetch_one(&state.db)
    .await?;

    if settings.sheet_webhook_url.trim().is_empty() {
        return Err(AppError::BadRequest(
            "Configure and save your Google Apps Script Webhook URL first".to_string(),
        ));
    }

    let sql = format!("SELECT {ORDER_COLS} FROM orders WHERE sheet_sync_status != 'Synced' ORDER BY created_at ASC");
    let pending = sqlx::query_as::<_, OrderRow>(&sql)
        .fetch_all(&state.db)
        .await?;

    let mut synced = 0usize;
    let mut failed = 0usize;

    for o in pending {
        let items = sqlx::query_as::<_, OrderItemRecord>(
            "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
        )
        .bind(&o.order_id)
        .fetch_all(&state.db)
        .await?;
        let full = OrderWithItems {
            order: o.clone(),
            items,
        };
        match push_order_to_sheet(&state.http_client, &settings.sheet_webhook_url, &full).await {
            Ok(()) => {
                synced += 1;
                let _ = sqlx::query(
                    "UPDATE orders SET sheet_sync_status = 'Synced', sheet_sync_error = NULL WHERE order_id = ?",
                )
                .bind(&o.order_id)
                .execute(&state.db)
                .await;
            }
            Err(err) => {
                failed += 1;
                let _ = sqlx::query(
                    "UPDATE orders SET sheet_sync_status = 'Failed', sheet_sync_error = ? WHERE order_id = ?",
                )
                .bind(&err)
                .bind(&o.order_id)
                .execute(&state.db)
                .await;
            }
        }
    }

    Ok(Json(json!({ "synced": synced, "failed": failed })))
}
