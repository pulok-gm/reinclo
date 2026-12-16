use axum::{
    extract::{Path, Query, State},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use uuid::Uuid;

use crate::{
    auth::OptionalUser,
    db::{fetch_order_with_items, ORDER_COLS},
    error::AppError,
    models::{
        OrderItemRecord, OrderRow, OrderWithItems, PaymentGatewayCapabilities, Product, ProductRow,
        PromoCode, PublicStoreSettings, ShippingZoneInfo, StoreSettingsRow, UserPublic,
    },
    services::{
        payments::{cancel_unpaid_order_and_restore_stock, create_payment_session},
        sheets::{sync_order_and_record, USD_TO_BDT, USD_TO_GBP},
    },
    state::AppState,
};

pub fn shipping_zones() -> Vec<ShippingZoneInfo> {
    vec![
        ShippingZoneInfo {
            id: "dhaka".to_string(),
            label: "Inside Dhaka Express".to_string(),
            eta: "1–2 Business Days".to_string(),
            fee_usd: 2.0,
            free_over_usd: Some(100.0),
        },
        ShippingZoneInfo {
            id: "bangladesh".to_string(),
            label: "Outside Dhaka Courier".to_string(),
            eta: "2–4 Business Days".to_string(),
            fee_usd: 3.5,
            free_over_usd: Some(120.0),
        },
        ShippingZoneInfo {
            id: "international".to_string(),
            label: "Worldwide DHL / FedEx".to_string(),
            eta: "5–9 Business Days".to_string(),
            fee_usd: 18.0,
            free_over_usd: Some(220.0),
        },
    ]
}

fn find_shipping_zone(zone_id: &str) -> Option<ShippingZoneInfo> {
    shipping_zones().into_iter().find(|z| z.id == zone_id)
}

fn compute_shipping_usd(zone: &ShippingZoneInfo, after_discount_usd: f64) -> f64 {
    if let Some(threshold) = zone.free_over_usd {
        if after_discount_usd >= threshold {
            return 0.0;
        }
    }
    zone.fee_usd
}

fn round_usd(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn normalize_phone(p: &str) -> String {
    p.chars().filter(|c| c.is_ascii_digit()).collect()
}

pub async fn health(State(state): State<AppState>) -> Result<Json<serde_json::Value>, AppError> {
    sqlx::query("SELECT 1")
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(Json(
        json!({ "status": "ok", "service": "reinclo", "database": "ok" }),
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapResponse {
    pub products: Vec<Product>,
    pub settings: PublicStoreSettings,
    pub user: Option<UserPublic>,
}

pub async fn get_bootstrap(
    State(state): State<AppState>,
    OptionalUser(user): OptionalUser,
) -> Result<Json<BootstrapResponse>, AppError> {
    let rows = sqlx::query_as::<_, ProductRow>(
        "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products ORDER BY sku ASC",
    )
    .fetch_all(&state.db)
    .await?;

    let products: Vec<Product> = rows.into_iter().map(ProductRow::into_product).collect();

    let s = sqlx::query_as::<_, StoreSettingsRow>(
        "SELECT id, announcement_text, edition_tag, hero_headline, hero_subtext, featured_promo_code, sheet_webhook_url, sheet_auto_sync FROM store_settings WHERE id = 1",
    )
    .fetch_one(&state.db)
    .await?;

    let settings = PublicStoreSettings {
        announcement_text: s.announcement_text,
        edition_tag: s.edition_tag,
        hero_headline: s.hero_headline,
        hero_subtext: s.hero_subtext,
        featured_promo_code: s.featured_promo_code,
        usd_to_bdt: USD_TO_BDT,
        usd_to_gbp: USD_TO_GBP,
        shipping_zones: shipping_zones(),
        payment_gateways: PaymentGatewayCapabilities {
            stripe_live: state.payments.has_stripe(),
            sslcommerz_live: state.payments.has_sslcommerz(),
            sandbox_fallback: !state.payments.has_stripe() || !state.payments.has_sslcommerz(),
        },
    };

    Ok(Json(BootstrapResponse {
        products,
        settings,
        user: user.map(UserPublic::from),
    }))
}

pub async fn list_products(State(state): State<AppState>) -> Result<Json<Vec<Product>>, AppError> {
    let rows = sqlx::query_as::<_, ProductRow>(
        "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products ORDER BY sku ASC",
    )
    .fetch_all(&state.db)
    .await?;

    Ok(Json(
        rows.into_iter().map(ProductRow::into_product).collect(),
    ))
}

pub async fn get_product(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Product>, AppError> {
    let row = sqlx::query_as::<_, ProductRow>(
        "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products WHERE id = ? OR UPPER(sku) = UPPER(?)",
    )
    .bind(&id)
    .bind(&id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::NotFound("Product not found".to_string()))?;

    Ok(Json(row.into_product()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoValidateRequest {
    pub code: String,
    pub subtotal_usd: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoValidateResponse {
    pub valid: bool,
    pub code: String,
    pub discount_type: String,
    pub discount_value: f64,
    pub discount_usd: f64,
    pub message: String,
}

fn evaluate_promo(promo: &PromoCode, subtotal_usd: f64, now_ms: i64) -> Result<f64, String> {
    if !promo.active {
        return Err("Promo code is inactive".to_string());
    }
    if let Some(exp) = promo.expires_at {
        if now_ms > exp {
            return Err("Promo code has expired".to_string());
        }
    }
    if let Some(max) = promo.max_uses {
        if promo.uses_count >= max {
            return Err("Promo code usage limit reached".to_string());
        }
    }
    if subtotal_usd < promo.min_order_usd {
        return Err(format!(
            "Minimum order of ${:.0} required for this code",
            promo.min_order_usd
        ));
    }

    let raw = if promo.discount_type == "percent" {
        subtotal_usd * (promo.discount_value / 100.0)
    } else {
        promo.discount_value
    };
    Ok(round_usd(raw.min(subtotal_usd).max(0.0)))
}

pub async fn validate_promo(
    State(state): State<AppState>,
    Json(req): Json<PromoValidateRequest>,
) -> Result<Json<PromoValidateResponse>, AppError> {
    let code = req.code.trim().to_uppercase();
    if code.is_empty() {
        return Err(AppError::BadRequest("Enter a promo code".to_string()));
    }

    let promo = sqlx::query_as::<_, PromoCode>(
        "SELECT code, discount_type, discount_value, min_order_usd, max_uses, uses_count, expires_at, active, created_at FROM promo_codes WHERE UPPER(code) = ?",
    )
    .bind(&code)
    .fetch_optional(&state.db)
    .await?;

    let Some(promo) = promo else {
        return Ok(Json(PromoValidateResponse {
            valid: false,
            code,
            discount_type: "percent".to_string(),
            discount_value: 0.0,
            discount_usd: 0.0,
            message: "Invalid promo code".to_string(),
        }));
    };

    let now_ms = Utc::now().timestamp_millis();
    match evaluate_promo(&promo, req.subtotal_usd.max(0.0), now_ms) {
        Ok(discount_usd) => {
            let label = if promo.discount_type == "percent" {
                format!("{}% off", promo.discount_value as i64)
            } else {
                format!("${:.0} off", promo.discount_value)
            };
            Ok(Json(PromoValidateResponse {
                valid: true,
                code: promo.code,
                discount_type: promo.discount_type,
                discount_value: promo.discount_value,
                discount_usd,
                message: format!("Applied ({label})"),
            }))
        }
        Err(msg) => Ok(Json(PromoValidateResponse {
            valid: false,
            code: promo.code,
            discount_type: promo.discount_type,
            discount_value: promo.discount_value,
            discount_usd: 0.0,
            message: msg,
        })),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutItemInput {
    pub product_id: String,
    pub size: String,
    pub qty: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutRequest {
    pub customer_name: String,
    pub email: String,
    pub phone: String,
    pub address: String,
    pub city: String,
    pub shipping_zone: String,
    pub payment_method: String,
    pub payment_ref: Option<String>,
    pub currency: String,
    pub promo_code: Option<String>,
    pub items: Vec<CheckoutItemInput>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutResponse {
    #[serde(flatten)]
    pub order: OrderWithItems,
    pub payment_required: bool,
    pub payment_url: Option<String>,
}

pub async fn checkout(
    State(state): State<AppState>,
    OptionalUser(user): OptionalUser,
    Json(req): Json<CheckoutRequest>,
) -> Result<Json<CheckoutResponse>, AppError> {
    let customer_name = req.customer_name.trim().to_string();
    let email = req.email.trim().to_lowercase();
    let phone = req.phone.trim().to_string();
    let address = req.address.trim().to_string();
    let city = req.city.trim().to_string();

    if customer_name.is_empty()
        || !email.contains('@')
        || phone.len() < 6
        || address.is_empty()
        || city.is_empty()
    {
        return Err(AppError::BadRequest(
            "Please complete all required shipping fields".to_string(),
        ));
    }

    let zone = find_shipping_zone(req.shipping_zone.trim())
        .ok_or_else(|| AppError::BadRequest("Invalid shipping zone".to_string()))?;

    let payment_method = match req.payment_method.trim() {
        "Cash on Delivery" | "bKash / Nagad" | "Card" => req.payment_method.trim().to_string(),
        _ => {
            return Err(AppError::BadRequest(
                "Unsupported payment method".to_string(),
            ))
        }
    };

    let currency = match req.currency.trim().to_uppercase().as_str() {
        "BDT" | "USD" | "GBP" => req.currency.trim().to_uppercase(),
        _ => "BDT".to_string(),
    };

    if req.items.is_empty() {
        return Err(AppError::BadRequest("Your bag is empty".to_string()));
    }

    // Aggregate identical (product_id, size) pairs so duplicate lines cannot bypass stock checks
    let mut merged: HashMap<(String, String), i64> = HashMap::new();
    for item in req.items {
        let sz = item.size.trim().to_uppercase();
        if !matches!(sz.as_str(), "S" | "M" | "L" | "XL" | "XXL") {
            return Err(AppError::BadRequest(format!("Invalid size: {}", item.size)));
        }
        if item.qty <= 0 || item.qty > 20 {
            return Err(AppError::BadRequest(
                "Item quantity must be between 1 and 20".to_string(),
            ));
        }
        *merged
            .entry((item.product_id.trim().to_string(), sz))
            .or_insert(0) += item.qty;
    }

    let now = Utc::now().timestamp_millis();
    let mut tx = state.db.begin().await?;

    let mut subtotal_usd = 0.0_f64;
    let mut resolved_items: Vec<(String, String, String, String, i64, f64)> = Vec::new();

    // Sort keys deterministically to avoid lock contention
    let mut sorted_keys: Vec<(String, String)> = merged.keys().cloned().collect();
    sorted_keys.sort();

    for (product_id, size) in sorted_keys {
        let qty = merged[&(product_id.clone(), size.clone())];

        let prod = sqlx::query_as::<_, ProductRow>(
            "SELECT id, sku, name, category, price_usd, badge, fabric, description, image_mode, image_url, gallery_json, svg_config_json, stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at FROM products WHERE id = ?",
        )
        .bind(&product_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            AppError::BadRequest(format!("Product {product_id} is no longer available"))
        })?;

        let stock_col = match size.as_str() {
            "S" => "stock_s",
            "M" => "stock_m",
            "L" => "stock_l",
            "XL" => "stock_xl",
            "XXL" => "stock_xxl",
            _ => unreachable!(),
        };

        let available = match size.as_str() {
            "S" => prod.stock_s,
            "M" => prod.stock_m,
            "L" => prod.stock_l,
            "XL" => prod.stock_xl,
            "XXL" => prod.stock_xxl,
            _ => 0,
        };

        if available < qty {
            return Err(AppError::Conflict(format!(
                "Insufficient stock for {} (Size {}): only {} left",
                prod.name, size, available
            )));
        }

        let update_sql = format!(
            "UPDATE products SET {stock_col} = {stock_col} - ?, updated_at = ? WHERE id = ? AND {stock_col} >= ?"
        );
        let res = sqlx::query(&update_sql)
            .bind(qty)
            .bind(now)
            .bind(&prod.id)
            .bind(qty)
            .execute(&mut *tx)
            .await?;

        if res.rows_affected() != 1 {
            return Err(AppError::Conflict(format!(
                "Stock changed for {} (Size {}). Please refresh and try again.",
                prod.name, size
            )));
        }

        subtotal_usd += prod.price_usd * (qty as f64);
        resolved_items.push((prod.id, prod.sku, prod.name, size, qty, prod.price_usd));
    }

    subtotal_usd = round_usd(subtotal_usd);

    // Evaluate and atomically increment promo code if provided
    let mut applied_promo: Option<String> = None;
    let mut discount_usd = 0.0_f64;

    if let Some(raw_code) = req.promo_code {
        let code = raw_code.trim().to_uppercase();
        if !code.is_empty() {
            let promo = sqlx::query_as::<_, PromoCode>(
                "SELECT code, discount_type, discount_value, min_order_usd, max_uses, uses_count, expires_at, active, created_at FROM promo_codes WHERE UPPER(code) = ?",
            )
            .bind(&code)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::BadRequest(format!("Invalid promo code: {code}")))?;

            let disc = evaluate_promo(&promo, subtotal_usd, now).map_err(AppError::BadRequest)?;

            let inc_res = sqlx::query(
                "UPDATE promo_codes SET uses_count = uses_count + 1 WHERE code = ? AND (max_uses IS NULL OR uses_count < max_uses)",
            )
            .bind(&promo.code)
            .execute(&mut *tx)
            .await?;

            if inc_res.rows_affected() != 1 {
                return Err(AppError::Conflict(
                    "Promo code usage limit was just reached".to_string(),
                ));
            }

            discount_usd = disc;
            applied_promo = Some(promo.code);
        }
    }

    let after_discount = round_usd((subtotal_usd - discount_usd).max(0.0));
    let shipping_usd = round_usd(compute_shipping_usd(&zone, after_discount));
    let total_usd = round_usd(after_discount + shipping_usd);

    let short_hex = Uuid::new_v4().simple().to_string()[..6].to_uppercase();
    let order_id = format!("RC-{short_hex}");

    let payment_ref = req.payment_ref.unwrap_or_default().trim().to_string();
    let is_cod = payment_method == "Cash on Delivery";
    let payment_required = !is_cod && payment_ref.is_empty();

    let (payment_provider, payment_status, payment_expires_at, tracking_note) = if is_cod {
        (
            "cod",
            "Unpaid (COD)",
            None,
            "Order logged at REINCLO Warehouse",
        )
    } else if !payment_ref.is_empty() {
        (
            "manual",
            "Pending Verification",
            None,
            "Manual TrxID submitted; awaiting verification",
        )
    } else {
        let exp = now + state.payments.reservation_ttl_mins * 60_000;
        (
            "gateway",
            "Pending Payment",
            Some(exp),
            "Stock reserved; awaiting payment completion",
        )
    };

    let courier_name = match zone.id.as_str() {
        "dhaka" => "REINCLO Dhaka Express",
        "bangladesh" => "Steadfast / Pathao Courier",
        _ => "DHL Express Worldwide",
    };

    let user_id = user.as_ref().map(|u| u.id.clone());

    sqlx::query(
        r#"
        INSERT INTO orders (
            id, order_id, user_id, customer_name, email, phone, address, city, shipping_zone,
            payment_method, payment_provider, payment_session_id, payment_status, payment_ref, payment_expires_at,
            promo_code, subtotal_usd, discount_usd, shipping_usd, total_usd, currency,
            status, courier_name, tracking_note, sheet_sync_status, sheet_sync_error,
            created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '', ?, ?, ?, ?, ?, ?, ?, ?, ?, 'Order Placed', ?, ?, 'Pending', NULL, ?, ?)
        "#,
    )
    .bind(&order_id)
    .bind(&order_id)
    .bind(&user_id)
    .bind(&customer_name)
    .bind(&email)
    .bind(&phone)
    .bind(&address)
    .bind(&city)
    .bind(&zone.label)
    .bind(&payment_method)
    .bind(payment_provider)
    .bind(payment_status)
    .bind(&payment_ref)
    .bind(payment_expires_at)
    .bind(&applied_promo)
    .bind(subtotal_usd)
    .bind(discount_usd)
    .bind(shipping_usd)
    .bind(total_usd)
    .bind(&currency)
    .bind(courier_name)
    .bind(tracking_note)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    for (product_id, sku, name, size, qty, price_usd) in resolved_items {
        sqlx::query(
            "INSERT INTO order_items (order_id, product_id, sku, name, size, qty, price_usd) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&order_id)
        .bind(&product_id)
        .bind(&sku)
        .bind(&name)
        .bind(&size)
        .bind(qty)
        .bind(price_usd)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    let mut full_order = fetch_order_with_items(&state.db, &order_id)
        .await?
        .ok_or_else(|| AppError::Internal("Order missing after commit".to_string()))?;

    let mut payment_url = None;
    if payment_required {
        match create_payment_session(&state, &full_order).await {
            Ok(session) => {
                sqlx::query(
                    "UPDATE orders SET payment_provider = ?, payment_session_id = ? WHERE order_id = ?",
                )
                .bind(&session.provider)
                .bind(&session.session_id)
                .bind(&order_id)
                .execute(&state.db)
                .await?;
                full_order.order.payment_provider = session.provider;
                full_order.order.payment_session_id = session.session_id;
                payment_url = Some(session.payment_url);
            }
            Err(err) => {
                let _ = cancel_unpaid_order_and_restore_stock(
                    &state,
                    &order_id,
                    "Failed",
                    "Failed to initialize payment gateway; inventory restored",
                    "gateway",
                    "",
                )
                .await;
                return Err(err);
            }
        }
    } else {
        // Trigger asynchronous server-side Google Sheets sync for COD/manual orders
        let pool_clone = state.db.clone();
        let client_clone = state.http_client.clone();
        let order_clone = full_order.clone();
        tokio::spawn(async move {
            sync_order_and_record(&pool_clone, &client_clone, order_clone).await;
        });
    }

    Ok(Json(CheckoutResponse {
        order: full_order,
        payment_required,
        payment_url,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackQuery {
    pub order_id: String,
    pub contact: Option<String>,
}

pub async fn track_order(
    State(state): State<AppState>,
    OptionalUser(user): OptionalUser,
    Query(q): Query<TrackQuery>,
) -> Result<Json<OrderWithItems>, AppError> {
    let order_id = q.order_id.trim().to_uppercase();
    if order_id.is_empty() {
        return Err(AppError::BadRequest("Order ID is required".to_string()));
    }

    let sql = format!("SELECT {ORDER_COLS} FROM orders WHERE UPPER(order_id) = ?");
    let order = sqlx::query_as::<_, OrderRow>(&sql)
        .bind(&order_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("No order found with ID {order_id}")))?;

    let is_owner_or_admin = match &user {
        Some(u) if u.role == "admin" => true,
        Some(u) => {
            order.user_id.as_deref() == Some(u.id.as_str())
                || order.email.eq_ignore_ascii_case(&u.email)
        }
        None => false,
    };

    if !is_owner_or_admin {
        let contact = q.contact.unwrap_or_default().trim().to_string();
        if contact.is_empty() {
            return Err(AppError::Unauthorized(
                "Enter the email or phone number used at checkout to track this order".to_string(),
            ));
        }
        let email_match = order.email.eq_ignore_ascii_case(&contact);
        let req_digits = normalize_phone(&contact);
        let ord_digits = normalize_phone(&order.phone);
        let phone_match = !req_digits.is_empty()
            && (ord_digits == req_digits
                || (req_digits.len() >= 4 && ord_digits.ends_with(&req_digits)));

        if !email_match && !phone_match {
            return Err(AppError::Forbidden(
                "Contact details do not match this order".to_string(),
            ));
        }
    }

    let items = sqlx::query_as::<_, OrderItemRecord>(
        "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
    )
    .bind(&order.order_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(OrderWithItems { order, items }))
}
