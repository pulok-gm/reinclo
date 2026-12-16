use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
    Router,
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::Sha256;
use std::path::PathBuf;
use tower::ServiceExt;
use uuid::Uuid;

use reinclo::{
    auth::hash_password,
    build_router, db,
    services::payments::expire_stale_reservations,
    state::{AppState, PaymentConfig},
};

struct TestApp {
    router: Router,
    state: AppState,
    db_path: PathBuf,
    uploads_dir: PathBuf,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.db_path);
        let _ = std::fs::remove_file(format!("{}-wal", self.db_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.db_path.display()));
        let _ = std::fs::remove_dir_all(&self.uploads_dir);
    }
}

async fn spawn_test_app() -> TestApp {
    let id = Uuid::new_v4().simple().to_string();
    let db_path = std::env::temp_dir().join(format!("reinclo_it_{id}.db"));
    let uploads_dir = std::env::temp_dir().join(format!("reinclo_up_{id}"));
    let _ = std::fs::create_dir_all(&uploads_dir);

    std::env::set_var("REINCLO_ADMIN_EMAIL", "admin@reinclo.com");
    std::env::set_var("REINCLO_ADMIN_PASSWORD", "TestAdminPassword!2026");

    let db_url = format!("sqlite://{}", db_path.display());
    let pool = db::init_db(&db_url).await.expect("init test db");
    let member_hash = hash_password("ReincloMember!2026").expect("hash test member password");
    sqlx::query(
        "INSERT OR IGNORE INTO users (id, email, password_hash, full_name, phone, default_address, default_city, role, created_at) VALUES (?, 'member@reinclo.com', ?, 'Rafi Ahmed', '', '', '', 'customer', ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(member_hash)
    .bind(Utc::now().timestamp_millis())
    .execute(&pool)
    .await
    .expect("seed test member");

    let state = AppState {
        db: pool,
        session_secret: b"0123456789abcdef0123456789abcdef".to_vec(),
        http_client: reqwest::Client::new(),
        uploads_dir: uploads_dir.clone(),
        cookie_secure: false,
        payments: PaymentConfig {
            public_base_url: "http://localhost:8080".to_string(),
            stripe_secret_key: None,
            stripe_webhook_secret: Some("whsec_unit_test_secret".to_string()),
            sslcommerz_store_id: None,
            sslcommerz_store_passwd: None,
            sslcommerz_sandbox: true,
            reservation_ttl_mins: 30,
        },
    };

    let router = build_router(state.clone());
    TestApp {
        router,
        state,
        db_path,
        uploads_dir,
    }
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> (StatusCode, Option<String>, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = if let Some(b) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };

    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(|s| s.to_string());

    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()));
    (status, set_cookie, val)
}

