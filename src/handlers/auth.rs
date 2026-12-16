use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

use crate::{
    auth::{
        build_clear_cookie, build_session_cookie, create_session_token, hash_password,
        verify_password, AuthUser,
    },
    db::{restore_order_stock_tx, ORDER_COLS},
    error::AppError,
    models::{OrderItemRecord, OrderRow, OrderWithItems, UserPublic, UserRow},
    state::AppState,
};

static RATE_LIMITS: std::sync::OnceLock<Mutex<HashMap<String, Vec<Instant>>>> =
    std::sync::OnceLock::new();

fn rate_limit(key: &str, max_attempts: usize) -> Result<(), AppError> {
    let mut limits = RATE_LIMITS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| AppError::Internal("Rate limiter unavailable".to_string()))?;
    let cutoff = Instant::now() - Duration::from_secs(15 * 60);
    let attempts = limits.entry(key.to_string()).or_default();
    attempts.retain(|attempt| *attempt > cutoff);
    if attempts.len() >= max_attempts {
        return Err(AppError::TooManyRequests(
            "Too many attempts. Please wait before trying again.".to_string(),
        ));
    }
    attempts.push(Instant::now());
    Ok(())
}

fn reset_token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub full_name: Option<String>,
}

pub async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> Result<(HeaderMap, Json<UserPublic>), AppError> {
    let email = req.email.trim().to_lowercase();
    rate_limit(&format!("register:{email}"), 5)?;
    if !email.contains('@') || email.len() < 5 {
        return Err(AppError::BadRequest(
            "Valid email address is required".to_string(),
        ));
    }
    if req.password.len() < 12 {
        return Err(AppError::BadRequest(
            "Password must be at least 12 characters".to_string(),
        ));
    }

    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE LOWER(email) = ?")
        .bind(&email)
        .fetch_one(&state.db)
        .await?;
    if existing > 0 {
        return Err(AppError::Conflict(
            "An account with this email already exists".to_string(),
        ));
    }

    let id = Uuid::new_v4().to_string();
    let hash = hash_password(&req.password)?;
    let full_name = req.full_name.unwrap_or_default().trim().to_string();
    let now = Utc::now().timestamp_millis();

    sqlx::query(
        "INSERT INTO users (id, email, password_hash, full_name, phone, default_address, default_city, role, created_at) VALUES (?, ?, ?, ?, '', '', '', 'customer', ?)",
    )
    .bind(&id)
    .bind(&email)
    .bind(&hash)
    .bind(&full_name)
    .bind(now)
    .execute(&state.db)
    .await?;

    let token = create_session_token(&state.session_secret, &id, "customer")?;
    let cookie = build_session_cookie(&token, state.cookie_secure);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie)
            .map_err(|e| AppError::Internal(format!("Header error: {e}")))?,
    );

    Ok((
        headers,
        Json(UserPublic {
            id,
            email,
            full_name,
            phone: String::new(),
            default_address: String::new(),
            default_city: String::new(),
            role: "customer".to_string(),
        }),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> Result<(HeaderMap, Json<UserPublic>), AppError> {
    let email = req.email.trim().to_lowercase();
    rate_limit(&format!("login:{email}"), 10)?;
    let user = sqlx::query_as::<_, UserRow>(
        "SELECT id, email, password_hash, full_name, phone, default_address, default_city, role, created_at FROM users WHERE LOWER(email) = ?",
    )
    .bind(&email)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::Unauthorized("Invalid email or password".to_string()))?;

    if !verify_password(&req.password, &user.password_hash) {
        return Err(AppError::Unauthorized(
            "Invalid email or password".to_string(),
        ));
    }

    let token = create_session_token(&state.session_secret, &user.id, &user.role)?;
    let cookie = build_session_cookie(&token, state.cookie_secure);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie)
            .map_err(|e| AppError::Internal(format!("Header error: {e}")))?,
    );

    Ok((headers, Json(UserPublic::from(user))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgotPasswordRequest {
    pub email: String,
}

pub async fn forgot_password(
    State(state): State<AppState>,
    Json(req): Json<ForgotPasswordRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let email = req.email.trim().to_lowercase();
    rate_limit(&format!("forgot:{email}"), 3)?;

    let user = sqlx::query_as::<_, UserRow>(
        "SELECT id, email, password_hash, full_name, phone, default_address, default_city, role, created_at FROM users WHERE LOWER(email) = ?",
    )
    .bind(&email)
    .fetch_optional(&state.db)
    .await?;

    if let Some(user) = user {
        let token = Uuid::new_v4().simple().to_string();
        let token_hash = reset_token_hash(&token);
        let now = Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO password_reset_tokens (token_hash, user_id, expires_at, used_at, created_at) VALUES (?, ?, ?, NULL, ?)",
        )
        .bind(&token_hash)
        .bind(&user.id)
        .bind(now + 30 * 60)
        .bind(now)
        .execute(&state.db)
        .await?;

        if std::env::var("PASSWORD_RESET_DEV_TOKEN")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false)
        {
            return Ok(Json(json!({
                "ok": true,
                "message": "If an account exists, a reset link has been created.",
                "developmentToken": token
            })));
        }
    }

    Ok(Json(json!({
        "ok": true,
        "message": "If an account exists, a reset link has been created."
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetPasswordRequest {
    pub token: String,
    pub password: String,
}

pub async fn reset_password(
    State(state): State<AppState>,
    Json(req): Json<ResetPasswordRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if req.password.len() < 12 {
        return Err(AppError::BadRequest(
            "Password must be at least 12 characters".to_string(),
        ));
    }

    let token_hash = reset_token_hash(req.token.trim());
    let now = Utc::now().timestamp();
    let mut tx = state.db.begin().await?;
    let user_id: Option<String> = sqlx::query_scalar(
        "SELECT user_id FROM password_reset_tokens WHERE token_hash = ? AND used_at IS NULL AND expires_at >= ?",
    )
    .bind(&token_hash)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(user_id) = user_id else {
        return Err(AppError::BadRequest(
            "Reset token is invalid or expired".to_string(),
        ));
    };

    let hash = hash_password(&req.password)?;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
        .bind(&hash)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE password_reset_tokens SET used_at = ? WHERE token_hash = ?")
        .bind(now)
        .bind(&token_hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE password_reset_tokens SET used_at = ? WHERE user_id = ? AND used_at IS NULL",
    )
    .bind(now)
    .bind(&user_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Json(json!({ "ok": true, "message": "Password updated" })))
}

pub async fn logout(
    State(state): State<AppState>,
) -> Result<(HeaderMap, Json<serde_json::Value>), AppError> {
    let cookie = build_clear_cookie(state.cookie_secure);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie)
            .map_err(|e| AppError::Internal(format!("Header error: {e}")))?,
    );
    Ok((headers, Json(json!({ "ok": true }))))
}

pub async fn me(AuthUser(user): AuthUser) -> Json<UserPublic> {
    Json(UserPublic::from(user))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProfileRequest {
    pub full_name: String,
    pub phone: String,
    pub default_address: String,
    pub default_city: String,
}

pub async fn update_profile(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Json(req): Json<UpdateProfileRequest>,
) -> Result<Json<UserPublic>, AppError> {
    sqlx::query(
        "UPDATE users SET full_name = ?, phone = ?, default_address = ?, default_city = ? WHERE id = ?",
    )
    .bind(req.full_name.trim())
    .bind(req.phone.trim())
    .bind(req.default_address.trim())
    .bind(req.default_city.trim())
    .bind(&user.id)
    .execute(&state.db)
    .await?;

    let updated = sqlx::query_as::<_, UserRow>(
        "SELECT id, email, password_hash, full_name, phone, default_address, default_city, role, created_at FROM users WHERE id = ?",
    )
    .bind(&user.id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(UserPublic::from(updated)))
}

pub async fn my_orders(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<Json<Vec<OrderWithItems>>, AppError> {
    let sql = format!(
        "SELECT {ORDER_COLS} FROM orders WHERE user_id = ? OR LOWER(email) = LOWER(?) ORDER BY created_at DESC"
    );
    let orders = sqlx::query_as::<_, OrderRow>(&sql)
        .bind(&user.id)
        .bind(&user.email)
        .fetch_all(&state.db)
        .await?;

    let mut result = Vec::with_capacity(orders.len());
    for order in orders {
        let items = sqlx::query_as::<_, OrderItemRecord>(
            "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
        )
        .bind(&order.order_id)
        .fetch_all(&state.db)
        .await?;
        result.push(OrderWithItems { order, items });
    }

    Ok(Json(result))
}

pub async fn cancel_my_order(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(order_id): Path<String>,
) -> Result<Json<OrderWithItems>, AppError> {
    let mut tx = state.db.begin().await?;
    let find_sql = format!("SELECT {ORDER_COLS} FROM orders WHERE UPPER(order_id) = UPPER(?)");
    let order = sqlx::query_as::<_, OrderRow>(&find_sql)
        .bind(&order_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound("Order not found".to_string()))?;

    let owns = order.user_id.as_deref() == Some(user.id.as_str())
        || order.email.eq_ignore_ascii_case(&user.email);
    if !owns && user.role != "admin" {
        return Err(AppError::Forbidden("You do not own this order".to_string()));
    }
    if order.status != "Order Placed" {
        return Err(AppError::BadRequest(
            "Only orders in 'Order Placed' status can be cancelled online".to_string(),
        ));
    }

    let items = sqlx::query_as::<_, OrderItemRecord>(
        "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
    )
    .bind(&order.order_id)
    .fetch_all(&mut *tx)
    .await?;

    let now = Utc::now().timestamp_millis();
    restore_order_stock_tx(&mut tx, &items, now).await?;

    sqlx::query(
        "UPDATE orders SET status = 'Cancelled', payment_expires_at = NULL, tracking_note = 'Cancelled by customer; inventory restored', updated_at = ? WHERE order_id = ?",
    )
    .bind(now)
    .bind(&order.order_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let get_sql = format!("SELECT {ORDER_COLS} FROM orders WHERE order_id = ?");
    let updated = sqlx::query_as::<_, OrderRow>(&get_sql)
        .bind(&order.order_id)
        .fetch_one(&state.db)
        .await?;

    Ok(Json(OrderWithItems {
        order: updated,
        items,
    }))
}
