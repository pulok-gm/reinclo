use axum::{
    body::Bytes,
    extract::{Form, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    db::fetch_order_with_items,
    error::AppError,
    services::{
        payments::{
            cancel_unpaid_order_and_restore_stock, mark_order_paid, verify_sandbox_token,
            verify_stripe_signature,
        },
        sheets::format_price_from_usd,
    },
    state::AppState,
};

fn html_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/* -----------------------------------------------------------------------
STRIPE WEBHOOK & CANCEL REDIRECT
----------------------------------------------------------------------- */
pub async fn stripe_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    let secret = state
        .payments
        .stripe_webhook_secret
        .as_deref()
        .ok_or_else(|| AppError::BadRequest("Stripe webhook secret not configured".to_string()))?;

    let sig = headers
        .get("Stripe-Signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| AppError::Unauthorized("Missing Stripe-Signature header".to_string()))?;

    if !verify_stripe_signature(secret, sig, &body) {
        return Err(AppError::Unauthorized(
            "Invalid Stripe signature".to_string(),
        ));
    }

    let event: Value = serde_json::from_slice(&body)
        .map_err(|e| AppError::BadRequest(format!("Invalid JSON payload: {e}")))?;
    let event_type = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let obj = &event["data"]["object"];
    let order_id = obj["metadata"]["order_id"]
        .as_str()
        .or_else(|| obj["client_reference_id"].as_str())
        .unwrap_or("");

    if order_id.is_empty() {
        return Ok(Json(json!({ "received": true, "ignored": "no order_id" })));
    }

    let raw_str = String::from_utf8_lossy(&body).to_string();

    if event_type == "checkout.session.completed" {
        let paid_status = obj["payment_status"].as_str().unwrap_or("");
        if paid_status == "paid" {
            let session_id = obj["id"].as_str().unwrap_or("stripe");
            let amount_total = obj["amount_total"].as_f64().unwrap_or(0.0) / 100.0;
            mark_order_paid(
                &state,
                order_id,
                "stripe",
                session_id,
                amount_total,
                "USD",
                &raw_str,
            )
            .await?;
        }
    } else if event_type == "checkout.session.expired" {
        cancel_unpaid_order_and_restore_stock(
            &state,
            order_id,
            "Expired",
            "Stripe checkout session expired; inventory restored",
            "stripe",
            &raw_str,
        )
        .await?;
    }

    Ok(Json(json!({ "received": true })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderIdQuery {
    pub order_id: String,
}

pub async fn stripe_cancel(
    State(state): State<AppState>,
    Query(q): Query<OrderIdQuery>,
) -> Redirect {
    let oid = q.order_id.trim().to_uppercase();
    let _ = cancel_unpaid_order_and_restore_stock(
        &state,
        &oid,
        "Cancelled",
        "Customer cancelled Stripe checkout; inventory restored",
        "stripe",
        "",
    )
    .await;
    Redirect::to(&format!("/?payment=cancelled&orderId={oid}"))
}

/* -----------------------------------------------------------------------
SSLCOMMERZ CALLBACKS & IPN VALIDATION
----------------------------------------------------------------------- */
#[derive(Deserialize, Debug)]
pub struct SslCommerzCallbackForm {
    pub tran_id: Option<String>,
    pub val_id: Option<String>,
    pub status: Option<String>,
    pub bank_tran_id: Option<String>,
}

#[derive(Deserialize)]
struct SslValidationResp {
    status: Option<String>,
    tran_id: Option<String>,
    val_id: Option<String>,
    amount: Option<String>,
}

async fn validate_and_complete_sslcommerz(
    state: &AppState,
    form: &SslCommerzCallbackForm,
) -> Result<String, AppError> {
    let tran_id = form
        .tran_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("Missing tran_id".to_string()))?;
    let val_id = form
        .val_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("Missing val_id".to_string()))?;

    let (Some(store_id), Some(store_passwd)) = (
        &state.payments.sslcommerz_store_id,
        &state.payments.sslcommerz_store_passwd,
    ) else {
        return Err(AppError::BadRequest(
            "SSLCommerz not configured".to_string(),
        ));
    };

    let validator_url = if state.payments.sslcommerz_sandbox {
        "https://sandbox.sslcommerz.com/validator/api/validationserverAPI.php"
    } else {
        "https://securepay.sslcommerz.com/validator/api/validationserverAPI.php"
    };

    let resp = state
        .http_client
        .get(validator_url)
        .query(&[
            ("val_id", val_id),
            ("store_id", store_id.as_str()),
            ("store_passwd", store_passwd.as_str()),
            ("format", "json"),
        ])
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("SSLCommerz validation error: {e}")))?;

    let validated: SslValidationResp = resp
        .json()
        .await
        .map_err(|e| AppError::Internal(format!("SSLCommerz parse error: {e}")))?;

    let vstatus = validated.status.as_deref().unwrap_or("");
    if !matches!(vstatus, "VALID" | "VALIDATED") {
        return Err(AppError::BadRequest(format!(
            "SSLCommerz transaction not valid ({vstatus})"
        )));
    }
    if validated.tran_id.as_deref() != Some(tran_id) {
        return Err(AppError::BadRequest("Transaction ID mismatch".to_string()));
    }

    let amount_bdt = validated
        .amount
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let order_with_items = fetch_order_with_items(&state.db, tran_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Order {tran_id} not found")))?;
    let expected_bdt =
        (order_with_items.order.total_usd * crate::services::sheets::USD_TO_BDT).round();
    if (amount_bdt - expected_bdt).abs() > 2.0 {
        return Err(AppError::BadRequest(format!(
            "Paid amount mismatch: expected {expected_bdt} BDT, got {amount_bdt} BDT"
        )));
    }
    let provider_ref = form
        .bank_tran_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(validated.val_id.as_deref())
        .unwrap_or(val_id);

    mark_order_paid(
        state,
        tran_id,
        "sslcommerz",
        provider_ref,
        amount_bdt,
        "BDT",
        &format!("val_id={val_id}"),
    )
    .await?;

    Ok(tran_id.to_string())
}

pub async fn sslcommerz_ipn(
    State(state): State<AppState>,
    Form(form): Form<SslCommerzCallbackForm>,
) -> impl IntoResponse {
    let status = form.status.as_deref().unwrap_or("");
    if matches!(status, "VALID" | "VALIDATED") {
        match validate_and_complete_sslcommerz(&state, &form).await {
            Ok(_) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
            Err(e) => e.into_response(),
        }
    } else if let Some(oid) = form.tran_id.as_deref() {
        let _ = cancel_unpaid_order_and_restore_stock(
            &state,
            oid,
            "Failed",
            "SSLCommerz payment failed; inventory restored",
            "sslcommerz",
            "",
        )
        .await;
        (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing tran_id" })),
        )
            .into_response()
    }
}

pub async fn sslcommerz_success(
    State(state): State<AppState>,
    Form(form): Form<SslCommerzCallbackForm>,
) -> Redirect {
    let oid = form.tran_id.clone().unwrap_or_default();
    match validate_and_complete_sslcommerz(&state, &form).await {
        Ok(id) => Redirect::to(&format!("/?payment=success&orderId={id}")),
        Err(_) => Redirect::to(&format!("/?payment=failed&orderId={oid}")),
    }
}

pub async fn sslcommerz_fail(
    State(state): State<AppState>,
    Form(form): Form<SslCommerzCallbackForm>,
) -> Redirect {
    let oid = form.tran_id.unwrap_or_default();
    if !oid.is_empty() {
        let _ = cancel_unpaid_order_and_restore_stock(
            &state,
            &oid,
            "Failed",
            "Payment failed at gateway; inventory restored",
            "sslcommerz",
            "",
        )
        .await;
    }
    Redirect::to(&format!("/?payment=failed&orderId={oid}"))
}

pub async fn sslcommerz_cancel(
    State(state): State<AppState>,
    Form(form): Form<SslCommerzCallbackForm>,
) -> Redirect {
    let oid = form.tran_id.unwrap_or_default();
    if !oid.is_empty() {
        let _ = cancel_unpaid_order_and_restore_stock(
            &state,
            &oid,
            "Cancelled",
            "Customer cancelled gateway checkout; inventory restored",
            "sslcommerz",
            "",
        )
        .await;
    }
    Redirect::to(&format!("/?payment=cancelled&orderId={oid}"))
}

/* -----------------------------------------------------------------------
BUILT-IN SIGNED SANDBOX GATEWAY (DEV / TEST MODE)
----------------------------------------------------------------------- */
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxPageQuery {
    pub order_id: String,
    pub expires: i64,
    pub sig: String,
}

pub async fn sandbox_page(
    State(state): State<AppState>,
    Query(q): Query<SandboxPageQuery>,
) -> Result<Html<String>, AppError> {
    let oid = q.order_id.trim().to_uppercase();
    if !verify_sandbox_token(&state.session_secret, &oid, q.expires, q.sig.trim()) {
        return Err(AppError::Forbidden(
            "Invalid sandbox payment signature".to_string(),
        ));
    }
    if Utc::now().timestamp_millis() > q.expires {
        return Err(AppError::BadRequest(
            "Payment session has expired".to_string(),
        ));
    }

    let order = fetch_order_with_items(&state.db, &oid)
        .await?
        .ok_or_else(|| AppError::NotFound("Order not found".to_string()))?;

    let amount_str = format_price_from_usd(order.order.total_usd, &order.order.currency);
    let items_html = order
        .items
        .iter()
        .map(|i| {
            format!(
                "<li>{}× {} ({})</li>",
                i.qty,
                html_esc(&i.name),
                html_esc(&i.size)
            )
        })
        .collect::<Vec<_>>()
        .join("");

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>REINCLO // Sandbox Gateway — {oid_esc}</title>
  <style>
    body {{ background:#060607; color:#F4F4F6; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; margin:0; display:flex; align-items:center; justify-content:center; min-height:100vh; padding:16px; }}
    .card {{ background:#111114; border:1px solid #26262C; max-width:460px; width:100%; padding:28px; border-radius:4px; }}
    .tag {{ color:#D9FF00; font-size:11px; letter-spacing:0.16em; text-transform:uppercase; }}
    h1 {{ font-family: sans-serif; font-size:24px; margin:8px 0 4px; letter-spacing:0.04em; }}
    .muted {{ color:#8A8A94; font-size:12px; line-height:1.5; }}
    .box {{ background:#060607; border:1px solid #26262C; padding:14px; margin:18px 0; font-size:12px; }}
    .total {{ font-size:18px; color:#D9FF00; font-weight:700; margin-top:10px; }}
    .btns {{ display:grid; gap:10px; margin-top:18px; }}
    button {{ cursor:pointer; font-family:inherit; font-size:12px; font-weight:700; text-transform:uppercase; letter-spacing:0.12em; padding:12px; border-radius:3px; border:1px solid #26262C; }}
    .pay {{ background:#D9FF00; color:#060607; border-color:#D9FF00; }}
    .fail {{ background:#18181C; color:#F87171; border-color:#7F1D1D; }}
    .cancel {{ background:#060607; color:#8A8A94; }}
  </style>
</head>
<body>
  <div class="card">
    <div class="tag">REINCLO // SIGNED SANDBOX GATEWAY</div>
    <h1>{method_esc}</h1>
    <p class="muted">Live Stripe/SSLCommerz keys are not configured in <code>.env</code>, so this signed test gateway simulates real webhook &amp; stock-reservation transitions.</p>
    <div class="box">
      <div><strong>ORDER:</strong> {oid_esc}</div>
      <div><strong>CUSTOMER:</strong> {cust_esc}</div>
      <div><strong>STATUS:</strong> {status_esc}</div>
      <ul style="padding-left:18px;margin:10px 0;">{items_html}</ul>
      <div class="total">AMOUNT DUE: {amount_esc}</div>
    </div>
    <div id="err" style="color:#F87171;font-size:12px;margin-bottom:8px;"></div>
    <div class="btns">
      <button class="pay" onclick="complete('approve')">Authorize Payment (Success)</button>
      <button class="fail" onclick="complete('fail')">Simulate Declined Payment</button>
      <button class="cancel" onclick="complete('cancel')">Cancel &amp; Restore Stock</button>
    </div>
  </div>
  <script>
    async function complete(action) {{
      const err = document.getElementById('err');
      err.textContent = '';
      try {{
        const res = await fetch('/api/payments/sandbox/complete', {{
          method: 'POST',
          headers: {{ 'Content-Type': 'application/json' }},
          body: JSON.stringify({{ orderId: {oid_json}, expires: {expires}, sig: {sig_json}, action }})
        }});
        const data = await res.json();
        if (!res.ok) throw new Error(data.error || 'Payment error');
        window.location.href = data.redirectUrl;
      }} catch (e) {{
        err.textContent = e.message;
      }}
    }}
  </script>
</body>
</html>"#,
        oid_esc = html_esc(&order.order.order_id),
        method_esc = html_esc(&order.order.payment_method),
        cust_esc = html_esc(&order.order.customer_name),
        status_esc = html_esc(&order.order.payment_status),
        items_html = items_html,
        amount_esc = html_esc(&amount_str),
        oid_json = serde_json::to_string(&order.order.order_id).unwrap_or_default(),
        expires = q.expires,
        sig_json = serde_json::to_string(&q.sig).unwrap_or_default(),
    );

    Ok(Html(html))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxCompleteRequest {
    pub order_id: String,
    pub expires: i64,
    pub sig: String,
    pub action: String, // "approve" | "fail" | "cancel"
}

pub async fn sandbox_complete(
    State(state): State<AppState>,
    Json(req): Json<SandboxCompleteRequest>,
) -> Result<Json<Value>, AppError> {
    let oid = req.order_id.trim().to_uppercase();
    if !verify_sandbox_token(&state.session_secret, &oid, req.expires, req.sig.trim()) {
        return Err(AppError::Forbidden(
            "Invalid sandbox payment signature".to_string(),
        ));
    }
    if Utc::now().timestamp_millis() > req.expires {
        let _ = cancel_unpaid_order_and_restore_stock(
            &state,
            &oid,
            "Expired",
            "Sandbox payment window expired; inventory restored",
            "sandbox",
            "",
        )
        .await;
        return Err(AppError::BadRequest(
            "Payment window expired and stock was released".to_string(),
        ));
    }

    match req.action.as_str() {
        "approve" => {
            let order = fetch_order_with_items(&state.db, &oid)
                .await?
                .ok_or_else(|| AppError::NotFound("Order not found".to_string()))?;
            let tx_ref = format!(
                "SBX-{}",
                uuid::Uuid::new_v4().simple().to_string()[..8].to_uppercase()
            );
            mark_order_paid(
                &state,
                &oid,
                "sandbox",
                &tx_ref,
                order.order.total_usd,
                &order.order.currency,
                "sandbox:approve",
            )
            .await?;
            Ok(Json(
                json!({ "redirectUrl": format!("/?payment=success&orderId={oid}") }),
            ))
        }
        "fail" => {
            cancel_unpaid_order_and_restore_stock(
                &state,
                &oid,
                "Failed",
                "Payment declined at sandbox gateway; inventory restored",
                "sandbox",
                "sandbox:fail",
            )
            .await?;
            Ok(Json(
                json!({ "redirectUrl": format!("/?payment=failed&orderId={oid}") }),
            ))
        }
        "cancel" => {
            cancel_unpaid_order_and_restore_stock(
                &state,
                &oid,
                "Cancelled",
                "Customer cancelled sandbox checkout; inventory restored",
                "sandbox",
                "sandbox:cancel",
            )
            .await?;
            Ok(Json(
                json!({ "redirectUrl": format!("/?payment=cancelled&orderId={oid}") }),
            ))
        }
        _ => Err(AppError::BadRequest("Invalid sandbox action".to_string())),
    }
}
