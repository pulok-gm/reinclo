use chrono::Utc;
use sqlx::{sqlite::SqliteConnectOptions, sqlite::SqliteJournalMode, SqlitePool};
use std::str::FromStr;

use crate::{
    auth::{hash_password, verify_password},
    models::{OrderItemRecord, OrderRow, OrderWithItems, SvgConfig},
};

pub const ORDER_COLS: &str = "id, order_id, user_id, customer_name, email, phone, address, city, shipping_zone, payment_method, payment_provider, payment_session_id, payment_status, payment_ref, payment_expires_at, promo_code, subtotal_usd, discount_usd, shipping_usd, total_usd, currency, status, courier_name, tracking_note, sheet_sync_status, sheet_sync_error, created_at, updated_at";

pub async fn init_db(db_url: &str) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::from_str(db_url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);

    let pool = SqlitePool::connect_with(options).await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS users (
            id TEXT PRIMARY KEY,
            email TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            full_name TEXT NOT NULL DEFAULT '',
            phone TEXT NOT NULL DEFAULT '',
            default_address TEXT NOT NULL DEFAULT '',
            default_city TEXT NOT NULL DEFAULT '',
            role TEXT NOT NULL DEFAULT 'customer',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS products (
            id TEXT PRIMARY KEY,
            sku TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL,
            category TEXT NOT NULL,
            price_usd REAL NOT NULL,
            badge TEXT NOT NULL DEFAULT 'None',
            fabric TEXT NOT NULL DEFAULT '',
            description TEXT NOT NULL DEFAULT '',
            image_mode TEXT NOT NULL DEFAULT 'svg',
            image_url TEXT NOT NULL DEFAULT '',
            gallery_json TEXT NOT NULL DEFAULT '[]',
            svg_config_json TEXT NOT NULL,
            stock_s INTEGER NOT NULL DEFAULT 0,
            stock_m INTEGER NOT NULL DEFAULT 0,
            stock_l INTEGER NOT NULL DEFAULT 0,
            stock_xl INTEGER NOT NULL DEFAULT 0,
            stock_xxl INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS orders (
            id TEXT PRIMARY KEY,
            order_id TEXT NOT NULL UNIQUE,
            user_id TEXT,
            customer_name TEXT NOT NULL,
            email TEXT NOT NULL,
            phone TEXT NOT NULL,
            address TEXT NOT NULL,
            city TEXT NOT NULL,
            shipping_zone TEXT NOT NULL,
            payment_method TEXT NOT NULL,
            payment_provider TEXT NOT NULL DEFAULT 'cod',
            payment_session_id TEXT NOT NULL DEFAULT '',
            payment_status TEXT NOT NULL DEFAULT 'Unpaid',
            payment_ref TEXT NOT NULL DEFAULT '',
            payment_expires_at INTEGER,
            promo_code TEXT,
            subtotal_usd REAL NOT NULL,
            discount_usd REAL NOT NULL DEFAULT 0,
            shipping_usd REAL NOT NULL DEFAULT 0,
            total_usd REAL NOT NULL,
            currency TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'Order Placed',
            courier_name TEXT NOT NULL DEFAULT 'Dhaka Express',
            tracking_note TEXT NOT NULL DEFAULT '',
            sheet_sync_status TEXT NOT NULL DEFAULT 'Pending',
            sheet_sync_error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS order_items (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            order_id TEXT NOT NULL REFERENCES orders(order_id) ON DELETE CASCADE,
            product_id TEXT NOT NULL,
            sku TEXT NOT NULL,
            name TEXT NOT NULL,
            size TEXT NOT NULL,
            qty INTEGER NOT NULL,
            price_usd REAL NOT NULL
        );

        CREATE TABLE IF NOT EXISTS promo_codes (
            code TEXT PRIMARY KEY,
            discount_type TEXT NOT NULL DEFAULT 'percent',
            discount_value REAL NOT NULL,
            min_order_usd REAL NOT NULL DEFAULT 0,
            max_uses INTEGER,
            uses_count INTEGER NOT NULL DEFAULT 0,
            expires_at INTEGER,
            active INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS store_settings (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            announcement_text TEXT NOT NULL,
            edition_tag TEXT NOT NULL,
            hero_headline TEXT NOT NULL,
            hero_subtext TEXT NOT NULL,
            featured_promo_code TEXT NOT NULL,
            sheet_webhook_url TEXT NOT NULL DEFAULT '',
            sheet_auto_sync INTEGER NOT NULL DEFAULT 1
        );

        CREATE TABLE IF NOT EXISTS password_reset_tokens (
            token_hash TEXT PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            expires_at INTEGER NOT NULL,
            used_at INTEGER,
            created_at INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_password_reset_user ON password_reset_tokens(user_id);

        CREATE TABLE IF NOT EXISTS payment_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            order_id TEXT NOT NULL,
            provider TEXT NOT NULL,
            event_type TEXT NOT NULL,
            provider_ref TEXT NOT NULL DEFAULT '',
            amount REAL NOT NULL DEFAULT 0,
            currency TEXT NOT NULL DEFAULT 'USD',
            status TEXT NOT NULL,
            raw_payload TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_orders_email ON orders(email);
        CREATE INDEX IF NOT EXISTS idx_orders_user_id ON orders(user_id);
        CREATE INDEX IF NOT EXISTS idx_orders_created_at ON orders(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_order_items_order_id ON order_items(order_id);
        CREATE INDEX IF NOT EXISTS idx_payment_events_order_id ON payment_events(order_id);
        "#,
    )
    .execute(&pool)
    .await?;

    migrate_orders_columns(&pool).await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_orders_payment_pending ON orders(payment_status, payment_expires_at)")
        .execute(&pool)
        .await?;
    seed_defaults(&pool).await?;
    Ok(pool)
}

async fn migrate_orders_columns(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let existing: Vec<(i64, String, String, i64, Option<String>, i64)> =
        sqlx::query_as("PRAGMA table_info(orders)")
            .fetch_all(pool)
            .await?;

    let has = |name: &str| existing.iter().any(|c| c.1 == name);
    if !has("payment_provider") {
        sqlx::query("ALTER TABLE orders ADD COLUMN payment_provider TEXT NOT NULL DEFAULT 'cod'")
            .execute(pool)
            .await?;
    }
    if !has("payment_session_id") {
        sqlx::query("ALTER TABLE orders ADD COLUMN payment_session_id TEXT NOT NULL DEFAULT ''")
            .execute(pool)
            .await?;
    }
    if !has("payment_expires_at") {
        sqlx::query("ALTER TABLE orders ADD COLUMN payment_expires_at INTEGER")
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn fetch_order_with_items(
    pool: &SqlitePool,
    order_id: &str,
) -> Result<Option<OrderWithItems>, sqlx::Error> {
    let sql = format!("SELECT {ORDER_COLS} FROM orders WHERE UPPER(order_id) = UPPER(?)");
    let order = sqlx::query_as::<_, OrderRow>(&sql)
        .bind(order_id)
        .fetch_optional(pool)
        .await?;
    let Some(order) = order else {
        return Ok(None);
    };
    let items = sqlx::query_as::<_, OrderItemRecord>(
        "SELECT id, order_id, product_id, sku, name, size, qty, price_usd FROM order_items WHERE order_id = ? ORDER BY id ASC",
    )
    .bind(&order.order_id)
    .fetch_all(pool)
    .await?;
    Ok(Some(OrderWithItems { order, items }))
}

pub async fn restore_order_stock_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    items: &[OrderItemRecord],
    now: i64,
) -> Result<(), sqlx::Error> {
    for item in items {
        let stock_col = match item.size.as_str() {
            "S" => "stock_s",
            "M" => "stock_m",
            "L" => "stock_l",
            "XL" => "stock_xl",
            "XXL" => "stock_xxl",
            _ => continue,
        };
        let sql = format!(
            "UPDATE products SET {stock_col} = {stock_col} + ?, updated_at = ? WHERE id = ?"
        );
        sqlx::query(&sql)
            .bind(item.qty)
            .bind(now)
            .bind(&item.product_id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn seed_defaults(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let now = Utc::now().timestamp_millis();

    // Seed Store Settings if missing
    let settings_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_settings")
        .fetch_one(pool)
        .await?;
    if settings_count == 0 {
        sqlx::query(
            r#"
            INSERT INTO store_settings (
                id, announcement_text, edition_tag, hero_headline, hero_subtext,
                featured_promo_code, sheet_webhook_url, sheet_auto_sync
            ) VALUES (1, ?, ?, ?, ?, ?, '', 1)
            "#,
        )
        .bind("ARCHIVE 01 LIVE NOW // HEAVYWEIGHT 280 GSM JACQUARD MESH JERSEYS // USE CODE REINCLO10 FOR 10% OFF")
        .bind("LIMITED RELEASE // HEAVYWEIGHT JERSEYS")
        .bind("REINCLO\nARCHIVE 01")
        .bind("Engineered from 280 GSM heavyweight jacquard mesh with dropped shoulders, boxy cropped proportions, and puff-ink club graphics. Built for late-night concrete, not the sidelines.")
        .bind("REINCLO10")
        .execute(pool)
        .await?;
    }

    // Seed Default Promo Code if missing
    let promo_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM promo_codes")
        .fetch_one(pool)
        .await?;
    if promo_count == 0 {
        sqlx::query(
            r#"
            INSERT INTO promo_codes (
                code, discount_type, discount_value, min_order_usd, max_uses, uses_count, expires_at, active, created_at
            ) VALUES ('REINCLO10', 'percent', 10.0, 0.0, NULL, 0, NULL, 1, ?)
            "#,
        )
        .bind(now)
        .execute(pool)
        .await?;
    }

    // Seed the initial admin only from explicit deployment configuration.
    let admin_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'admin'")
        .fetch_one(pool)
        .await?;
    if admin_count == 0 {
        if let (Ok(admin_email), Ok(admin_password)) = (
            std::env::var("REINCLO_ADMIN_EMAIL"),
            std::env::var("REINCLO_ADMIN_PASSWORD"),
        ) {
            let admin_email = admin_email.trim().to_lowercase();
            let admin_password = admin_password.trim();
            if !admin_email.contains('@') || admin_password.len() < 12 {
                tracing::warn!("REINCLO_ADMIN_EMAIL or REINCLO_ADMIN_PASSWORD is invalid; no admin account was seeded");
            } else {
                let hash = hash_password(admin_password).map_err(|e| {
                    sqlx::Error::Protocol(format!("Failed to hash admin password: {e:?}"))
                })?;

                sqlx::query(
                    r#"
                    INSERT INTO users (id, email, password_hash, full_name, phone, default_address, default_city, role, created_at)
                    VALUES (?, ?, ?, 'REINCLO Operations', '+880 1700-000001', 'Studio 01, Dhanmondi', 'Dhaka', 'admin', ?)
                    "#,
                )
                .bind(uuid::Uuid::new_v4().to_string())
                .bind(admin_email)
                .bind(hash)
                .bind(now)
                .execute(pool)
                .await?;

                tracing::info!("Seeded initial admin account from deployment configuration");
            }
        } else {
            tracing::warn!("REINCLO_ADMIN_EMAIL and REINCLO_ADMIN_PASSWORD are not configured; no admin account was seeded");
        }
    }

    sqlx::query("DELETE FROM users WHERE LOWER(email) = 'member@reinclo.com'")
        .execute(pool)
        .await?;

    if let (Ok(admin_email), Ok(admin_password)) = (
        std::env::var("REINCLO_ADMIN_EMAIL"),
        std::env::var("REINCLO_ADMIN_PASSWORD"),
    ) {
        let admin_email = admin_email.trim().to_lowercase();
        let admin_password = admin_password.trim();
        if admin_email.contains('@') && admin_password.len() >= 12 {
            if let Ok(hash) = hash_password(admin_password) {
                sqlx::query(
                    "UPDATE users SET password_hash = ? WHERE role = 'admin' AND LOWER(email) = ?",
                )
                .bind(hash)
                .bind(admin_email)
                .execute(pool)
                .await?;
            }
        }
    } else {
        let legacy_admin: Option<(String, String)> = sqlx::query_as(
            "SELECT email, password_hash FROM users WHERE role = 'admin' AND LOWER(email) = 'admin@reinclo.com'",
        )
        .fetch_optional(pool)
        .await?;
        if let Some((email, password_hash)) = legacy_admin {
            if verify_password("ReincloAdmin!2026", &password_hash) {
                sqlx::query("DELETE FROM users WHERE role = 'admin' AND LOWER(email) = ?")
                    .bind(email.to_lowercase())
                    .execute(pool)
                    .await?;
                tracing::warn!("Removed legacy default admin account; configure REINCLO_ADMIN_EMAIL and REINCLO_ADMIN_PASSWORD");
            }
        }
    }

    // Seed 6 products if empty
    let prod_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM products")
        .fetch_one(pool)
        .await?;
    if prod_count == 0 {
        let seeds = vec![
            (
                "rcl-001",
                "RCL-001",
                "Obsidian Pitch Jersey",
                "Oversized Kits",
                62.0,
                "Drop 01",
                "280 GSM Heavy Jacquard Mesh",
                "Matte obsidian black oversized match jersey with tonal chrome pinstripes, puff-ink REINCLO chest wordmark, and ribbed V-collar.",
                SvgConfig {
                    base_color: "#0E0E11".into(),
                    accent_color: "#D4D4DC".into(),
                    trim_color: "#F4F4F6".into(),
                    pattern: "stripes".into(),
                    front_mark: "REINCLO".into(),
                    back_text: "ARCHIVE".into(),
                    number: "01".into(),
                },
                (5, 9, 8, 4, 2),
            ),
            (
                "rcl-002",
                "RCL-002",
                "Phantom Chrome Kit",
                "Oversized Kits",
                65.0,
                "Limited",
                "280 GSM Heavy Jacquard Mesh",
                "Deep charcoal body sliced with a raw bone-white chevron and metallic silver club crest. Dropped-shoulder boxy fit.",
                SvgConfig {
                    base_color: "#1A1A20".into(),
                    accent_color: "#E8E4DA".into(),
                    trim_color: "#9CA3AF".into(),
                    pattern: "chevron".into(),
                    front_mark: "REINCLO".into(),
                    back_text: "PHANTOM".into(),
                    number: "07".into(),
                },
                (3, 6, 5, 2, 1),
            ),
            (
                "rcl-003",
                "RCL-003",
                "Concrete 99 Long-Sleeve",
                "Long Sleeve",
                72.0,
                "New",
                "290 GSM Heavy Eyelet Mesh",
                "Asphalt concrete long-sleeve streetwear kit with architectural technical grid weave and high-density silver back numbering.",
                SvgConfig {
                    base_color: "#24252A".into(),
                    accent_color: "#A1A1AA".into(),
                    trim_color: "#F4F4F6".into(),
                    pattern: "grid".into(),
                    front_mark: "REINCLO".into(),
                    back_text: "CONCRETE".into(),
                    number: "99".into(),
                },
                (4, 7, 6, 3, 2),
            ),
            (
                "rcl-004",
                "RCL-004",
                "Carbon Syndicate Jersey",
                "Archival",
                68.0,
                "Limited",
                "280 GSM Heavy Jacquard Mesh",
                "Pitch-black onyx silhouette cut by a bold crimson diagonal sash and tackle-twill syndicate emblem on the left chest.",
                SvgConfig {
                    base_color: "#0B0B0D".into(),
                    accent_color: "#B91C1C".into(),
                    trim_color: "#F4F4F6".into(),
                    pattern: "sash".into(),
                    front_mark: "SYNDICATE".into(),
                    back_text: "REINCLO".into(),
                    number: "10".into(),
                },
                (2, 5, 4, 2, 0),
            ),
            (
                "rcl-005",
                "RCL-005",
                "Eclipse Striker Mesh",
                "Sleeveless",
                54.0,
                "Drop 01",
                "260 GSM Open Mesh",
                "Slate carbon training jersey accented with acid-volt telemetry piping and minimal solid paneling for layered street styling.",
                SvgConfig {
                    base_color: "#1C1E24".into(),
                    accent_color: "#D9FF00".into(),
                    trim_color: "#D9FF00".into(),
                    pattern: "solid".into(),
                    front_mark: "REINCLO".into(),
                    back_text: "ECLIPSE".into(),
                    number: "04".into(),
                },
                (6, 8, 7, 5, 3),
            ),
            (
                "rcl-006",
                "RCL-006",
                "Nocturne Archive Kit",
                "Archival",
                66.0,
                "None",
                "285 GSM Interlock Mesh",
                "Obsidian and bone minimalist archival jersey engineered with micro-grid texture, flat-knit collar, and numbered hem jock-tag.",
                SvgConfig {
                    base_color: "#111114".into(),
                    accent_color: "#E5E2D9".into(),
                    trim_color: "#E5E2D9".into(),
                    pattern: "stripes".into(),
                    front_mark: "REINCLO".into(),
                    back_text: "NOCTURNE".into(),
                    number: "26".into(),
                },
                (4, 7, 6, 3, 1),
            ),
        ];

        for (id, sku, name, cat, price, badge, fabric, desc, svg, (s, m, l, xl, xxl)) in seeds {
            let svg_json = serde_json::to_string(&svg).unwrap_or_default();
            sqlx::query(
                r#"
                INSERT INTO products (
                    id, sku, name, category, price_usd, badge, fabric, description,
                    image_mode, image_url, gallery_json, svg_config_json,
                    stock_s, stock_m, stock_l, stock_xl, stock_xxl, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'svg', '', '[]', ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(id)
            .bind(sku)
            .bind(name)
            .bind(cat)
            .bind(price)
            .bind(badge)
            .bind(fabric)
            .bind(desc)
            .bind(svg_json)
            .bind(s)
            .bind(m)
            .bind(l)
            .bind(xl)
            .bind(xxl)
            .bind(now)
            .bind(now)
            .execute(pool)
            .await?;
        }
    }

    Ok(())
}
