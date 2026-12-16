use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SvgConfig {
    pub base_color: String,
    pub accent_color: String,
    pub trim_color: String,
    pub pattern: String,
    pub front_mark: String,
    pub back_text: String,
    pub number: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub struct StockMap {
    pub s: i64,
    pub m: i64,
    pub l: i64,
    pub xl: i64,
    pub xxl: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Product {
    pub id: String,
    pub sku: String,
    pub name: String,
    pub category: String,
    pub price_usd: f64,
    pub badge: String,
    pub fabric: String,
    pub description: String,
    pub image_mode: String,
    pub image_url: String,
    pub gallery_urls: Vec<String>,
    pub svg_config: SvgConfig,
    pub stock: StockMap,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct ProductRow {
    pub id: String,
    pub sku: String,
    pub name: String,
    pub category: String,
    pub price_usd: f64,
    pub badge: String,
    pub fabric: String,
    pub description: String,
    pub image_mode: String,
    pub image_url: String,
    pub gallery_json: String,
    pub svg_config_json: String,
    pub stock_s: i64,
    pub stock_m: i64,
    pub stock_l: i64,
    pub stock_xl: i64,
    pub stock_xxl: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ProductRow {
    pub fn into_product(self) -> Product {
        let svg_config: SvgConfig =
            serde_json::from_str(&self.svg_config_json).unwrap_or(SvgConfig {
                base_color: "#0E0E11".to_string(),
                accent_color: "#D9FF00".to_string(),
                trim_color: "#F4F4F6".to_string(),
                pattern: "stripes".to_string(),
                front_mark: "REINCLO".to_string(),
                back_text: "ARCHIVE".to_string(),
                number: "01".to_string(),
            });
        let gallery_urls: Vec<String> =
            serde_json::from_str(&self.gallery_json).unwrap_or_default();

        Product {
            id: self.id,
            sku: self.sku,
            name: self.name,
            category: self.category,
            price_usd: self.price_usd,
            badge: self.badge,
            fabric: self.fabric,
            description: self.description,
            image_mode: self.image_mode,
            image_url: self.image_url,
            gallery_urls,
            svg_config,
            stock: StockMap {
                s: self.stock_s,
                m: self.stock_m,
                l: self.stock_l,
                xl: self.stock_xl,
                xxl: self.stock_xxl,
            },
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct OrderItemRecord {
    pub id: i64,
    pub order_id: String,
    pub product_id: String,
    pub sku: String,
    pub name: String,
    pub size: String,
    pub qty: i64,
    pub price_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct OrderRow {
    pub id: String,
    pub order_id: String,
    pub user_id: Option<String>,
    pub customer_name: String,
    pub email: String,
    pub phone: String,
    pub address: String,
    pub city: String,
    pub shipping_zone: String,
    pub payment_method: String,
    pub payment_provider: String,
    pub payment_session_id: String,
    pub payment_status: String,
    pub payment_ref: String,
    pub payment_expires_at: Option<i64>,
    pub promo_code: Option<String>,
    pub subtotal_usd: f64,
    pub discount_usd: f64,
    pub shipping_usd: f64,
    pub total_usd: f64,
    pub currency: String,
    pub status: String,
    pub courier_name: String,
    pub tracking_note: String,
    pub sheet_sync_status: String,
    pub sheet_sync_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderWithItems {
    #[serde(flatten)]
    pub order: OrderRow,
    pub items: Vec<OrderItemRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct PromoCode {
    pub code: String,
    pub discount_type: String, // "percent" | "fixed"
    pub discount_value: f64,
    pub min_order_usd: f64,
    pub max_uses: Option<i64>,
    pub uses_count: i64,
    pub expires_at: Option<i64>,
    pub active: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShippingZoneInfo {
    pub id: String,
    pub label: String,
    pub eta: String,
    pub fee_usd: f64,
    pub free_over_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicStoreSettings {
    pub announcement_text: String,
    pub edition_tag: String,
    pub hero_headline: String,
    pub hero_subtext: String,
    pub featured_promo_code: String,
    pub usd_to_bdt: f64,
    pub usd_to_gbp: f64,
    pub shipping_zones: Vec<ShippingZoneInfo>,
    pub payment_gateways: PaymentGatewayCapabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentGatewayCapabilities {
    pub stripe_live: bool,
    pub sslcommerz_live: bool,
    pub sandbox_fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct StoreSettingsRow {
    pub id: i64,
    pub announcement_text: String,
    pub edition_tag: String,
    pub hero_headline: String,
    pub hero_subtext: String,
    pub featured_promo_code: String,
    pub sheet_webhook_url: String,
    pub sheet_auto_sync: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct UserRow {
    pub id: String,
    pub email: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub full_name: String,
    pub phone: String,
    pub default_address: String,
    pub default_city: String,
    pub role: String, // "customer" | "admin"
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPublic {
    pub id: String,
    pub email: String,
    pub full_name: String,
    pub phone: String,
    pub default_address: String,
    pub default_city: String,
    pub role: String,
}

impl From<UserRow> for UserPublic {
    fn from(u: UserRow) -> Self {
        Self {
            id: u.id,
            email: u.email,
            full_name: u.full_name,
            phone: u.phone,
            default_address: u.default_address,
            default_city: u.default_city,
            role: u.role,
        }
    }
}
