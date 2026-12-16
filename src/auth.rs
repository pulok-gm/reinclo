use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    async_trait,
    extract::FromRequestParts,
    http::{header, request::Parts},
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::{error::AppError, models::UserRow, state::AppState};

type HmacSha256 = Hmac<Sha256>;

pub const SESSION_COOKIE_NAME: &str = "reinclo_session";
const SESSION_TTL_SECS: i64 = 60 * 60 * 24 * 7; // 7 days

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPayload {
    pub uid: String,
    pub role: String,
    pub exp: i64,
}

pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(format!("Password hash failed: {e}")))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn create_session_token(secret: &[u8], uid: &str, role: &str) -> Result<String, AppError> {
    let payload = SessionPayload {
        uid: uid.to_string(),
        role: role.to_string(),
        exp: Utc::now().timestamp() + SESSION_TTL_SECS,
    };
    let json = serde_json::to_vec(&payload)
        .map_err(|e| AppError::Internal(format!("Session serialize error: {e}")))?;
    let payload_hex = hex::encode(json);

    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| AppError::Internal(format!("HMAC init error: {e}")))?;
    mac.update(payload_hex.as_bytes());
    let sig_hex = hex::encode(mac.finalize().into_bytes());

    Ok(format!("{payload_hex}.{sig_hex}"))
}

pub fn verify_session_token(secret: &[u8], token: &str) -> Option<SessionPayload> {
    let (payload_hex, sig_hex) = token.split_once('.')?;
    let sig_bytes = hex::decode(sig_hex).ok()?;

    let mut mac = HmacSha256::new_from_slice(secret).ok()?;
    mac.update(payload_hex.as_bytes());
    mac.verify_slice(&sig_bytes).ok()?;

    let json_bytes = hex::decode(payload_hex).ok()?;
    let payload: SessionPayload = serde_json::from_slice(&json_bytes).ok()?;
    if payload.exp < Utc::now().timestamp() {
        return None;
    }
    Some(payload)
}

pub fn build_session_cookie(token: &str, secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL_SECS}{sec}"
    )
}

pub fn build_clear_cookie(secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{sec}")
}

fn extract_cookie<'a>(parts: &'a Parts, name: &str) -> Option<&'a str> {
    let cookie_header = parts.headers.get(header::COOKIE)?.to_str().ok()?;
    for pair in cookie_header.split(';') {
        let trimmed = pair.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim() == name {
                return Some(v.trim());
            }
        }
    }
    None
}

pub struct OptionalUser(pub Option<UserRow>);

#[async_trait]
impl FromRequestParts<AppState> for OptionalUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let Some(token) = extract_cookie(parts, SESSION_COOKIE_NAME) else {
            return Ok(OptionalUser(None));
        };
        let Some(payload) = verify_session_token(&state.session_secret, token) else {
            return Ok(OptionalUser(None));
        };
        let user = sqlx::query_as::<_, UserRow>(
            "SELECT id, email, password_hash, full_name, phone, default_address, default_city, role, created_at FROM users WHERE id = ?",
        )
        .bind(&payload.uid)
        .fetch_optional(&state.db)
        .await?;

        Ok(OptionalUser(user))
    }
}

pub struct AuthUser(pub UserRow);

#[async_trait]
impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let OptionalUser(maybe) = OptionalUser::from_request_parts(parts, state).await?;
        let user =
            maybe.ok_or_else(|| AppError::Unauthorized("Authentication required".to_string()))?;
        Ok(AuthUser(user))
    }
}

pub struct AdminUser(pub UserRow);

#[async_trait]
impl FromRequestParts<AppState> for AdminUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let AuthUser(user) = AuthUser::from_request_parts(parts, state).await?;
        if user.role != "admin" {
            return Err(AppError::Forbidden("Admin privileges required".to_string()));
        }
        Ok(AdminUser(user))
    }
}