async fn login_cookie(router: &Router, email: &str, password: &str) -> String {
    let (status, cookie, body) = send_json(
        router,
        Method::POST,
        "/api/auth/login",
        Some(json!({ "email": email, "password": password })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login failed: {body}");
    cookie.expect("session cookie missing")
}

#[tokio::test]
async fn password_reset_is_hashed_expiring_and_single_use() {
    let app = spawn_test_app().await;
    std::env::set_var("PASSWORD_RESET_DEV_TOKEN", "true");

    let (forgot_status, _, forgot) = send_json(
        &app.router,
        Method::POST,
        "/api/auth/password/forgot",
        Some(json!({ "email": "member@reinclo.com" })),
        None,
    )
    .await;
    assert_eq!(forgot_status, StatusCode::OK);
    let token = forgot["developmentToken"]
        .as_str()
        .expect("development reset token");

    let (reset_status, _, _) = send_json(
        &app.router,
        Method::POST,
        "/api/auth/password/reset",
        Some(json!({ "token": token, "password": "A-New-Strong-Password-2026" })),
        None,
    )
    .await;
    assert_eq!(reset_status, StatusCode::OK);

    let (reuse_status, _, _) = send_json(
        &app.router,
        Method::POST,
        "/api/auth/password/reset",
        Some(json!({ "token": token, "password": "Another-Strong-Password-2026" })),
        None,
    )
    .await;
    assert_eq!(reuse_status, StatusCode::BAD_REQUEST);

    let cookie = login_cookie(
        &app.router,
        "member@reinclo.com",
        "A-New-Strong-Password-2026",
    )
    .await;
    assert!(!cookie.is_empty());
}

#[tokio::test]
async fn bootstrap_hides_webhook_and_seeds_catalog() {
    let app = spawn_test_app().await;
    let (st, _, body) = send_json(&app.router, Method::GET, "/api/bootstrap", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["products"].as_array().unwrap().len(), 6);
    assert!(body["settings"].get("sheetWebhookUrl").is_none());
    assert_eq!(body["settings"]["paymentGateways"]["sandboxFallback"], true);
}

#[tokio::test]
async fn admin_routes_enforce_role_boundaries() {
    let app = spawn_test_app().await;

    let (st_anon, _, _) =
        send_json(&app.router, Method::GET, "/api/admin/orders", None, None).await;
    assert_eq!(st_anon, StatusCode::UNAUTHORIZED);

    let cust_cookie = login_cookie(&app.router, "member@reinclo.com", "ReincloMember!2026").await;
    let (st_cust, _, _) = send_json(
        &app.router,
        Method::GET,
        "/api/admin/orders",
        None,
        Some(&cust_cookie),
    )
    .await;
    assert_eq!(st_cust, StatusCode::FORBIDDEN);

    let admin_cookie =
        login_cookie(&app.router, "admin@reinclo.com", "TestAdminPassword!2026").await;
    let (st_adm, _, _) = send_json(
        &app.router,
        Method::GET,
        "/api/admin/dashboard",
        None,
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(st_adm, StatusCode::OK);
}

#[tokio::test]
async fn checkout_deducts_stock_atomically_and_prevents_oversell() {
    let app = spawn_test_app().await;

    // rcl-001 size S starts at 5. Buy 3 with REINCLO10 promo (10% off) -> subtotal 186, discount 18.6, after 167.4 >= 100 -> free Dhaka shipping
    let (st, _, order) = send_json(
        &app.router,
        Method::POST,
        "/api/checkout",
        Some(json!({
            "customerName": "Rafi",
            "email": "rafi@example.com",
            "phone": "+8801711000001",
            "address": "Rd 9",
            "city": "Dhaka",
            "shippingZone": "dhaka",
            "paymentMethod": "Cash on Delivery",
            "currency": "BDT",
            "promoCode": "REINCLO10",
            "items": [{ "productId": "rcl-001", "size": "S", "qty": 3 }]
        })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "checkout failed: {order}");
    assert_eq!(order["subtotalUsd"], 186.0);
    assert_eq!(order["discountUsd"], 18.6);
    assert_eq!(order["shippingUsd"], 0.0);
    assert_eq!(order["totalUsd"], 167.4);

    // Attempt to buy 3 more (only 2 left) -> 409 Conflict
    let (st_over, _, _) = send_json(
        &app.router,
        Method::POST,
        "/api/checkout",
        Some(json!({
            "customerName": "Rafi 2",
            "email": "rafi2@example.com",
            "phone": "+8801711000002",
            "address": "Rd 9",
            "city": "Dhaka",
            "shippingZone": "dhaka",
            "paymentMethod": "Cash on Delivery",
            "currency": "USD",
            "items": [{ "productId": "rcl-001", "size": "S", "qty": 3 }]
        })),
        None,
    )
    .await;
    assert_eq!(st_over, StatusCode::CONFLICT);
}

#[tokio::test]
async fn guest_tracking_requires_matching_contact_and_customer_cancel_restores_stock() {
    let app = spawn_test_app().await;
    let cust_cookie = login_cookie(&app.router, "member@reinclo.com", "ReincloMember!2026").await;

    let (st, _, order) = send_json(
        &app.router,
        Method::POST,
        "/api/checkout",
        Some(json!({
            "customerName": "Member",
            "email": "member@reinclo.com",
            "phone": "+8801799887766",
            "address": "House 1",
            "city": "Dhaka",
            "shippingZone": "dhaka",
            "paymentMethod": "Cash on Delivery",
            "currency": "BDT",
            "items": [{ "productId": "rcl-001", "size": "S", "qty": 2 }]
        })),
        Some(&cust_cookie),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let oid = order["orderId"].as_str().unwrap();

    // Unauthenticated track requires contact
    let (st_no_contact, _, _) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/orders/track?orderId={oid}"),
        None,
        None,
    )
    .await;
    assert_eq!(st_no_contact, StatusCode::UNAUTHORIZED);

    let (st_wrong, _, _) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/orders/track?orderId={oid}&contact=wrong@example.com"),
        None,
        None,
    )
    .await;
    assert_eq!(st_wrong, StatusCode::FORBIDDEN);

    let (st_ok, _, _) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/orders/track?orderId={oid}&contact=7766"),
        None,
        None,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK);

    // Customer cancels order -> stock restored from 3 back to 5
    let (st_cancel, _, cancelled) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/account/orders/{oid}/cancel"),
        None,
        Some(&cust_cookie),
    )
    .await;
    assert_eq!(st_cancel, StatusCode::OK);
    assert_eq!(cancelled["status"], "Cancelled");

    let (_, _, prod) = send_json(
        &app.router,
        Method::GET,
        "/api/products/rcl-001",
        None,
        None,
    )
    .await;
    assert_eq!(prod["stock"]["S"], 5);
}

#[tokio::test]
async fn sandbox_payment_approve_fail_and_reservation_expiry() {
    let app = spawn_test_app().await;

    // 1. Gateway checkout reserves stock (S: 5 -> 3)
    let (st, _, co) = send_json(
        &app.router,
        Method::POST,
        "/api/checkout",
        Some(json!({
            "customerName": "Gateway Buyer",
            "email": "gw@example.com",
            "phone": "+8801700112233",
            "address": "Banani",
            "city": "Dhaka",
            "shippingZone": "dhaka",
            "paymentMethod": "Card",
            "currency": "USD",
            "items": [{ "productId": "rcl-001", "size": "S", "qty": 2 }]
        })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(co["paymentRequired"], true);
    let url = co["paymentUrl"].as_str().unwrap();
    let oid = co["orderId"].as_str().unwrap();

    // Parse expires & sig from query
    let query = url.split('?').nth(1).unwrap();
    let mut expires: i64 = 0;
    let mut sig = String::new();
    for kv in query.split('&') {
        let (k, v) = kv.split_once('=').unwrap();
        if k == "expires" {
            expires = v.parse().unwrap();
        } else if k == "sig" {
            sig = v.to_string();
        }
    }

    // Fail payment restores stock (3 -> 5)
    let (st_fail, _, _) = send_json(
        &app.router,
        Method::POST,
        "/api/payments/sandbox/complete",
        Some(json!({ "orderId": oid, "expires": expires, "sig": sig, "action": "fail" })),
        None,
    )
    .await;
    assert_eq!(st_fail, StatusCode::OK);
    let (_, _, prod) = send_json(
        &app.router,
        Method::GET,
        "/api/products/rcl-001",
        None,
        None,
    )
    .await;
    assert_eq!(prod["stock"]["S"], 5);

    // 2. Test reservation expiry reaper
    let (_, _, co2) = send_json(
        &app.router,
        Method::POST,
        "/api/checkout",
        Some(json!({
            "customerName": "Late Buyer",
            "email": "late@example.com",
            "phone": "+8801700112244",
            "address": "Banani",
            "city": "Dhaka",
            "shippingZone": "dhaka",
            "paymentMethod": "bKash / Nagad",
            "currency": "BDT",
            "items": [{ "productId": "rcl-001", "size": "S", "qty": 1 }]
        })),
        None,
    )
    .await;
    let oid2 = co2["orderId"].as_str().unwrap();

    // Force payment_expires_at into the past and run reaper
    sqlx::query("UPDATE orders SET payment_expires_at = ? WHERE order_id = ?")
        .bind(Utc::now().timestamp_millis() - 10_000)
        .bind(oid2)
        .execute(&app.state.db)
        .await
        .unwrap();

    let released = expire_stale_reservations(&app.state).await.unwrap();
    assert_eq!(released, 1);

    let (_, _, prod_after) = send_json(
        &app.router,
        Method::GET,
        "/api/products/rcl-001",
        None,
        None,
    )
    .await;
    assert_eq!(prod_after["stock"]["S"], 5);
}

#[tokio::test]
async fn stripe_webhook_verifies_signature_and_marks_paid() {
    let app = spawn_test_app().await;

    let (_, _, co) = send_json(
        &app.router,
        Method::POST,
        "/api/checkout",
        Some(json!({
            "customerName": "Stripe Buyer",
            "email": "stripe@example.com",
            "phone": "+8801700112255",
            "address": "Gulshan",
            "city": "Dhaka",
            "shippingZone": "dhaka",
            "paymentMethod": "Card",
            "currency": "USD",
            "items": [{ "productId": "rcl-001", "size": "M", "qty": 1 }]
        })),
        None,
    )
    .await;
    let oid = co["orderId"].as_str().unwrap();

    let payload = json!({
        "type": "checkout.session.completed",
        "data": {
            "object": {
                "id": "cs_test_integration",
                "payment_status": "paid",
                "amount_total": 6400,
                "metadata": { "order_id": oid }
            }
        }
    })
    .to_string();

    // Bad signature rejected
    let bad_req = Request::builder()
        .method(Method::POST)
        .uri("/api/payments/stripe/webhook")
        .header("Stripe-Signature", "t=100,v1=deadbeef")
        .body(Body::from(payload.clone()))
        .unwrap();
    let bad_resp = app.router.clone().oneshot(bad_req).await.unwrap();
    assert_eq!(bad_resp.status(), StatusCode::UNAUTHORIZED);

    // Valid HMAC-SHA256 signature accepted
    let ts = Utc::now().timestamp();
    let mut mac = Hmac::<Sha256>::new_from_slice(b"whsec_unit_test_secret").unwrap();
    mac.update(format!("{ts}.{payload}").as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());

    let ok_req = Request::builder()
        .method(Method::POST)
        .uri("/api/payments/stripe/webhook")
        .header("Stripe-Signature", format!("t={ts},v1={sig}"))
        .body(Body::from(payload))
        .unwrap();
    let ok_resp = app.router.clone().oneshot(ok_req).await.unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);

    let (_, _, tracked) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/orders/track?orderId={oid}&contact=stripe@example.com"),
        None,
        None,
    )
    .await;
    assert_eq!(tracked["paymentStatus"], "Paid");
    assert_eq!(tracked["status"], "Confirmed");
}

#[tokio::test]
async fn admin_refund_restores_stock_and_is_idempotent() {
    let app = spawn_test_app().await;

    let (checkout_status, _, order) = send_json(
        &app.router,
        Method::POST,
        "/api/checkout",
        Some(json!({
            "customerName": "Refund Test",
            "email": "refund@example.com",
            "phone": "+8801711000099",
            "address": "Dhaka",
            "city": "Dhaka",
            "shippingZone": "dhaka",
            "paymentMethod": "Cash on Delivery",
            "currency": "BDT",
            "items": [{ "productId": "rcl-001", "size": "S", "qty": 2 }]
        })),
        None,
    )
    .await;
    assert_eq!(checkout_status, StatusCode::OK);
    let order_id = order["orderId"].as_str().expect("order id");

    let admin_cookie =
        login_cookie(&app.router, "admin@reinclo.com", "TestAdminPassword!2026").await;
    let (paid_status, _, _) = send_json(
        &app.router,
        Method::PATCH,
        &format!("/api/admin/orders/{order_id}"),
        Some(json!({ "status": "Delivered", "paymentStatus": "Paid", "trackingNote": "Paid and delivered" })),
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(paid_status, StatusCode::OK);

    let (refund_status, _, refunded) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/admin/orders/{order_id}/refund"),
        Some(json!({ "reason": "Customer return accepted" })),
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(refund_status, StatusCode::OK);
    assert_eq!(refunded["paymentStatus"], "Refunded");

    let (repeat_status, _, repeated) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/admin/orders/{order_id}/refund"),
        Some(json!({ "reason": "Duplicate request" })),
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(repeat_status, StatusCode::OK);
    assert_eq!(repeated["paymentStatus"], "Refunded");

    let (product_status, _, product) = send_json(
        &app.router,
        Method::GET,
        "/api/products/rcl-001",
        None,
        None,
    )
    .await;
    assert_eq!(product_status, StatusCode::OK);
    assert_eq!(product["stock"]["S"], 5);
}

#[tokio::test]
async fn admin_product_gallery_urls_roundtrip() {
    let app = spawn_test_app().await;
    let admin_cookie =
        login_cookie(&app.router, "admin@reinclo.com", "TestAdminPassword!2026").await;

    let (st, _, saved) = send_json(
        &app.router,
        Method::POST,
        "/api/admin/products",
        Some(json!({
            "sku": "RCL-099",
            "name": "Gallery Test Kit",
            "category": "Oversized Kits",
            "priceUsd": 75.0,
            "badge": "New",
            "fabric": "280 GSM Mesh",
            "description": "Multi-angle test kit",
            "imageMode": "svg",
            "imageUrl": "",
            "galleryUrls": [
                "/uploads/front-detail.jpg",
                "https://example.com/lookbook-angle.jpg"
            ],
            "svgConfig": {
                "baseColor": "#111114",
                "accentColor": "#D9FF00",
                "trimColor": "#F4F4F6",
                "pattern": "solid",
                "frontMark": "REINCLO",
                "backText": "TEST",
                "number": "99"
            },
            "stock": { "S": 2, "M": 4, "L": 4, "XL": 1, "XXL": 0 }
        })),
        Some(&admin_cookie),
    )
    .await;

    assert_eq!(st, StatusCode::OK, "upsert product failed: {saved}");
    assert_eq!(saved["galleryUrls"].as_array().unwrap().len(), 2);
    assert_eq!(saved["galleryUrls"][0], "/uploads/front-detail.jpg");

    let (st_get, _, fetched) = send_json(
        &app.router,
        Method::GET,
        "/api/products/RCL-099",
        None,
        None,
    )
    .await;
    assert_eq!(st_get, StatusCode::OK);
    assert_eq!(
        fetched["galleryUrls"][1],
        "https://example.com/lookbook-angle.jpg"
    );
}
