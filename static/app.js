/* =========================================================================
   REINCLO // MODULAR STOREFRONT & ADMIN CLIENT (RUST API BACKED)
   ========================================================================= */

const SIZES = ["S", "M", "L", "XL", "XXL"];
const ORDER_STEPS = ["Order Placed", "Confirmed", "Packed", "Shipped", "Delivered"];

const STORAGE_KEYS = {
  CART: "reinclo_cart_v2",
  CURRENCY: "reinclo_currency_v2",
  WISHLIST: "reinclo_wishlist_v2",
  SHIPPING_ZONE: "reinclo_shipping_zone_v2",
};

// Application State
let products = [];
let storeSettings = {
  announcementText: "ARCHIVE 01 LIVE NOW",
  editionTag: "LIMITED RELEASE // HEAVYWEIGHT JERSEYS",
  heroHeadline: "REINCLO\nARCHIVE 01",
  heroSubtext: "",
  featuredPromoCode: "REINCLO10",
  usdToBdt: 120,
  usdToGbp: 0.79,
  shippingZones: [],
};
let adminSettings = null;
let adminOrders = [];
let adminPromos = [];
let adminDashboard = null;
let currentUser = null;

let currentCurrency = localStorage.getItem(STORAGE_KEYS.CURRENCY) || "BDT";
let activeCategory = "All";
let activeSort = "featured";
let searchQuery = "";
let cart = loadJsonStorage(STORAGE_KEYS.CART, []);
let wishlist = loadJsonStorage(STORAGE_KEYS.WISHLIST, []);
let selectedShippingZone = localStorage.getItem(STORAGE_KEYS.SHIPPING_ZONE) || "dhaka";
let appliedPromo = null; // { code, discountType, discountValue, discountUsd, message }

let spotlightView = "front";
let cardViewMap = {};
let activeModalProductId = null;
let activeModalView = "front";
let activeModalSize = null;
let sizeUnit = "in";
let authMode = "signin";
let uploadedImageUrl = "";
let adminGalleryUrls = [];
let adminPreviewSide = "front";
let activeModalGalleryIdx = null;
let isModalZoomed = false;
let lastConfirmedOrder = null;
let customerOrdersCache = [];
let svgCounter = 0;

/* -----------------------------------------------------------------------
   SECURITY & STORAGE HELPERS
   ----------------------------------------------------------------------- */
function esc(val) {
  return String(val ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function safeUrl(url) {
  const s = String(url ?? "").trim();
  if (s.startsWith("/uploads/") || s.startsWith("https://") || s.startsWith("http://")) {
    return esc(s);
  }
  return "";
}

function safeColor(hex, fallback = "#111114") {
  const s = String(hex ?? "").trim();
  return /^#[0-9a-fA-F]{3,8}$/.test(s) ? s : fallback;
}

function loadJsonStorage(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : fallback;
  } catch {
    return fallback;
  }
}

function saveCart() {
  localStorage.setItem(STORAGE_KEYS.CART, JSON.stringify(cart));
}

function saveWishlist() {
  localStorage.setItem(STORAGE_KEYS.WISHLIST, JSON.stringify(wishlist));
  const count = wishlist.length;
  document.getElementById("wishlistCountBadge").textContent = count;
  const mob = document.getElementById("mobileWishlistCount");
  if (mob) mob.textContent = count;
}

async function apiFetch(url, options = {}) {
  const res = await fetch(url, {
    credentials: "same-origin",
    headers: {
      ...(options.body instanceof FormData ? {} : { "Content-Type": "application/json" }),
      ...(options.headers || {}),
    },
    ...options,
  });
  const isJson = (res.headers.get("content-type") || "").includes("application/json");
  const data = isJson ? await res.json() : await res.text();
  if (!res.ok) {
    const msg = typeof data === "object" && data?.error ? data.error : `Request failed (${res.status})`;
    throw new Error(msg);
  }
  return data;
}

/* -----------------------------------------------------------------------
   CURRENCY & SHIPPING CALCULATIONS
   ----------------------------------------------------------------------- */
function formatPriceFromUSD(usdAmount, currency = currentCurrency) {
  const usd = Number(usdAmount || 0);
  const bdtRate = Number(storeSettings.usdToBdt || 120);
  const gbpRate = Number(storeSettings.usdToGbp || 0.79);
  if (currency === "BDT") return `৳${Math.round(usd * bdtRate).toLocaleString()}`;
  if (currency === "GBP") return `£${Math.round(usd * gbpRate).toLocaleString()}`;
  return `$${Math.round(usd).toLocaleString()}`;
}

function getZoneById(id) {
  return (storeSettings.shippingZones || []).find((z) => z.id === id) || (storeSettings.shippingZones || [])[0] || {
    id: "dhaka",
    label: "Inside Dhaka Express",
    eta: "1–2 Business Days",
    feeUsd: 2,
    freeOverUsd: 100,
  };
}

function computeShippingUSD(zone, afterDiscountUsd) {
  if (zone.freeOverUsd != null && afterDiscountUsd >= Number(zone.freeOverUsd)) {
    return 0;
  }
  return Number(zone.feeUsd || 0);
}

/* -----------------------------------------------------------------------
   SVG JERSEY RENDERER (XSS-SAFE)
   ----------------------------------------------------------------------- */
function isColorDark(hex) {
  const c = safeColor(hex).replace("#", "");
  if (c.length !== 6) return true;
  const r = parseInt(c.slice(0, 2), 16);
  const g = parseInt(c.slice(2, 4), 16);
  const b = parseInt(c.slice(4, 6), 16);
  return (r * 299 + g * 587 + b * 114) / 1000 < 145;
}

function renderProductVisual(product, view = "front") {
  const imgUrl = safeUrl(product.imageUrl);
  if (product.imageMode !== "svg" && imgUrl) {
    return `<img src="${imgUrl}" alt="${esc(product.name)}" data-pid="${esc(product.id)}" data-view="${esc(view)}" class="w-full h-full object-contain product-img-fallback" />`;
  }
  return generateJerseySVG(product.svgConfig, view, product.category);
}

function generateJerseySVG(cfg = {}, view = "front", category = "Oversized Kits") {
  const base = safeColor(cfg.baseColor, "#111114");
  const accent = safeColor(cfg.accentColor, "#D9FF00");
  const trim = safeColor(cfg.trimColor, "#F4F4F6");
  const pattern = cfg.pattern || "stripes";
  const frontMark = esc((cfg.frontMark || "REINCLO").toUpperCase());
  const backText = esc((cfg.backText || "ARCHIVE").toUpperCase());
  const num = esc(cfg.number || "01");
  svgCounter += 1;
  const uid = `j-${svgCounter}`;
  const ink = isColorDark(base) ? "#F4F4F6" : "#060607";

  let patternMarkup = "";
  if (pattern === "stripes") {
    patternMarkup = `
      <g clip-path="url(#clip-${uid})" opacity="0.22">
        <rect x="92" y="45" width="12" height="225" fill="${accent}" />
        <rect x="122" y="45" width="12" height="225" fill="${accent}" />
        <rect x="152" y="45" width="12" height="225" fill="${accent}" />
        <rect x="182" y="45" width="12" height="225" fill="${accent}" />
      </g>`;
  } else if (pattern === "chevron") {
    patternMarkup = `
      <g clip-path="url(#clip-${uid})" opacity="0.88">
        <polygon points="75,105 150,152 225,105 225,134 150,181 75,134" fill="${accent}" />
      </g>`;
  } else if (pattern === "sash") {
    patternMarkup = `
      <g clip-path="url(#clip-${uid})" opacity="0.9">
        <polygon points="75,65 112,48 228,236 192,265" fill="${accent}" />
      </g>`;
  } else if (pattern === "grid") {
    patternMarkup = `
      <g clip-path="url(#clip-${uid})" opacity="0.18" stroke="${accent}" stroke-width="1">
        <line x1="100" y1="45" x2="100" y2="265" /><line x1="125" y1="45" x2="125" y2="265" />
        <line x1="150" y1="45" x2="150" y2="265" /><line x1="175" y1="45" x2="175" y2="265" />
        <line x1="200" y1="45" x2="200" y2="265" />
        <line x1="75" y1="90" x2="225" y2="90" /><line x1="75" y1="125" x2="225" y2="125" />
        <line x1="75" y1="160" x2="225" y2="160" /><line x1="75" y1="195" x2="225" y2="195" />
        <line x1="75" y1="230" x2="225" y2="230" />
      </g>`;
  }

  let sleevesMarkup = `
    <path d="M82 58 L24 108 L54 146 L84 120 Z M218 58 L276 108 L246 146 L216 120 Z" fill="${base}" stroke="#3F3F46" stroke-width="1.2" />
    <polygon points="24,108 32,118 60,140 54,146" fill="${trim}" />
    <polygon points="276,108 268,118 240,140 246,146" fill="${trim}" />
  `;
  if (category === "Long Sleeve") {
    sleevesMarkup = `
      <path d="M82 58 L14 148 L36 168 L84 120 Z M218 58 L286 148 L264 168 L216 120 Z" fill="${base}" stroke="#3F3F46" stroke-width="1.2" />
      <polygon points="14,148 21,156 42,163 36,168" fill="${trim}" />
      <polygon points="286,148 279,156 258,163 264,168" fill="${trim}" />
    `;
  } else if (category === "Sleeveless") {
    sleevesMarkup = `
      <path d="M82 58 Q74 92 84 120" fill="none" stroke="${trim}" stroke-width="3" />
      <path d="M218 58 Q226 92 216 120" fill="none" stroke="${trim}" stroke-width="3" />
    `;
  }

  const frontDetails = `
    <g transform="translate(174, 92)">
      <path d="M0 0 L18 0 L18 14 C18 20 9 24 9 24 C9 24 0 20 0 14 Z" fill="${trim}" stroke="#060607" stroke-width="1" />
      <text x="9" y="15" text-anchor="middle" fill="#060607" font-family="Anton, sans-serif" font-size="11">R</text>
    </g>
    <text x="112" y="106" text-anchor="middle" fill="${ink}" opacity="0.7" font-family="JetBrains Mono, monospace" font-size="6.5" letter-spacing="1.2">LOT.01</text>
    <text x="150" y="152" text-anchor="middle" fill="${ink}" font-family="Anton, sans-serif" font-size="22" letter-spacing="2.8">${frontMark}</text>
    <line x1="114" y1="159" x2="186" y2="159" stroke="${accent}" stroke-width="1.4" />
    <rect x="92" y="242" width="24" height="7" fill="${accent}" />
  `;

  const backDetails = `
    <text x="150" y="102" text-anchor="middle" fill="${ink}" font-family="Anton, sans-serif" font-size="17" letter-spacing="3">${backText}</text>
    <text x="150" y="198" text-anchor="middle" fill="${trim}" stroke="#060607" stroke-width="2" paint-order="stroke" font-family="Anton, sans-serif" font-size="78">${num}</text>
  `;

  return `
    <svg viewBox="0 0 300 280" class="w-full h-full select-none drop-shadow-[0_18px_28px_rgba(0,0,0,0.75)]" xmlns="http://www.w3.org/2000/svg">
      <defs>
        <clipPath id="clip-${uid}">
          <path d="M82 58 L118 48 Q150 60 182 48 L218 58 L216 120 L218 260 Q150 266 82 260 L84 120 Z" />
        </clipPath>
        <linearGradient id="sheen-${uid}" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.09" />
          <stop offset="50%" stop-color="#FFFFFF" stop-opacity="0.0" />
          <stop offset="100%" stop-color="#000000" stop-opacity="0.25" />
        </linearGradient>
      </defs>
      ${sleevesMarkup}
      <path d="M82 58 L118 48 Q150 60 182 48 L218 58 L216 120 L218 260 Q150 266 82 260 L84 120 Z" fill="${base}" stroke="#3F3F46" stroke-width="1.2" />
      ${patternMarkup}
      <path d="M82 58 L118 48 Q150 60 182 48 L218 58 L216 120 L218 260 Q150 266 82 260 L84 120 Z" fill="url(#sheen-${uid})" />
      <path d="M118 48 L150 78 L182 48 L172 48 L150 68 L128 48 Z" fill="${trim}" />
      ${view === "front" ? frontDetails : backDetails}
    </svg>
  `;
}

// Handle image load failures gracefully without inline onerror handlers
document.addEventListener(
  "error",
  (e) => {
    const img = e.target;
    if (img && img.classList && img.classList.contains("product-img-fallback")) {
      const pid = img.dataset.pid;
      const view = img.dataset.view || "front";
      const p = products.find((x) => x.id === pid);
      if (p && img.parentElement) {
        img.parentElement.innerHTML = generateJerseySVG(p.svgConfig, view, p.category);
      }
    }
  },
  true
);

/* -----------------------------------------------------------------------
   BOOTSTRAP & STATE SYNC
   ----------------------------------------------------------------------- */
async function bootstrapApp() {
  document.getElementById("currencySelect").value = currentCurrency;
  saveWishlist();

  try {
    const data = await apiFetch("/api/bootstrap");
    products = data.products || [];
    storeSettings = data.settings || storeSettings;
    currentUser = data.user || null;

    pruneCartAgainstCatalog();
    applyStoreSettingsUI();
    updateAccountHeaderUI();
    populateShippingZonesSelect();
    renderAllStorefront();
    document.getElementById("liveCloudPill").textContent = "RUST + SQLITE";

    // Handle payment gateway return (?payment=success|failed|cancelled&orderId=...)
    const params = new URLSearchParams(window.location.search);
    const payStatus = params.get("payment");
    const payOrderId = params.get("orderId");
    if (payStatus && payOrderId) {
      window.history.replaceState({}, "", "/");
      await handlePaymentReturn(payStatus, payOrderId);
    }

    // Handle deep link /products/<id> or ?product=<id>
    const pathMatch = window.location.pathname.match(/^\/products\/([^/]+)$/);
    const queryProd = params.get("product");
    const targetId = pathMatch?.[1] || queryProd;
    if (targetId) {
      const target = products.find(
        (p) => p.id.toLowerCase() === targetId.toLowerCase() || p.sku.toLowerCase() === targetId.toLowerCase()
      );
      if (target) openProductModal(target.id, false);
    }
  } catch (err) {
    console.error("Bootstrap error:", err);
    document.getElementById("liveCloudPill").textContent = "OFFLINE";
    showToast("Failed to load storefront data");
  }
}

function pruneCartAgainstCatalog() {
  const validIds = new Set(products.map((p) => p.id));
  const filtered = cart.filter((item) => validIds.has(item.productId) && item.qty > 0);
  if (filtered.length !== cart.length) {
    cart = filtered;
    saveCart();
  }
}

function applyStoreSettingsUI() {
  const txt = esc(storeSettings.announcementText || "ARCHIVE 01 LIVE NOW");
  const segHTML = `<span class="inline-flex items-center gap-2 text-chrome"><span class="w-1.5 h-1.5 rounded-full bg-volt"></span>${txt}</span><span>${txt}</span>`;
  document.getElementById("marqueeSegment1").innerHTML = segHTML;
  document.getElementById("marqueeSegment2").innerHTML = segHTML;

  document.getElementById("heroEditionTag").textContent =
    storeSettings.editionTag || "LIMITED RELEASE // HEAVYWEIGHT JERSEYS";

  // Preserve 2-line chrome gradient headline formatting
  const rawHeadline = (storeSettings.heroHeadline || "REINCLO\nARCHIVE 01").trim();
  const lines = rawHeadline.split(/\r?\n/).filter(Boolean);
  const headlineEl = document.getElementById("heroHeadline");
  if (lines.length >= 2) {
    headlineEl.innerHTML = `${esc(lines[0])}<br /><span class="text-transparent bg-clip-text bg-gradient-to-r from-chrome via-chrome to-concrete">${esc(lines.slice(1).join(" "))}</span>`;
  } else {
    headlineEl.textContent = rawHeadline;
  }

  document.getElementById("heroSubtext").textContent = storeSettings.heroSubtext || "";
  document.getElementById("promoInput").placeholder = `Promo code (${storeSettings.featuredPromoCode || "REINCLO10"})`;
}

function updateAccountHeaderUI() {
  const dot = document.getElementById("accountDot");
  const label = document.getElementById("accountBtnLabel");
  if (currentUser) {
    dot.className = "w-1.5 h-1.5 rounded-full bg-volt";
    label.textContent = currentUser.role === "admin" ? "Admin" : "My Orders";
  } else {
    dot.className = "w-1.5 h-1.5 rounded-full bg-concrete";
    label.textContent = "Account";
  }
}

function populateShippingZonesSelect() {
  const sel = document.getElementById("coShippingZone");
  const zones = storeSettings.shippingZones || [];
  sel.innerHTML = zones
    .map((z) => {
      const feeText = formatPriceFromUSD(z.feeUsd);
      const freeText = z.freeOverUsd ? ` (Free over ${formatPriceFromUSD(z.freeOverUsd)})` : "";
      return `<option value="${esc(z.id)}">${esc(z.label)} — ${feeText} • ${esc(z.eta)}${freeText}</option>`;
    })
    .join("");
  if (zones.some((z) => z.id === selectedShippingZone)) {
    sel.value = selectedShippingZone;
  }
}

/* -----------------------------------------------------------------------
   STOREFRONT RENDERING (SPOTLIGHT & CATALOG)
   ----------------------------------------------------------------------- */
function getTotalStock(p) {
  if (!p || !p.stock) return 0;
  return Object.values(p.stock).reduce((a, b) => a + Number(b || 0), 0);
}

function renderAllStorefront() {
  document.getElementById("heroActiveSkus").textContent = `${String(products.length).padStart(2, "0")} Numbered Kits`;
  renderSpotlight();
  renderCatalog();
  renderBag();
}

function renderSpotlight() {
  const p = products[0];
  if (!p) return;
  const total = getTotalStock(p);
  document.getElementById("spotlightSku").textContent = p.sku;
  document.getElementById("spotlightName").textContent = p.name;
  document.getElementById("spotlightCategory").textContent = p.category;
  document.getElementById("spotlightStockBadge").textContent = total > 0 ? `● ${total} IN STOCK` : "● SOLD OUT";
  document.getElementById("spotlightVisual").innerHTML = renderProductVisual(p, spotlightView);
}

window.setSpotlightView = (v) => {
  spotlightView = v;
  document.getElementById("spotFrontBtn").className =
    v === "front" ? "px-2.5 py-1 bg-chrome text-obsidian font-bold rounded-sm transition" : "px-2.5 py-1 text-concrete hover:text-chrome transition";
  document.getElementById("spotBackBtn").className =
    v === "back" ? "px-2.5 py-1 bg-chrome text-obsidian font-bold rounded-sm transition" : "px-2.5 py-1 text-concrete hover:text-chrome transition";
  renderSpotlight();
};

window.openSpotlightProduct = () => {
  if (products[0]) openProductModal(products[0].id);
};

window.toggleCardView = (id, view) => {
  cardViewMap[id] = view;
  renderCatalog();
};

window.toggleWishlistItem = (id) => {
  if (wishlist.includes(id)) {
    wishlist = wishlist.filter((x) => x !== id);
    showToast("Removed from Saved");
  } else {
    wishlist.push(id);
    showToast("Saved to Wishlist");
  }
  saveWishlist();
  renderCatalog();
  if (activeModalProductId === id) updateModalWishlistButton();
};

window.toggleSavedFilter = () => {
  const next = activeCategory === "Saved" ? "All" : "Saved";
  setCategoryTab(next);
  document.getElementById("catalog").scrollIntoView({ behavior: "smooth" });
};

function setCategoryTab(cat) {
  activeCategory = cat;
  document.querySelectorAll(".cat-tab").forEach((b) => {
    const act = b.dataset.category === activeCategory;
    b.className = act
      ? "cat-tab px-3.5 py-2 rounded-sm bg-chrome text-obsidian font-mono text-[11px] font-bold uppercase tracking-wider transition"
      : "cat-tab px-3.5 py-2 rounded-sm bg-charcoal text-concrete hover:text-chrome border border-steel font-mono text-[11px] uppercase tracking-wider transition";
  });
  renderCatalog();
}

function renderCatalog() {
  const grid = document.getElementById("productGrid");
  const q = searchQuery.toLowerCase().trim();

  let list = products.filter((p) => {
    const matchCat =
      activeCategory === "All"
        ? true
        : activeCategory === "Saved"
        ? wishlist.includes(p.id)
        : p.category === activeCategory;
    const matchQ =
      !q ||
      p.name.toLowerCase().includes(q) ||
      (p.sku || "").toLowerCase().includes(q) ||
      p.category.toLowerCase().includes(q);
    return matchCat && matchQ;
  });

  if (activeSort === "price-asc") list.sort((a, b) => a.priceUSD - b.priceUSD);
  if (activeSort === "price-desc") list.sort((a, b) => b.priceUSD - a.priceUSD);

  if (list.length === 0) {
    grid.innerHTML = `<div class="col-span-full py-16 text-center font-mono text-xs uppercase text-concrete">${
      activeCategory === "Saved" ? "No saved kits yet. Tap ★ on any jersey." : "No kits match your filter."
    }</div>`;
    return;
  }

  grid.innerHTML = list
    .map((p) => {
      const total = getTotalStock(p);
      const side = cardViewMap[p.id] || "front";
      const isSaved = wishlist.includes(p.id);
      const badgeHtml =
        p.badge && p.badge !== "None"
          ? `<span class="bg-volt text-obsidian font-mono text-[10px] font-bold uppercase px-2 py-0.5 rounded-sm">${esc(p.badge)}</span>`
          : "";

      const quickSizesHtml = SIZES.map((sz) => {
        const qty = Number(p.stock?.[sz] || 0);
        if (qty <= 0) {
          return `<span class="px-2 py-1 rounded-sm text-[10px] font-mono text-concrete/35 line-through">${sz}</span>`;
        }
        return `<button type="button" onclick="event.stopPropagation(); quickAddSize('${esc(p.id)}', '${sz}')" class="px-2 py-1 rounded-sm text-[10px] font-mono font-bold bg-obsidian hover:bg-chrome hover:text-obsidian border border-steel text-chrome transition">${sz}</button>`;
      }).join("");

      return `
        <article onclick="openProductModal('${esc(p.id)}')" class="group cursor-pointer bg-charcoal border border-steel hover:border-concrete rounded-sm overflow-hidden transition-all duration-300 flex flex-col justify-between">
          <div class="stage-glow p-5 relative">
            <div class="flex items-center justify-between gap-2 mb-3">
              <div class="flex items-center gap-2">
                <span class="font-mono text-[10px] text-concrete">${esc(p.sku)}</span>
                ${badgeHtml}
              </div>
              <div onclick="event.stopPropagation()" class="flex items-center gap-1.5">
                <button type="button" onclick="toggleWishlistItem('${esc(p.id)}')" aria-label="Toggle wishlist" class="px-1.5 py-0.5 rounded-sm border border-steel bg-obsidian font-mono text-[10px] ${
                  isSaved ? "text-volt border-volt/50" : "text-concrete hover:text-chrome"
                }">${isSaved ? "★" : "☆"}</button>
                <div class="inline-flex border border-steel bg-obsidian p-0.5 rounded-sm font-mono text-[9px] uppercase">
                  <button type="button" onclick="toggleCardView('${esc(p.id)}', 'front')" class="px-1.5 py-0.5 rounded-sm ${side === "front" ? "bg-chrome text-obsidian font-bold" : "text-concrete hover:text-chrome"}">F</button>
                  <button type="button" onclick="toggleCardView('${esc(p.id)}', 'back')" class="px-1.5 py-0.5 rounded-sm ${side === "back" ? "bg-chrome text-obsidian font-bold" : "text-concrete hover:text-chrome"}">B</button>
                </div>
              </div>
            </div>

            <div class="w-full aspect-square max-w-[240px] mx-auto transition-transform duration-500 group-hover:scale-105">
              ${renderProductVisual(p, side)}
            </div>

            <div class="mt-4 pt-3 border-t border-steel/80 flex items-center justify-between gap-1 opacity-100 sm:opacity-0 sm:group-hover:opacity-100 transition-opacity duration-200">
              <span class="font-mono text-[9px] uppercase text-concrete">Quick Add:</span>
              <div class="flex items-center gap-1">${quickSizesHtml}</div>
            </div>
          </div>

          <div class="p-4 sm:p-5 bg-charcoal border-t border-steel flex items-start justify-between gap-3">
            <div class="min-w-0">
              <div class="flex items-center gap-2 font-mono text-[10px] uppercase">
                <span class="text-concrete">${esc(p.category)}</span>
                <span class="text-steel">//</span>
                <span class="${total === 0 ? "text-red-400" : total <= 5 ? "text-volt" : "text-concrete"}">${total === 0 ? "SOLD OUT" : `${total} LEFT`}</span>
              </div>
              <h3 class="font-display uppercase tracking-wide text-xl text-chrome truncate mt-0.5">${esc(p.name)}</h3>
            </div>
            <div class="font-mono font-bold text-sm text-chrome shrink-0">${formatPriceFromUSD(p.priceUSD)}</div>
          </div>
        </article>
      `;
    })
    .join("");
}

window.quickAddSize = (id, size) => addToBag(id, size);
window.jumpToCategory = (cat) => {
  setCategoryTab(cat);
  document.getElementById("catalog").scrollIntoView({ behavior: "smooth" });
};
window.focusCatalogSearch = () => {
  document.getElementById("catalog").scrollIntoView({ behavior: "smooth" });
  setTimeout(() => document.getElementById("searchInput").focus(), 350);
};

/* -----------------------------------------------------------------------
   PRODUCT DETAIL MODAL, GALLERY, ZOOM, WISHLIST & SHARE
   ----------------------------------------------------------------------- */
window.openProductModal = (id, pushUrl = true) => {
  const p = products.find((x) => x.id === id);
  if (!p) return;
  activeModalProductId = id;
  activeModalView = "front";
  activeModalGalleryIdx = null;
  isModalZoomed = false;
  document.getElementById("modalVisual").classList.remove("scale-125");
  activeModalSize = SIZES.find((sz) => (p.stock?.[sz] || 0) > 0) || null;

  if (pushUrl && window.history?.pushState) {
    window.history.pushState({ productId: id }, "", `/products/${encodeURIComponent(p.sku.toLowerCase())}`);
  }

  document.getElementById("modalSku").textContent = p.sku;
  document.getElementById("modalCategory").textContent = p.category;
  const badgeEl = document.getElementById("modalBadge");
  if (p.badge && p.badge !== "None") {
    badgeEl.textContent = p.badge;
    badgeEl.classList.remove("hidden");
  } else {
    badgeEl.classList.add("hidden");
  }
  document.getElementById("modalTitle").textContent = p.name;
  document.getElementById("modalPrice").textContent = formatPriceFromUSD(p.priceUSD);
  document.getElementById("modalDesc").textContent = p.description;
  document.getElementById("modalFabric").textContent = p.fabric;

  updateModalWishlistButton();
  setModalView("front");
  renderModalGalleryThumbs();
  renderModalSizes();

  const modal = document.getElementById("productModal");
  modal.classList.remove("hidden");
  modal.classList.add("flex");
};

window.toggleModalZoom = () => {
  isModalZoomed = !isModalZoomed;
  document.getElementById("modalVisual").classList.toggle("scale-125", isModalZoomed);
};

window.selectModalGallerySlide = (idx) => {
  activeModalGalleryIdx = idx;
  const p = products.find((x) => x.id === activeModalProductId);
  if (!p) return;
  const visualEl = document.getElementById("modalVisual");
  if (idx === null) {
    visualEl.innerHTML = renderProductVisual(p, activeModalView);
  } else {
    const url = safeUrl((p.galleryUrls || [])[idx]);
    if (url) {
      visualEl.innerHTML = `<img src="${url}" alt="${esc(p.name)} angle ${idx + 1}" class="w-full h-full object-contain" />`;
    }
  }
  renderModalGalleryThumbs();
};

function renderModalGalleryThumbs() {
  const p = products.find((x) => x.id === activeModalProductId);
  const container = document.getElementById("modalGalleryThumbs");
  const gallery = (p?.galleryUrls || []).map(safeUrl).filter(Boolean);
  if (!p || gallery.length === 0) {
    container.classList.add("hidden");
    container.innerHTML = "";
    return;
  }
  container.classList.remove("hidden");
  const primaryActive = activeModalGalleryIdx === null;
  const primaryBtn = `<button type="button" onclick="selectModalGallerySlide(null)" class="w-12 h-12 rounded-sm border ${
    primaryActive ? "border-volt" : "border-steel hover:border-chrome"
  } bg-obsidian p-1 overflow-hidden">${renderProductVisual(p, activeModalView)}</button>`;
  const galleryBtns = gallery
    .map(
      (url, i) => `<button type="button" onclick="selectModalGallerySlide(${i})" class="w-12 h-12 rounded-sm border ${
        activeModalGalleryIdx === i ? "border-volt" : "border-steel hover:border-chrome"
      } bg-obsidian p-0.5 overflow-hidden"><img src="${url}" alt="Angle ${i + 1}" class="w-full h-full object-cover rounded-xs" /></button>`
    )
    .join("");
  container.innerHTML = primaryBtn + galleryBtns;
}

window.closeProductModal = () => {
  document.getElementById("productModal").classList.add("hidden");
  document.getElementById("productModal").classList.remove("flex");
  if (window.location.pathname.startsWith("/products/") && window.history?.pushState) {
    window.history.pushState({}, "", "/");
  }
};

function updateModalWishlistButton() {
  const btn = document.getElementById("modalWishlistBtn");
  const isSaved = wishlist.includes(activeModalProductId);
  btn.textContent = isSaved ? "★ Saved" : "☆ Save";
  btn.className = isSaved
    ? "font-mono text-xs border border-volt bg-obsidian text-volt px-3 py-1 rounded-sm transition"
    : "font-mono text-xs border border-steel bg-obsidian hover:border-volt text-concrete hover:text-chrome px-3 py-1 rounded-sm transition";
}

window.toggleModalWishlist = () => {
  if (activeModalProductId) toggleWishlistItem(activeModalProductId);
};

window.copyProductLink = () => {
  const p = products.find((x) => x.id === activeModalProductId);
  if (!p) return;
  const url = `${window.location.origin}/products/${encodeURIComponent(p.sku.toLowerCase())}`;
  copyToClipboard(url, `Copied link for ${p.sku}`);
};

window.setModalView = (v) => {
  activeModalView = v;
  activeModalGalleryIdx = null;
  document.getElementById("modalFrontBtn").className =
    v === "front" ? "px-2.5 py-1 bg-chrome text-obsidian font-bold rounded-sm" : "px-2.5 py-1 text-concrete hover:text-chrome";
  document.getElementById("modalBackBtn").className =
    v === "back" ? "px-2.5 py-1 bg-chrome text-obsidian font-bold rounded-sm" : "px-2.5 py-1 text-concrete hover:text-chrome";
  const p = products.find((x) => x.id === activeModalProductId);
  if (p) {
    document.getElementById("modalVisual").innerHTML = renderProductVisual(p, v);
    renderModalGalleryThumbs();
  }
};

function renderModalSizes() {
  const p = products.find((x) => x.id === activeModalProductId);
  if (!p) return;
  document.getElementById("modalSizeGrid").innerHTML = SIZES.map((sz) => {
    const qty = Number(p.stock?.[sz] || 0);
    const soldOut = qty <= 0;
    const selected = activeModalSize === sz && !soldOut;
    return `
      <button
        type="button"
        ${soldOut ? "disabled" : `onclick="selectModalSize('${sz}')"`}
        class="rounded-sm border py-2 px-1 font-mono text-center transition ${
          soldOut
            ? "border-steel bg-obsidian text-concrete/30 cursor-not-allowed line-through"
            : selected
            ? "border-chrome bg-chrome text-obsidian font-bold"
            : "border-steel bg-obsidian text-chrome hover:border-chrome"
        }"
      >
        <div class="text-xs">${sz}</div>
        <div class="text-[9px] mt-0.5 ${selected ? "text-obsidian/80" : qty <= 2 && !soldOut ? "text-volt" : "text-concrete"}">${
      soldOut ? "OUT" : `${qty} left`
    }</div>
      </button>
    `;
  }).join("");

  const addBtn = document.getElementById("modalAddBtn");
  addBtn.disabled = !activeModalSize;
  addBtn.textContent = activeModalSize ? `Add Size ${activeModalSize} To Bag` : "Sold Out";
  addBtn.onclick = () => {
    if (!activeModalSize) return;
    addToBag(p.id, activeModalSize);
    closeProductModal();
  };
}

window.selectModalSize = (sz) => {
  activeModalSize = sz;
  renderModalSizes();
};

const SIZE_CHART = [
  { size: "S", chest: 22.0, length: 27.0, shoulder: 20.0 },
  { size: "M", chest: 23.2, length: 28.0, shoulder: 21.0 },
  { size: "L", chest: 24.5, length: 29.0, shoulder: 22.0 },
  { size: "XL", chest: 25.8, length: 30.2, shoulder: 23.0 },
  { size: "XXL", chest: 27.0, length: 31.2, shoulder: 24.0 },
];

window.openSizeGuide = () => {
  renderSizeTable();
  document.getElementById("sizeGuideModal").classList.remove("hidden");
  document.getElementById("sizeGuideModal").classList.add("flex");
};
window.closeSizeGuide = () => {
  document.getElementById("sizeGuideModal").classList.add("hidden");
  document.getElementById("sizeGuideModal").classList.remove("flex");
};
window.setSizeUnit = (u) => {
  sizeUnit = u;
  document.getElementById("unitInBtn").className = u === "in" ? "px-3 py-1 bg-chrome text-obsidian font-bold rounded-sm" : "px-3 py-1 text-concrete hover:text-chrome";
  document.getElementById("unitCmBtn").className = u === "cm" ? "px-3 py-1 bg-chrome text-obsidian font-bold rounded-sm" : "px-3 py-1 text-concrete hover:text-chrome";
  renderSizeTable();
};
function renderSizeTable() {
  const m = sizeUnit === "cm" ? 2.54 : 1;
  const suf = sizeUnit === "cm" ? " cm" : '"';
  document.getElementById("sizeTableBody").innerHTML = SIZE_CHART.map(
    (r) =>
      `<tr><td class="py-2.5 px-3.5 font-bold text-volt">${r.size}</td><td class="py-2.5 px-3.5">${(r.chest * m).toFixed(1)}${suf}</td><td class="py-2.5 px-3.5">${(r.length * m).toFixed(1)}${suf}</td><td class="py-2.5 px-3.5">${(r.shoulder * m).toFixed(1)}${suf}</td></tr>`
  ).join("");
}

/* -----------------------------------------------------------------------
   POLICIES MODAL
   ----------------------------------------------------------------------- */
const POLICY_CONTENT = {
  shipping: {
    title: "Shipping & Dispatch Zones",
    html: `
      <p><strong class="text-chrome">Inside Dhaka Express:</strong> 1–2 business days via REINCLO Dhaka Express (${formatPriceFromUSD(2)} — free on orders over ${formatPriceFromUSD(100)}).</p>
      <p><strong class="text-chrome">Outside Dhaka Courier:</strong> 2–4 business days via Steadfast / Pathao (${formatPriceFromUSD(3.5)} — free over ${formatPriceFromUSD(120)}).</p>
      <p><strong class="text-chrome">Worldwide Courier:</strong> 5–9 business days via DHL Express (${formatPriceFromUSD(18)} — free over ${formatPriceFromUSD(220)}).</p>
    `,
  },
  returns: {
    title: "Returns & Size Exchanges",
    html: `
      <p>Unworn, unwashed jerseys with original woven hem tags intact may be exchanged for another size within <strong class="text-chrome">7 days of delivery</strong> (subject to stock availability).</p>
      <p>Orders still in <strong class="text-chrome">Order Placed</strong> status can be cancelled directly from your Account Order History, automatically releasing inventory back into stock.</p>
    `,
  },
  privacy: {
    title: "Privacy & Terms",
    html: `
      <p>Customer shipping details are stored privately and never broadcast to public visitors. Guest order tracking requires both your Order ID and checkout email or phone number.</p>
      <p>Passwords are salted and hashed with Argon2id, and sessions use signed HttpOnly cookies.</p>
    `,
  },
};

window.openPolicyModal = (key) => {
  const entry = POLICY_CONTENT[key] || POLICY_CONTENT.shipping;
  document.getElementById("policyTitle").textContent = entry.title;
  document.getElementById("policyBody").innerHTML = entry.html;
  document.getElementById("policyModal").classList.remove("hidden");
  document.getElementById("policyModal").classList.add("flex");
};
window.closePolicyModal = () => {
  document.getElementById("policyModal").classList.add("hidden");
  document.getElementById("policyModal").classList.remove("flex");
};

/* -----------------------------------------------------------------------
   SHOPPING BAG, PROMO VALIDATION & TRANSACTIONAL CHECKOUT
   ----------------------------------------------------------------------- */
function addToBag(productId, size) {
  const p = products.find((x) => x.id === productId);
  if (!p) return;
  const maxStock = Number(p.stock?.[size] || 0);
  const existing = cart.find((c) => c.productId === productId && c.size === size);
  if (existing) {
    if (existing.qty >= maxStock) {
      showToast(`Max available stock (${maxStock}) reached for Size ${size}`);
      return;
    }
    existing.qty += 1;
  } else {
    if (maxStock <= 0) return;
    cart.push({ productId, size, qty: 1 });
  }
  saveCart();
  renderBag();
  openBag();
  showToast(`Added ${p.name} (${size})`);
}

window.updateBagQty = (idx, delta) => {
  const item = cart[idx];
  if (!item) return;
  const p = products.find((x) => x.id === item.productId);
  const maxStock = Number(p?.stock?.[item.size] || 0);
  const next = item.qty + delta;
  if (next <= 0) cart.splice(idx, 1);
  else if (next > maxStock) {
    showToast(`Only ${maxStock} left in Size ${item.size}`);
    return;
  } else {
    item.qty = next;
  }
  saveCart();
  renderBag();
};

window.removeBagItem = (idx) => {
  cart.splice(idx, 1);
  saveCart();
  renderBag();
};

function getBagTotalsUSD() {
  const subtotalUSD = cart.reduce((sum, item) => {
    const p = products.find((x) => x.id === item.productId);
    return sum + (p ? Number(p.priceUSD) * item.qty : 0);
  }, 0);

  let discountUSD = 0;
  if (appliedPromo && appliedPromo.valid) {
    if (appliedPromo.discountType === "percent") {
      discountUSD = Math.min(subtotalUSD, subtotalUSD * (Number(appliedPromo.discountValue) / 100));
    } else {
      discountUSD = Math.min(subtotalUSD, Number(appliedPromo.discountValue));
    }
  }
  const afterDiscount = Math.max(0, subtotalUSD - discountUSD);
  const zone = getZoneById(selectedShippingZone);
  const shippingUSD = cart.length > 0 ? computeShippingUSD(zone, afterDiscount) : 0;
  const totalUSD = afterDiscount + shippingUSD;
  return { subtotalUSD, discountUSD, shippingUSD, totalUSD, zone };
}

function renderBag() {
  const count = cart.reduce((s, i) => s + i.qty, 0);
  document.getElementById("bagCountBadge").textContent = count;
  document.getElementById("bagSubtitle").textContent = `${count} ${count === 1 ? "ITEM" : "ITEMS"}`;

  const listEl = document.getElementById("bagItemsList");
  if (cart.length === 0) {
    listEl.innerHTML = `<div class="py-16 text-center font-mono text-xs uppercase text-concrete">Your bag is empty.</div>`;
  } else {
    listEl.innerHTML = cart
      .map((item, idx) => {
        const p = products.find((x) => x.id === item.productId);
        if (!p) return "";
        return `
          <div class="bg-obsidian border border-steel rounded-sm p-3 flex gap-3">
            <div class="w-16 h-16 stage-glow border border-steel rounded-sm p-1 shrink-0">${renderProductVisual(p, "front")}</div>
            <div class="flex-1 min-w-0 flex flex-col justify-between">
              <div class="flex items-start justify-between gap-2">
                <div class="truncate">
                  <div class="font-display uppercase tracking-wide text-base text-chrome truncate">${esc(p.name)}</div>
                  <div class="font-mono text-[10px] text-concrete">SIZE ${esc(item.size)} // ${esc(p.sku)}</div>
                </div>
                <button type="button" onclick="removeBagItem(${idx})" class="text-xs text-concrete hover:text-chrome">✕</button>
              </div>
              <div class="flex items-center justify-between mt-2 font-mono text-xs">
                <div class="inline-flex border border-steel rounded-sm">
                  <button type="button" onclick="updateBagQty(${idx}, -1)" class="px-2 py-0.5 hover:bg-carbon">−</button>
                  <span class="px-2.5 py-0.5 font-bold">${item.qty}</span>
                  <button type="button" onclick="updateBagQty(${idx}, 1)" class="px-2 py-0.5 hover:bg-carbon">+</button>
                </div>
                <span class="font-bold text-chrome">${formatPriceFromUSD(p.priceUSD * item.qty)}</span>
              </div>
            </div>
          </div>`;
      })
      .join("");
  }

  const { subtotalUSD, discountUSD, shippingUSD, zone } = getBagTotalsUSD();
  const bagEstimate = Math.max(0, subtotalUSD - discountUSD);
  document.getElementById("bagSubtotal").textContent = formatPriceFromUSD(subtotalUSD);
  document.getElementById("bagShippingHint").textContent =
    cart.length === 0
      ? "—"
      : shippingUSD === 0
      ? `FREE (${zone.label})`
      : `From ${formatPriceFromUSD(shippingUSD)}`;

  const discRow = document.getElementById("bagDiscountRow");
  if (appliedPromo && discountUSD > 0 && subtotalUSD > 0) {
    discRow.classList.remove("hidden");
    document.getElementById("bagDiscountLabel").textContent = `PROMO (${appliedPromo.code})`;
    document.getElementById("bagDiscount").textContent = `-${formatPriceFromUSD(discountUSD)}`;
  } else {
    discRow.classList.add("hidden");
  }
  document.getElementById("bagTotal").textContent = formatPriceFromUSD(bagEstimate);
  document.getElementById("checkoutTriggerBtn").disabled = cart.length === 0;
}

window.applyPromoCode = async () => {
  const code = document.getElementById("promoInput").value.trim().toUpperCase();
  const msg = document.getElementById("promoMsg");
  if (!code) return;

  const { subtotalUSD } = getBagTotalsUSD();
  try {
    const res = await apiFetch("/api/promo/validate", {
      method: "POST",
      body: JSON.stringify({ code, subtotalUsd: subtotalUSD }),
    });
    msg.classList.remove("hidden");
    if (res.valid) {
      appliedPromo = res;
      msg.className = "font-mono text-[11px] text-volt flex items-center justify-between gap-2";
      msg.innerHTML = `<span>✓ ${esc(res.code)} ${esc(res.message)}</span><button type="button" onclick="clearPromoCode()" class="underline text-concrete hover:text-chrome">Remove</button>`;
    } else {
      appliedPromo = null;
      msg.className = "font-mono text-[11px] text-red-400";
      msg.textContent = res.message || "Invalid promo code";
    }
    renderBag();
    updateCheckoutSummary();
  } catch (err) {
    showToast(err.message);
  }
};

window.clearPromoCode = () => {
  appliedPromo = null;
  document.getElementById("promoInput").value = "";
  document.getElementById("promoMsg").classList.add("hidden");
  renderBag();
  updateCheckoutSummary();
};

window.openBag = () => {
  document.getElementById("bagBackdrop").classList.remove("hidden");
  document.getElementById("bagDrawer").classList.remove("translate-x-full");
};
window.closeBag = () => {
  document.getElementById("bagBackdrop").classList.add("hidden");
  document.getElementById("bagDrawer").classList.add("translate-x-full");
};

function updateCheckoutSummary() {
  const { subtotalUSD, discountUSD, shippingUSD, totalUSD } = getBagTotalsUSD();
  document.getElementById("coSummaryItems").innerHTML = cart
    .map((i) => {
      const p = products.find((x) => x.id === i.productId);
      if (!p) return "";
      return `<div class="flex justify-between"><span>${i.qty}× ${esc(p.name)} (${esc(i.size)})</span><span class="font-semibold">${formatPriceFromUSD(p.priceUSD * i.qty)}</span></div>`;
    })
    .join("");
  document.getElementById("coSubtotalDue").textContent = formatPriceFromUSD(subtotalUSD);
  const discRow = document.getElementById("coDiscountRow");
  if (discountUSD > 0) {
    discRow.classList.remove("hidden");
    document.getElementById("coDiscountDue").textContent = `-${formatPriceFromUSD(discountUSD)}`;
  } else {
    discRow.classList.add("hidden");
  }
  document.getElementById("coShippingDue").textContent =
    shippingUSD === 0 ? "COMPLIMENTARY" : formatPriceFromUSD(shippingUSD);
  document.getElementById("coTotalDue").textContent = formatPriceFromUSD(totalUSD);
}

window.openCheckoutModal = () => {
  pruneCartAgainstCatalog();
  if (cart.length === 0) {
    showToast("Your bag is empty");
    return;
  }
  closeBag();
  if (currentUser) {
    if (currentUser.fullName && !document.getElementById("coName").value) {
      document.getElementById("coName").value = currentUser.fullName;
    }
    if (currentUser.email) document.getElementById("coEmail").value = currentUser.email;
    if (currentUser.phone && !document.getElementById("coPhone").value) {
      document.getElementById("coPhone").value = currentUser.phone;
    }
    if (currentUser.defaultAddress && !document.getElementById("coAddress").value) {
      document.getElementById("coAddress").value = currentUser.defaultAddress;
    }
    if (currentUser.defaultCity && !document.getElementById("coCity").value) {
      document.getElementById("coCity").value = currentUser.defaultCity;
    }
  }
  document.getElementById("coErrorMsg").classList.add("hidden");
  updatePaymentGatewayHint();
  updateCheckoutSummary();
  document.getElementById("checkoutFormView").classList.remove("hidden");
  document.getElementById("checkoutSuccessView").classList.add("hidden");
  document.getElementById("checkoutModal").classList.remove("hidden");
  document.getElementById("checkoutModal").classList.add("flex");
};

window.closeCheckoutModal = () => {
  document.getElementById("checkoutModal").classList.add("hidden");
  document.getElementById("checkoutModal").classList.remove("flex");
};

document.getElementById("coShippingZone").addEventListener("change", (e) => {
  selectedShippingZone = e.target.value;
  localStorage.setItem(STORAGE_KEYS.SHIPPING_ZONE, selectedShippingZone);
  updateCheckoutSummary();
  renderBag();
});

function updatePaymentGatewayHint() {
  const method = document.getElementById("coPayment").value;
  const wrap = document.getElementById("coPaymentRefWrap");
  const hint = document.getElementById("coGatewayHint");
  const caps = storeSettings.paymentGateways || {};

  if (method === "Cash on Delivery") {
    wrap.classList.add("hidden");
    return;
  }
  wrap.classList.remove("hidden");
  if (method === "Card") {
    hint.textContent = caps.stripeLive
      ? "→ Redirects securely to Stripe Checkout"
      : caps.sslcommerzLive
      ? "→ Redirects securely to SSLCommerz Card Gateway"
      : "→ Redirects to REINCLO Signed Sandbox Gateway (Dev Mode)";
  } else {
    hint.textContent = caps.sslcommerzLive
      ? "→ Redirects securely to SSLCommerz (bKash / Nagad)"
      : "→ Redirects to REINCLO Signed Sandbox Gateway (Dev Mode)";
  }
}

document.getElementById("coPayment").addEventListener("change", updatePaymentGatewayHint);

async function handlePaymentReturn(payStatus, orderId) {
  let savedContact = "";
  try {
    const raw = sessionStorage.getItem("reinclo_pending_order");
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed.orderId === orderId) savedContact = parsed.email || "";
      sessionStorage.removeItem("reinclo_pending_order");
    }
  } catch {
    // ignore
  }

  if (payStatus === "success") {
    try {
      const q = new URLSearchParams({ orderId });
      if (savedContact) q.set("contact", savedContact);
      const order = await apiFetch(`/api/orders/track?${q.toString()}`);
      lastConfirmedOrder = order;
      document.getElementById("confirmedOrderId").textContent = order.orderId;
      document.getElementById("confirmedSheetStatus").textContent =
        `✓ Payment verified (${order.paymentProvider?.toUpperCase() || "GATEWAY"} // ${order.paymentStatus})`;
      document.getElementById("checkoutFormView").classList.add("hidden");
      document.getElementById("checkoutSuccessView").classList.remove("hidden");
      document.getElementById("checkoutModal").classList.remove("hidden");
      document.getElementById("checkoutModal").classList.add("flex");
      showToast(`Payment confirmed for ${orderId}`);
    } catch {
      openTrackModal(orderId, savedContact);
      showToast(`Payment completed for ${orderId}`);
    }
  } else if (payStatus === "failed") {
    showToast(`Payment declined for ${orderId}. Reserved stock was released.`);
  } else if (payStatus === "cancelled") {
    showToast(`Checkout cancelled for ${orderId}. Reserved stock was released.`);
  }
}

document.getElementById("checkoutForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const btn = document.getElementById("placeOrderBtn");
  const errEl = document.getElementById("coErrorMsg");
  errEl.classList.add("hidden");
  btn.disabled = true;
  btn.textContent = "PROCESSING TRANSACTION...";

  try {
    const email = document.getElementById("coEmail").value.trim().toLowerCase();
    const payload = {
      customerName: document.getElementById("coName").value.trim(),
      email,
      phone: document.getElementById("coPhone").value.trim(),
      address: document.getElementById("coAddress").value.trim(),
      city: document.getElementById("coCity").value.trim(),
      shippingZone: document.getElementById("coShippingZone").value,
      paymentMethod: document.getElementById("coPayment").value,
      paymentRef: document.getElementById("coPaymentRef").value.trim() || null,
      currency: currentCurrency,
      promoCode: appliedPromo?.valid ? appliedPromo.code : null,
      items: cart.map((i) => ({ productId: i.productId, size: i.size, qty: i.qty })),
    };

    const res = await apiFetch("/api/checkout", {
      method: "POST",
      body: JSON.stringify(payload),
    });

    cart = [];
    appliedPromo = null;
    saveCart();
    document.getElementById("promoInput").value = "";
    document.getElementById("promoMsg").classList.add("hidden");

    if (res.paymentRequired && res.paymentUrl) {
      sessionStorage.setItem("reinclo_pending_order", JSON.stringify({ orderId: res.orderId, email }));
      window.location.href = res.paymentUrl;
      return;
    }

    lastConfirmedOrder = res;
    document.getElementById("confirmedOrderId").textContent = res.orderId;
    document.getElementById("confirmedSheetStatus").textContent =
      "✓ Verified & logged in SQLite (Server auto-syncing Google Sheet if configured)";

    document.getElementById("checkoutFormView").classList.add("hidden");
    document.getElementById("checkoutSuccessView").classList.remove("hidden");

    products = await apiFetch("/api/products");
    renderAllStorefront();
  } catch (err) {
    errEl.textContent = err.message;
    errEl.classList.remove("hidden");
  } finally {
    btn.disabled = false;
    btn.textContent = "Confirm & Place Order";
  }
});

window.trackConfirmedOrder = () => {
  if (!lastConfirmedOrder) return;
  closeCheckoutModal();
  openTrackModal(lastConfirmedOrder.orderId, lastConfirmedOrder.email);
};

window.printConfirmedReceipt = () => {
  if (lastConfirmedOrder) printOrderReceipt(lastConfirmedOrder);
};

function printOrderReceipt(order) {
  const area = document.getElementById("printInvoiceArea");
  const dateStr = new Date(order.createdAt).toLocaleString();
  area.innerHTML = `
    <div style="max-width:680px;margin:0 auto;font-family:monospace;">
      <h1 style="font-size:24px;margin:0;">REINCLO // OFFICIAL RECEIPT</h1>
      <p style="margin:6px 0;">Order ID: <strong>${esc(order.orderId)}</strong> &bull; Date: ${esc(dateStr)}</p>
      <hr />
      <p><strong>Customer:</strong> ${esc(order.customerName)} (${esc(order.email)}, ${esc(order.phone)})</p>
      <p><strong>Shipping:</strong> ${esc(order.address)}, ${esc(order.city)} — ${esc(order.shippingZone)}</p>
      <p><strong>Payment:</strong> ${esc(order.paymentMethod)} (${esc(order.paymentStatus)})</p>
      <table style="width:100%;border-collapse:collapse;margin:12px 0;">
        <thead><tr style="border-bottom:1px solid #000;"><th align="left">Item</th><th align="center">Size</th><th align="center">Qty</th><th align="right">Amount</th></tr></thead>
        <tbody>
          ${(order.items || [])
            .map(
              (i) =>
                `<tr><td>${esc(i.name)} (${esc(i.sku)})</td><td align="center">${esc(i.size)}</td><td align="center">${i.qty}</td><td align="right">${formatPriceFromUSD(
                  i.priceUsd * i.qty,
                  order.currency
                )}</td></tr>`
            )
            .join("")}
        </tbody>
      </table>
      <hr />
      <p>Subtotal: ${formatPriceFromUSD(order.subtotalUsd, order.currency)}</p>
      ${order.discountUsd > 0 ? `<p>Discount (${esc(order.promoCode || "")}): -${formatPriceFromUSD(order.discountUsd, order.currency)}</p>` : ""}
      <p>Shipping: ${order.shippingUsd === 0 ? "COMPLIMENTARY" : formatPriceFromUSD(order.shippingUsd, order.currency)}</p>
      <p style="font-size:16px;"><strong>TOTAL: ${formatPriceFromUSD(order.totalUsd, order.currency)}</strong></p>
    </div>
  `;
  window.print();
}

function copyToClipboard(text, label = "Copied") {
  if (navigator.clipboard?.writeText) {
    navigator.clipboard
      .writeText(text)
      .then(() => showToast(label))
      .catch(() => fallbackCopy(text, label));
  } else {
    fallbackCopy(text, label);
  }
}

function fallbackCopy(text, label) {
  const ta = document.createElement("textarea");
  ta.value = text;
  document.body.appendChild(ta);
  ta.select();
  document.execCommand("copy");
  document.body.removeChild(ta);
  showToast(label);
}

window.copyOrderId = () => {
  const id = document.getElementById("confirmedOrderId").textContent;
  copyToClipboard(id, `Copied ${id}`);
};

/* -----------------------------------------------------------------------
   TRACK ORDER & CUSTOMER ACCOUNT
   ----------------------------------------------------------------------- */
function renderOrderCardHTML(order, options = {}) {
  const { showTrackBtn = false, allowCancel = false, showPrint = true } = options;
  const isCancelled = order.status === "Cancelled";
  const stepIdx = isCancelled ? -1 : Math.max(0, ORDER_STEPS.indexOf(order.status));
  const dateStr = new Date(order.createdAt || Date.now()).toLocaleDateString("en-GB", {
    day: "2-digit",
    month: "short",
    year: "numeric",
  });

  return `
    <div class="bg-obsidian border border-steel rounded-sm p-4 space-y-3">
      <div class="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-steel font-mono text-xs">
        <div>
          <span class="font-bold text-chrome">${esc(order.orderId)}</span>
          <span class="text-concrete ml-2">${esc(dateStr)}</span>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <span class="bg-charcoal border border-steel ${isCancelled ? "text-red-400" : "text-volt"} px-2 py-0.5 rounded-sm text-[10px] font-bold uppercase">${esc(order.status)}</span>
          ${showTrackBtn ? `<button type="button" onclick="closeAccountModal(); openTrackModal('${esc(order.orderId)}', '${esc(order.email)}')" class="text-[10px] underline text-chrome hover:text-volt uppercase">Track</button>` : ""}
          ${showPrint ? `<button type="button" onclick="printOrderById('${esc(order.orderId)}')" class="text-[10px] underline text-concrete hover:text-chrome uppercase">Receipt</button>` : ""}
          ${allowCancel && order.status === "Order Placed" ? `<button type="button" onclick="cancelCustomerOrder('${esc(order.orderId)}')" class="text-[10px] underline text-red-400 hover:text-red-300 uppercase">Cancel</button>` : ""}
        </div>
      </div>

      ${
        isCancelled
          ? `<div class="bg-red-950/30 border border-red-900/60 rounded-sm p-2.5 font-mono text-[11px] text-red-300">Order cancelled — inventory restored.</div>`
          : `<div class="grid grid-cols-5 gap-1.5">
              ${ORDER_STEPS.map((st, idx) => {
                const done = idx <= stepIdx;
                return `
                  <div>
                    <div class="h-1.5 rounded-sm ${done ? "bg-volt" : "bg-steel"}"></div>
                    <div class="font-mono text-[9px] uppercase mt-1 ${done ? "text-chrome font-semibold" : "text-concrete/50"}">${st}</div>
                  </div>`;
              }).join("")}
            </div>`
      }

      <div class="bg-charcoal border border-steel rounded-sm p-2.5 font-mono text-[11px] flex flex-wrap justify-between gap-2">
        <div><span class="text-concrete uppercase">${esc(order.courierName || "Courier")}: </span><span class="text-chrome">${esc(order.trackingNote || "Processing")}</span></div>
        <div class="text-concrete">${esc(order.address)}, ${esc(order.city || "")}</div>
      </div>

      <div class="space-y-1 font-mono text-xs">
        ${(order.items || [])
          .map(
            (i) =>
              `<div class="flex justify-between text-chrome"><span>${i.qty}× ${esc(i.name)} (${esc(i.size)})</span><span>${formatPriceFromUSD(
                i.priceUsd * i.qty,
                order.currency
              )}</span></div>`
          )
          .join("")}
        ${order.discountUsd > 0 ? `<div class="flex justify-between text-volt"><span>Discount (${esc(order.promoCode || "")})</span><span>-${formatPriceFromUSD(order.discountUsd, order.currency)}</span></div>` : ""}
        <div class="flex justify-between text-concrete"><span>Shipping (${esc(order.shippingZone)})</span><span>${order.shippingUsd === 0 ? "COMPLIMENTARY" : formatPriceFromUSD(order.shippingUsd, order.currency)}</span></div>
        <div class="flex justify-between font-bold text-volt pt-2 border-t border-steel">
          <span>TOTAL (${esc(order.paymentMethod)} • ${esc(order.paymentStatus)})</span>
          <span>${formatPriceFromUSD(order.totalUsd, order.currency)}</span>
        </div>
      </div>
    </div>
  `;
}

window.printOrderById = (orderId) => {
  const order =
    customerOrdersCache.find((o) => o.orderId === orderId) ||
    (lastConfirmedOrder?.orderId === orderId ? lastConfirmedOrder : null);
  if (order) printOrderReceipt(order);
};

window.openTrackModal = (prefillId = "", prefillContact = "") => {
  document.getElementById("trackModal").classList.remove("hidden");
  document.getElementById("trackModal").classList.add("flex");
  if (prefillId) {
    document.getElementById("trackOrderInput").value = prefillId;
    if (prefillContact) document.getElementById("trackContactInput").value = prefillContact;
    lookupOrder(prefillId, prefillContact);
  }
};
window.closeTrackModal = () => {
  document.getElementById("trackModal").classList.add("hidden");
  document.getElementById("trackModal").classList.remove("flex");
};

async function lookupOrder(rawId, rawContact = "") {
  const id = rawId.trim().toUpperCase();
  const contact = rawContact.trim();
  const container = document.getElementById("trackResult");
  try {
    const params = new URLSearchParams({ orderId: id });
    if (contact) params.set("contact", contact);
    const order = await apiFetch(`/api/orders/track?${params.toString()}`);
    lastConfirmedOrder = order;
    container.innerHTML = renderOrderCardHTML(order, { showPrint: true });
  } catch (err) {
    container.innerHTML = `<div class="bg-obsidian border border-steel rounded-sm p-4 font-mono text-xs text-red-400 text-center">${esc(err.message)}</div>`;
  }
}

document.getElementById("trackForm").addEventListener("submit", (e) => {
  e.preventDefault();
  lookupOrder(
    document.getElementById("trackOrderInput").value,
    document.getElementById("trackContactInput").value
  );
});

window.openAccountModal = async () => {
  await renderAccountModal();
  document.getElementById("accountModal").classList.remove("hidden");
  document.getElementById("accountModal").classList.add("flex");
};
window.closeAccountModal = () => {
  document.getElementById("accountModal").classList.add("hidden");
  document.getElementById("accountModal").classList.remove("flex");
};

window.setAuthMode = (mode) => {
  authMode = mode;
  document.getElementById("authTabSignIn").className =
    mode === "signin" ? "px-4 py-1.5 bg-chrome text-obsidian font-bold rounded-sm" : "px-4 py-1.5 text-concrete hover:text-chrome";
  document.getElementById("authTabSignUp").className =
    mode === "signup" ? "px-4 py-1.5 bg-chrome text-obsidian font-bold rounded-sm" : "px-4 py-1.5 text-concrete hover:text-chrome";
  document.getElementById("authSubmitBtn").textContent = mode === "signin" ? "Sign In" : "Create Account";
  document.getElementById("authNameWrap").classList.toggle("hidden", mode !== "signup");
  document.getElementById("authErrorMsg").classList.add("hidden");
};

window.requestPasswordReset = async () => {
  const email = document.getElementById("authEmail").value.trim().toLowerCase();
  if (!email) {
    showToast("Enter your email address first");
    return;
  }
  try {
    await apiFetch("/api/auth/password/forgot", {
      method: "POST",
      body: JSON.stringify({ email }),
    });
    showToast("If the account exists, password reset instructions were created");
  } catch (err) {
    showToast(err.message);
  }
};

document.getElementById("customerAuthForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const email = document.getElementById("authEmail").value.trim().toLowerCase();
  const password = document.getElementById("authPassword").value;
  const fullName = document.getElementById("authFullName").value.trim();
  const errEl = document.getElementById("authErrorMsg");
  errEl.classList.add("hidden");

  try {
    const endpoint = authMode === "signup" ? "/api/auth/register" : "/api/auth/login";
    currentUser = await apiFetch(endpoint, {
      method: "POST",
      body: JSON.stringify(authMode === "signup" ? { email, password, fullName } : { email, password }),
    });
    updateAccountHeaderUI();
    await renderAccountModal();
    showToast(`Signed in as ${currentUser.email}`);
  } catch (err) {
    errEl.textContent = err.message;
    errEl.classList.remove("hidden");
  }
});

document.getElementById("accountProfileForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    currentUser = await apiFetch("/api/account/profile", {
      method: "PUT",
      body: JSON.stringify({
        fullName: document.getElementById("profName").value.trim(),
        phone: document.getElementById("profPhone").value.trim(),
        defaultAddress: document.getElementById("profAddress").value.trim(),
        defaultCity: document.getElementById("profCity").value.trim(),
      }),
    });
    showToast("Shipping profile saved");
  } catch (err) {
    showToast(err.message);
  }
});

window.customerSignOut = async () => {
  try {
    await apiFetch("/api/auth/logout", { method: "POST" });
  } catch {
    // ignore
  }
  currentUser = null;
  customerOrdersCache = [];
  updateAccountHeaderUI();
  await renderAccountModal();
  showToast("Signed out");
};

window.cancelCustomerOrder = async (orderId) => {
  try {
    await apiFetch(`/api/account/orders/${encodeURIComponent(orderId)}/cancel`, { method: "POST" });
    showToast(`Order ${orderId} cancelled & stock restored`);
    products = await apiFetch("/api/products");
    renderAllStorefront();
    await renderAccountModal();
  } catch (err) {
    showToast(err.message);
  }
};

async function renderAccountModal() {
  const authView = document.getElementById("accountAuthView");
  const profView = document.getElementById("accountProfileView");
  if (!currentUser) {
    authView.classList.remove("hidden");
    profView.classList.add("hidden");
    return;
  }
  authView.classList.add("hidden");
  profView.classList.remove("hidden");
  document.getElementById("profileEmailHeading").textContent = currentUser.email;
  document.getElementById("profName").value = currentUser.fullName || "";
  document.getElementById("profPhone").value = currentUser.phone || "";
  document.getElementById("profAddress").value = currentUser.defaultAddress || "";
  document.getElementById("profCity").value = currentUser.defaultCity || "";

  const list = document.getElementById("customerOrderHistoryList");
  list.innerHTML = `<div class="font-mono text-xs text-concrete py-4">Loading your orders...</div>`;
  try {
    customerOrdersCache = await apiFetch("/api/account/orders");
    list.innerHTML =
      customerOrdersCache.length === 0
        ? `<div class="bg-obsidian border border-steel rounded-sm p-6 font-mono text-xs text-center text-concrete">No orders placed under ${esc(currentUser.email)} yet.</div>`
        : customerOrdersCache
            .map((o) => renderOrderCardHTML(o, { showTrackBtn: true, allowCancel: true, showPrint: true }))
            .join("");
  } catch (err) {
    list.innerHTML = `<div class="font-mono text-xs text-red-400">${esc(err.message)}</div>`;
  }
}

/* -----------------------------------------------------------------------
   ADMIN STUDIO (SERVER-AUTH PROTECTED, 6 TABS)
   ----------------------------------------------------------------------- */
window.openAdminGate = async () => {
  if (currentUser && currentUser.role === "admin") {
    await openAdminStudio();
    return;
  }
  document.getElementById("adminAuthError").classList.add("hidden");
  document.getElementById("adminLoginPassword").value = "";
  document.getElementById("adminGateModal").classList.remove("hidden");
  document.getElementById("adminGateModal").classList.add("flex");
};

window.closeAdminGate = () => {
  document.getElementById("adminGateModal").classList.add("hidden");
  document.getElementById("adminGateModal").classList.remove("flex");
};

document.getElementById("adminLoginForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const errEl = document.getElementById("adminAuthError");
  errEl.classList.add("hidden");
  try {
    const user = await apiFetch("/api/auth/login", {
      method: "POST",
      body: JSON.stringify({
        email: document.getElementById("adminLoginEmail").value.trim(),
        password: document.getElementById("adminLoginPassword").value,
      }),
    });
    if (user.role !== "admin") {
      errEl.textContent = "This account does not have admin privileges.";
      errEl.classList.remove("hidden");
      return;
    }
    currentUser = user;
    updateAccountHeaderUI();
    closeAdminGate();
    await openAdminStudio();
  } catch (err) {
    errEl.textContent = err.message;
    errEl.classList.remove("hidden");
  }
});

async function openAdminStudio() {
  const overlay = document.getElementById("adminStudioOverlay");
  overlay.classList.remove("hidden");
  overlay.classList.add("flex");
  updateAdminPreview();
  updatePriceConversionHint();
  await refreshAdminData();
}

async function refreshAdminData() {
  try {
    const [dash, ordersRes, promosRes, settingsRes] = await Promise.all([
      apiFetch("/api/admin/dashboard"),
      apiFetch("/api/admin/orders"),
      apiFetch("/api/admin/promos"),
      apiFetch("/api/admin/settings"),
    ]);
    adminDashboard = dash;
    adminOrders = ordersRes;
    adminPromos = promosRes;
    adminSettings = settingsRes;

    renderAdminDashboard();
    renderAdminOrders();
    renderAdminProducts();
    renderAdminPromos();
    renderSheetMirror();
    populateSheetConfigUI();
    populateAdminCmsForm();
  } catch (err) {
    showToast(err.message);
  }
}

window.closeAdminStudio = () => {
  document.getElementById("adminStudioOverlay").classList.add("hidden");
  document.getElementById("adminStudioOverlay").classList.remove("flex");
};

window.switchAdminTab = (tab) => {
  document.querySelectorAll(".admin-panel").forEach((p) => p.classList.add("hidden"));
  document.getElementById(`adminTab-${tab}`).classList.remove("hidden");
  document.querySelectorAll(".admin-tab").forEach((b) => {
    const act = b.dataset.adminTab === tab;
    b.classList.toggle("border-volt", act);
    b.classList.toggle("text-chrome", act);
    b.classList.toggle("font-bold", act);
    b.classList.toggle("border-transparent", !act);
    b.classList.toggle("text-concrete", !act);
  });
};

function renderAdminDashboard() {
  if (!adminDashboard) return;
  document.getElementById("kpiRevenue").textContent = formatPriceFromUSD(adminDashboard.totalRevenueUsd);
  document.getElementById("kpiPaidRevenue").textContent = `Paid: ${formatPriceFromUSD(adminDashboard.paidRevenueUsd)}`;
  document.getElementById("kpiOrders").textContent = adminDashboard.totalOrders;
  document.getElementById("kpiPendingPayments").textContent = `Pending payment: ${adminDashboard.pendingPayments}`;
  document.getElementById("kpiSkus").textContent = adminDashboard.activeSkus;
  document.getElementById("kpiLowStock").textContent = adminDashboard.lowStockAlerts;

  const gw = document.getElementById("adminGatewayStatus");
  if (gw) {
    const sTxt = adminDashboard.stripeLive ? "Stripe: LIVE" : "Stripe: Sandbox Fallback";
    const sslTxt = adminDashboard.sslcommerzLive ? "SSLCommerz: LIVE" : "SSLCommerz: Sandbox Fallback";
    gw.innerHTML = `<span class="text-chrome">Payment Gateways:</span> <span class="text-volt">${sTxt}</span> • <span class="text-volt">${sslTxt}</span>`;
  }

  const feed = document.getElementById("dashboardRecentOrders");
  const recent = adminDashboard.recentOrders || [];
  if (recent.length === 0) {
    feed.innerHTML = `<div class="font-mono text-xs text-concrete py-6 text-center">No orders yet. Place a test order from the storefront.</div>`;
    return;
  }
  feed.innerHTML = recent
    .map(
      (o) => `
      <div class="bg-obsidian border border-steel rounded-sm p-3 flex flex-wrap items-center justify-between gap-2 font-mono text-xs">
        <div>
          <span class="text-chrome font-bold">${esc(o.orderId)}</span>
          <span class="text-concrete ml-2">${esc(o.customerName)} (${esc(o.city || "-")})</span>
        </div>
        <div class="flex items-center gap-3">
          <span class="text-volt">${esc(o.status)}</span>
          <span class="text-chrome font-bold">${formatPriceFromUSD(o.totalUsd, o.currency)}</span>
        </div>
      </div>`
    )
    .join("");
}

window.expireStaleReservationsNow = async () => {
  try {
    const res = await apiFetch("/api/admin/payments/expire-stale", { method: "POST" });
    showToast(`Released ${res.released} expired unpaid reservation(s)`);
    products = await apiFetch("/api/products");
    renderAllStorefront();
    await refreshAdminData();
  } catch (err) {
    showToast(err.message);
  }
};

const ADMIN_ORDER_STATUSES = [...ORDER_STEPS, "Cancelled"];
const PAYMENT_STATUSES = ["Unpaid (COD)", "Awaiting TrxID", "Pending Verification", "Pending Payment", "Paid", "Failed", "Expired", "Cancelled", "Refunded"];

window.renderAdminOrders = () => {
  const filter = document.getElementById("adminOrderFilter").value;
  const list = adminOrders.filter((o) => filter === "All" || o.status === filter);
  const container = document.getElementById("adminOrdersList");

  if (list.length === 0) {
    container.innerHTML = `<div class="bg-charcoal border border-steel rounded-sm p-6 font-mono text-xs text-concrete text-center">No orders match this status.</div>`;
    return;
  }

  container.innerHTML = list
    .map((o) => {
      const syncClass =
        o.sheetSyncStatus === "Synced"
          ? "text-volt border-volt/40"
          : o.sheetSyncStatus === "Failed"
          ? "text-red-400 border-red-900"
          : "text-concrete border-steel";
      return `
        <div class="bg-charcoal border border-steel rounded-sm p-4 space-y-3 text-xs">
          <div class="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-steel font-mono">
            <div>
              <span class="font-bold text-chrome">${esc(o.orderId)}</span>
              <span class="text-chrome ml-2">${esc(o.customerName)}</span>
              <span class="text-concrete ml-2">${esc(o.phone)} // ${esc(o.city)} (${esc(o.shippingZone)})</span>
            </div>
            <div class="flex items-center gap-2">
              <span class="text-[10px] px-2 py-0.5 rounded-sm border border-steel text-chrome uppercase">${esc(o.paymentProvider || "cod")} • ${esc(o.paymentStatus)}</span>
              <span title="${esc(o.sheetSyncError || "")}" class="text-[10px] px-2 py-0.5 rounded-sm border ${syncClass}">Sheet: ${esc(o.sheetSyncStatus || "Pending")}</span>
              <span class="font-bold text-volt">${formatPriceFromUSD(o.totalUsd, o.currency)}</span>
            </div>
          </div>

          <div class="font-mono text-[11px] text-concrete">
            ${(o.items || []).map((i) => `${i.qty}× ${esc(i.name)} [${esc(i.size)}]`).join("  //  ")}
            ${o.paymentRef ? `<span class="text-volt ml-2">Ref: ${esc(o.paymentRef)}</span>` : ""}
          </div>

          <div class="grid grid-cols-1 md:grid-cols-12 gap-2.5">
            <div class="md:col-span-3">
              <select id="status-${esc(o.orderId)}" class="w-full bg-obsidian border border-steel rounded-sm px-2.5 py-1.5 font-mono text-xs text-chrome">
                ${ADMIN_ORDER_STATUSES.map((s) => `<option value="${s}" ${o.status === s ? "selected" : ""}>${s}</option>`).join("")}
              </select>
            </div>
            <div class="md:col-span-3">
              <select id="paystatus-${esc(o.orderId)}" class="w-full bg-obsidian border border-steel rounded-sm px-2.5 py-1.5 font-mono text-xs text-chrome">
                ${PAYMENT_STATUSES.map((ps) => `<option value="${ps}" ${o.paymentStatus === ps ? "selected" : ""}>${ps}</option>`).join("")}
              </select>
            </div>
            <div class="md:col-span-4">
              <input id="track-${esc(o.orderId)}" type="text" value="${esc(o.trackingNote || "")}" placeholder="Courier tracking note..." class="w-full bg-obsidian border border-steel rounded-sm px-2.5 py-1.5 text-xs text-chrome" />
            </div>
            <div class="md:col-span-2 space-y-1.5">
              <button type="button" onclick="saveAdminOrder('${esc(o.orderId)}')" class="w-full bg-chrome text-obsidian hover:bg-white py-1.5 rounded-sm font-mono font-bold uppercase text-[11px] transition">Save</button>
              ${o.paymentStatus === "Paid" ? `<button type="button" onclick="refundAdminOrder('${esc(o.orderId)}')" class="w-full border border-red-900 text-red-400 hover:border-red-400 py-1.5 rounded-sm font-mono font-bold uppercase text-[11px] transition">Refund</button>` : ""}
            </div>
          </div>
        </div>`;
    })
    .join("");
};

window.refundAdminOrder = async (orderId) => {
  if (!window.confirm(`Refund ${orderId} and restore sold stock?`)) return;
  try {
    await apiFetch(`/api/admin/orders/${encodeURIComponent(orderId)}/refund`, {
      method: "POST",
      body: JSON.stringify({ reason: "Refund issued from admin studio" }),
    });
    showToast(`Refunded ${orderId} and restored stock`);
    products = await apiFetch("/api/products");
    renderAllStorefront();
    await refreshAdminData();
  } catch (err) {
    showToast(err.message);
  }
};

window.saveAdminOrder = async (orderId) => {
  const status = document.getElementById(`status-${orderId}`).value;
  const paymentStatus = document.getElementById(`paystatus-${orderId}`).value;
  const trackingNote = document.getElementById(`track-${orderId}`).value.trim();

  try {
    await apiFetch(`/api/admin/orders/${encodeURIComponent(orderId)}`, {
      method: "PATCH",
      body: JSON.stringify({ status, paymentStatus, trackingNote }),
    });
    showToast(`Order ${orderId} → ${status}`);
    products = await apiFetch("/api/products");
    renderAllStorefront();
    await refreshAdminData();
  } catch (err) {
    showToast(err.message);
  }
};

/* --- TAB 3: PRODUCTS --- */
window.openNewProductCreator = () => {
  resetProductForm();
  document.getElementById("productEditorCard").scrollIntoView({ behavior: "smooth" });
  document.getElementById("apName").focus();
};

window.setAdminPreviewSide = (side) => {
  adminPreviewSide = side;
  document.getElementById("apPrevFrontBtn").className =
    side === "front" ? "px-2 py-0.5 bg-chrome text-obsidian font-bold rounded-sm" : "px-2 py-0.5 text-concrete hover:text-chrome";
  document.getElementById("apPrevBackBtn").className =
    side === "back" ? "px-2 py-0.5 bg-chrome text-obsidian font-bold rounded-sm" : "px-2 py-0.5 text-concrete hover:text-chrome";
  updateAdminPreview();
};

window.updatePriceConversionHint = () => {
  const usd = Number(document.getElementById("apPriceUSD").value || 0);
  document.getElementById("priceConversionHint").textContent = `Auto-converts to: ${formatPriceFromUSD(usd, "BDT")} BDT • ${formatPriceFromUSD(usd, "GBP")} GBP`;
};

window.switchImageMode = () => {
  const mode = document.getElementById("apImageMode").value;
  document.getElementById("imgMode-svg").classList.toggle("hidden", mode !== "svg");
  document.getElementById("imgMode-upload").classList.toggle("hidden", mode !== "upload");
  document.getElementById("imgMode-url").classList.toggle("hidden", mode !== "url");
  updateAdminPreview();
};

window.handleProductImageUpload = async (event) => {
  const file = event.target.files?.[0];
  if (!file) return;
  const form = new FormData();
  form.append("file", file);
  try {
    const res = await apiFetch("/api/admin/upload", {
      method: "POST",
      body: form,
    });
    uploadedImageUrl = res.url;
    document.getElementById("apUploadedPath").textContent = `Uploaded: ${res.url}`;
    updateAdminPreview();
    showToast("Photo uploaded to server");
  } catch (err) {
    showToast(err.message);
  }
};

window.updateAdminPreview = () => {
  const mode = document.getElementById("apImageMode").value;
  const preview = document.getElementById("adminProductPreview");
  if (mode === "upload" && uploadedImageUrl) {
    preview.innerHTML = `<img src="${safeUrl(uploadedImageUrl)}" alt="Preview" class="w-full h-full object-contain" />`;
    return;
  }
  if (mode === "url") {
    const url = safeUrl(document.getElementById("apImageUrl").value.trim());
    if (url) {
      preview.innerHTML = `<img src="${url}" alt="Preview" class="w-full h-full object-contain" />`;
      return;
    }
  }
  const cfg = {
    baseColor: document.getElementById("apColor1").value,
    accentColor: document.getElementById("apColor2").value,
    trimColor: document.getElementById("apColor3").value,
    pattern: document.getElementById("apPattern").value,
    frontMark: document.getElementById("apFrontMark").value || "REINCLO",
    backText: document.getElementById("apBackText").value || "ARCHIVE",
    number: document.getElementById("apNumber").value || "01",
  };
  preview.innerHTML = generateJerseySVG(cfg, adminPreviewSide, document.getElementById("apCategory").value);
};

function renderAdminProducts() {
  const list = document.getElementById("adminProductsList");
  list.innerHTML = products
    .map(
      (p) => `
      <div class="bg-charcoal border border-steel rounded-sm p-3.5 space-y-3">
        <div class="flex items-center gap-4">
          <div class="w-16 h-16 stage-glow border border-steel rounded-sm p-1 shrink-0">${renderProductVisual(p, "front")}</div>
          <div class="flex-1 min-w-0">
            <div class="flex items-center gap-2">
              <span class="font-mono text-[10px] bg-obsidian border border-steel px-2 py-0.5 text-volt">${esc(p.sku)}</span>
              <span class="font-display uppercase tracking-wide text-lg text-chrome truncate">${esc(p.name)}</span>
            </div>
            <div class="font-mono text-[11px] text-concrete mt-0.5">
              $${Number(p.priceUSD)} (${formatPriceFromUSD(p.priceUSD, "BDT")}) // ${esc(p.category)}
            </div>
          </div>
          <div class="flex gap-1.5 font-mono text-[10px]">
            <button type="button" onclick="editAdminProduct('${esc(p.id)}')" class="border border-steel bg-obsidian hover:border-chrome text-chrome px-3 py-1.5 rounded-sm uppercase">Edit</button>
            <button type="button" onclick="deleteAdminProduct('${esc(p.id)}')" class="border border-red-900 text-red-400 hover:bg-red-900/40 px-3 py-1.5 rounded-sm uppercase transition">Del</button>
          </div>
        </div>
        <div class="grid grid-cols-5 gap-1.5 pt-2 border-t border-steel font-mono text-[10px]">
          ${SIZES.map((sz) => {
            const q = Number(p.stock?.[sz] || 0);
            return `
              <div class="bg-obsidian border border-steel rounded-sm px-1.5 py-1 flex items-center justify-between">
                <span class="text-concrete">${sz}</span>
                <div class="flex items-center gap-1">
                  <button type="button" onclick="quickAdjustStock('${esc(p.id)}', '${sz}', -1)" class="text-concrete hover:text-chrome px-0.5">−</button>
                  <span class="${q <= 2 ? "text-volt font-bold" : "text-chrome"}">${q}</span>
                  <button type="button" onclick="quickAdjustStock('${esc(p.id)}', '${sz}', 1)" class="text-concrete hover:text-chrome px-0.5">+</button>
                </div>
              </div>`;
          }).join("")}
        </div>
      </div>`
    )
    .join("");
}

window.quickAdjustStock = async (id, size, delta) => {
  const p = products.find((x) => x.id === id);
  if (!p) return;
  const nextStock = { ...p.stock };
  nextStock[size] = Math.max(0, Number(nextStock[size] || 0) + delta);
  try {
    const updated = await apiFetch(`/api/admin/products/${encodeURIComponent(id)}/stock`, {
      method: "PATCH",
      body: JSON.stringify({ stock: nextStock }),
    });
    const idx = products.findIndex((x) => x.id === id);
    if (idx >= 0) products[idx] = updated;
    renderAllStorefront();
    renderAdminProducts();
  } catch (err) {
    showToast(err.message);
  }
};

window.handleGalleryUpload = async (event) => {
  const files = Array.from(event.target.files || []);
  if (files.length === 0) return;
  for (const file of files) {
    const form = new FormData();
    form.append("file", file);
    try {
      const res = await apiFetch("/api/admin/upload", { method: "POST", body: form });
      adminGalleryUrls.push(res.url);
    } catch (err) {
      showToast(err.message);
    }
  }
  event.target.value = "";
  renderAdminGalleryList();
  showToast(`Gallery updated (${adminGalleryUrls.length} photos)`);
};

window.addGalleryUrlFromInput = () => {
  const input = document.getElementById("apGalleryUrlInput");
  const url = input.value.trim();
  if (!url) return;
  if (!(url.startsWith("https://") || url.startsWith("http://") || url.startsWith("/uploads/"))) {
    showToast("Use an http(s):// or /uploads/ URL");
    return;
  }
  adminGalleryUrls.push(url);
  input.value = "";
  renderAdminGalleryList();
};

window.removeAdminGalleryItem = (idx) => {
  adminGalleryUrls.splice(idx, 1);
  renderAdminGalleryList();
};

function renderAdminGalleryList() {
  document.getElementById("apGalleryCount").textContent = `${adminGalleryUrls.length} added`;
  const el = document.getElementById("apGalleryList");
  el.innerHTML = adminGalleryUrls
    .map(
      (url, i) => `
      <div class="relative w-14 h-14 bg-charcoal border border-steel rounded-sm overflow-hidden group">
        <img src="${safeUrl(url)}" alt="Gallery ${i + 1}" class="w-full h-full object-cover" />
        <button type="button" onclick="removeAdminGalleryItem(${i})" class="absolute top-0.5 right-0.5 w-4 h-4 bg-obsidian/90 text-red-400 text-[9px] rounded-xs">✕</button>
      </div>`
    )
    .join("");
}

window.editAdminProduct = (id) => {
  const p = products.find((x) => x.id === id);
  if (!p) return;
  document.getElementById("prodFormHeading").textContent = `Edit ${p.sku}`;
  document.getElementById("cancelEditProdBtn").classList.remove("hidden");
  document.getElementById("apId").value = p.id;
  document.getElementById("apName").value = p.name;
  document.getElementById("apSku").value = p.sku;
  document.getElementById("apCategory").value = p.category;
  document.getElementById("apPriceUSD").value = p.priceUSD;
  document.getElementById("apBadge").value = p.badge || "None";
  document.getElementById("apFabric").value = p.fabric || "280 GSM Heavy Jacquard Mesh";
  document.getElementById("apDesc").value = p.description || "";
  document.getElementById("apImageMode").value = p.imageMode || "svg";
  document.getElementById("apImageUrl").value = p.imageMode === "url" ? p.imageUrl || "" : "";
  uploadedImageUrl = p.imageMode === "upload" ? p.imageUrl || "" : "";
  adminGalleryUrls = Array.isArray(p.galleryUrls) ? [...p.galleryUrls] : [];
  renderAdminGalleryList();
  document.getElementById("apUploadedPath").textContent = uploadedImageUrl ? `Current: ${uploadedImageUrl}` : "";
  document.getElementById("apColor1").value = p.svgConfig?.baseColor || "#111114";
  document.getElementById("apColor2").value = p.svgConfig?.accentColor || "#D9FF00";
  document.getElementById("apColor3").value = p.svgConfig?.trimColor || "#F4F4F6";
  document.getElementById("apPattern").value = p.svgConfig?.pattern || "stripes";
  document.getElementById("apFrontMark").value = p.svgConfig?.frontMark || "REINCLO";
  document.getElementById("apBackText").value = p.svgConfig?.backText || "ARCHIVE";
  document.getElementById("apNumber").value = p.svgConfig?.number || "01";
  document.getElementById("apStockS").value = p.stock?.S ?? 0;
  document.getElementById("apStockM").value = p.stock?.M ?? 0;
  document.getElementById("apStockL").value = p.stock?.L ?? 0;
  document.getElementById("apStockXL").value = p.stock?.XL ?? 0;
  document.getElementById("apStockXXL").value = p.stock?.XXL ?? 0;
  updatePriceConversionHint();
  switchImageMode();
};

window.resetProductForm = () => {
  document.getElementById("adminProductForm").reset();
  document.getElementById("apId").value = "";
  uploadedImageUrl = "";
  adminGalleryUrls = [];
  renderAdminGalleryList();
  document.getElementById("apUploadedPath").textContent = "";
  document.getElementById("prodFormHeading").textContent = "Add New Product";
  document.getElementById("cancelEditProdBtn").classList.add("hidden");
  updatePriceConversionHint();
  switchImageMode();
};

document.getElementById("adminProductForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const mode = document.getElementById("apImageMode").value;
  const imageUrl =
    mode === "upload"
      ? uploadedImageUrl
      : mode === "url"
      ? document.getElementById("apImageUrl").value.trim()
      : "";

  const payload = {
    id: document.getElementById("apId").value || null,
    sku: document.getElementById("apSku").value.trim().toUpperCase(),
    name: document.getElementById("apName").value.trim(),
    category: document.getElementById("apCategory").value,
    priceUsd: Number(document.getElementById("apPriceUSD").value),
    badge: document.getElementById("apBadge").value,
    fabric: document.getElementById("apFabric").value.trim(),
    description: document.getElementById("apDesc").value.trim(),
    imageMode: mode,
    imageUrl,
    galleryUrls: adminGalleryUrls,
    svgConfig: {
      baseColor: document.getElementById("apColor1").value,
      accentColor: document.getElementById("apColor2").value,
      trimColor: document.getElementById("apColor3").value,
      pattern: document.getElementById("apPattern").value,
      frontMark: document.getElementById("apFrontMark").value.trim() || "REINCLO",
      backText: document.getElementById("apBackText").value.trim() || "ARCHIVE",
      number: document.getElementById("apNumber").value.trim() || "01",
    },
    stock: {
      S: Number(document.getElementById("apStockS").value),
      M: Number(document.getElementById("apStockM").value),
      L: Number(document.getElementById("apStockL").value),
      XL: Number(document.getElementById("apStockXL").value),
      XXL: Number(document.getElementById("apStockXXL").value),
    },
  };

  try {
    const saved = await apiFetch("/api/admin/products", {
      method: "POST",
      body: JSON.stringify(payload),
    });
    resetProductForm();
    products = await apiFetch("/api/products");
    renderAllStorefront();
    await refreshAdminData();
    showToast(`Saved ${saved.sku} live`);
  } catch (err) {
    showToast(err.message);
  }
});

window.deleteAdminProduct = async (id) => {
  try {
    await apiFetch(`/api/admin/products/${encodeURIComponent(id)}`, { method: "DELETE" });
    products = await apiFetch("/api/products");
    renderAllStorefront();
    await refreshAdminData();
    showToast("Product removed");
  } catch (err) {
    showToast(err.message);
  }
};

/* --- TAB 4: PROMO CODES --- */
function renderAdminPromos() {
  const el = document.getElementById("adminPromosList");
  if (adminPromos.length === 0) {
    el.innerHTML = `<div class="bg-charcoal border border-steel rounded-sm p-6 font-mono text-xs text-concrete text-center">No promo codes created yet.</div>`;
    return;
  }
  el.innerHTML = adminPromos
    .map(
      (pr) => `
      <div class="bg-charcoal border border-steel rounded-sm p-3.5 flex flex-wrap items-center justify-between gap-2 font-mono text-xs">
        <div>
          <span class="font-bold text-volt">${esc(pr.code)}</span>
          <span class="text-chrome ml-2">${pr.discountType === "percent" ? `${pr.discountValue}% off` : `$${pr.discountValue} off`}</span>
          <span class="text-concrete ml-2">Min $${pr.minOrderUsd} • Uses ${pr.usesCount}${pr.maxUses ? `/${pr.maxUses}` : ""}</span>
        </div>
        <div class="flex items-center gap-2">
          <span class="px-2 py-0.5 rounded-sm border text-[10px] ${pr.active ? "border-volt/50 text-volt" : "border-steel text-concrete"}">${pr.active ? "ACTIVE" : "PAUSED"}</span>
          <button type="button" onclick="deleteAdminPromo('${esc(pr.code)}')" class="border border-red-900 text-red-400 hover:bg-red-900/40 px-2.5 py-1 rounded-sm text-[10px] uppercase">Del</button>
        </div>
      </div>`
    )
    .join("");
}

document.getElementById("adminPromoForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  const maxRaw = document.getElementById("prMaxUses").value.trim();
  try {
    await apiFetch("/api/admin/promos", {
      method: "POST",
      body: JSON.stringify({
        code: document.getElementById("prCode").value.trim().toUpperCase(),
        discountType: document.getElementById("prType").value,
        discountValue: Number(document.getElementById("prValue").value),
        minOrderUsd: Number(document.getElementById("prMinOrder").value || 0),
        maxUses: maxRaw ? Number(maxRaw) : null,
        active: document.getElementById("prActive").checked,
      }),
    });
    document.getElementById("adminPromoForm").reset();
    document.getElementById("prActive").checked = true;
    await refreshAdminData();
    showToast("Promo code saved");
  } catch (err) {
    showToast(err.message);
  }
});

window.deleteAdminPromo = async (code) => {
  try {
    await apiFetch(`/api/admin/promos/${encodeURIComponent(code)}`, { method: "DELETE" });
    await refreshAdminData();
    showToast(`Deleted ${code}`);
  } catch (err) {
    showToast(err.message);
  }
};

/* --- TAB 5: GOOGLE SHEETS --- */
function populateSheetConfigUI() {
  if (!adminSettings) return;
  document.getElementById("sheetWebhookUrl").value = adminSettings.sheetWebhookUrl || "";
  document.getElementById("sheetAutoSyncToggle").checked = adminSettings.sheetAutoSync !== false;
}

window.saveSheetConfig = async () => {
  if (!adminSettings) return;
  try {
    adminSettings = await apiFetch("/api/admin/settings", {
      method: "PUT",
      body: JSON.stringify({
        ...adminSettings,
        sheetWebhookUrl: document.getElementById("sheetWebhookUrl").value.trim(),
        sheetAutoSync: document.getElementById("sheetAutoSyncToggle").checked,
      }),
    });
    showToast("Google Sheets settings saved");
  } catch (err) {
    showToast(err.message);
  }
};

window.sendTestSheetRow = async () => {
  const url = document.getElementById("sheetWebhookUrl").value.trim();
  try {
    await apiFetch("/api/admin/sheets/test", {
      method: "POST",
      body: JSON.stringify({ webhookUrl: url || null }),
    });
    showToast("Test row synced to Google Sheet!");
  } catch (err) {
    showToast(`Sheet sync failed: ${err.message}`);
  }
};

window.copyAppsScriptCode = () => {
  copyToClipboard(document.getElementById("appsScriptCodeBlock").textContent, "Apps Script code copied");
};

function renderSheetMirror() {
  const body = document.getElementById("sheetMirrorBody");
  if (adminOrders.length === 0) {
    body.innerHTML = `<tr><td colspan="10" class="p-6 text-center text-concrete">No orders yet.</td></tr>`;
    return;
  }
  body.innerHTML = adminOrders
    .map((o, i) => {
      const itemsStr = (o.items || []).map((it) => `${it.qty}x ${it.name} (${it.size})`).join("; ");
      const syncColor =
        o.sheetSyncStatus === "Synced"
          ? "text-volt font-bold"
          : o.sheetSyncStatus === "Failed"
          ? "text-red-400 font-bold"
          : "text-concrete";
      return `
        <tr class="hover:bg-obsidian">
          <td class="p-2.5 border-r border-steel text-center text-concrete">${i + 1}</td>
          <td class="p-2.5 border-r border-steel font-bold text-chrome">${esc(o.orderId)}</td>
          <td class="p-2.5 border-r border-steel text-concrete">${new Date(o.createdAt).toLocaleDateString()}</td>
          <td class="p-2.5 border-r border-steel">${esc(o.customerName)}</td>
          <td class="p-2.5 border-r border-steel text-concrete">${esc(o.phone)}</td>
          <td class="p-2.5 border-r border-steel max-w-[200px] truncate" title="${esc(itemsStr)}">${esc(itemsStr)}</td>
          <td class="p-2.5 border-r border-steel font-bold">${formatPriceFromUSD(o.totalUsd, o.currency)}</td>
          <td class="p-2.5 border-r border-steel text-concrete">${esc(o.paymentMethod)}</td>
          <td class="p-2.5 border-r border-steel">${esc(o.status)}</td>
          <td class="p-2.5 ${syncColor}" title="${esc(o.sheetSyncError || "")}">${esc(o.sheetSyncStatus || "Pending")}</td>
        </tr>`;
    })
    .join("");
}

window.syncAllPendingToSheet = async () => {
  try {
    const res = await apiFetch("/api/admin/sheets/sync-pending", { method: "POST" });
    await refreshAdminData();
    showToast(`Synced ${res.synced} order(s)${res.failed ? `, ${res.failed} failed` : ""}`);
  } catch (err) {
    showToast(err.message);
  }
};

/* --- TAB 6: STOREFRONT CMS --- */
function populateAdminCmsForm() {
  if (!adminSettings) return;
  document.getElementById("cmsAnnouncement").value = adminSettings.announcementText || "";
  document.getElementById("cmsEditionTag").value = adminSettings.editionTag || "";
  document.getElementById("cmsHeroHeadline").value = adminSettings.heroHeadline || "";
  document.getElementById("cmsHeroSubtext").value = adminSettings.heroSubtext || "";
  document.getElementById("cmsPromoCode").value = adminSettings.featuredPromoCode || "REINCLO10";
}

document.getElementById("adminCmsForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  if (!adminSettings) return;
  try {
    adminSettings = await apiFetch("/api/admin/settings", {
      method: "PUT",
      body: JSON.stringify({
        announcementText: document.getElementById("cmsAnnouncement").value.trim(),
        editionTag: document.getElementById("cmsEditionTag").value.trim(),
        heroHeadline: document.getElementById("cmsHeroHeadline").value.trim(),
        heroSubtext: document.getElementById("cmsHeroSubtext").value.trim(),
        featuredPromoCode: document.getElementById("cmsPromoCode").value.trim().toUpperCase(),
        sheetWebhookUrl: adminSettings.sheetWebhookUrl || "",
        sheetAutoSync: adminSettings.sheetAutoSync !== false,
      }),
    });
    const boot = await apiFetch("/api/bootstrap");
    storeSettings = boot.settings;
    applyStoreSettingsUI();
    showToast("Storefront CMS published live");
  } catch (err) {
    showToast(err.message);
  }
});

/* -----------------------------------------------------------------------
   UI LISTENERS, ACCESSIBILITY (ESCAPE / BACKDROP) & TOAST
   ----------------------------------------------------------------------- */
let toastTimer = null;
function showToast(msg) {
  const t = document.getElementById("toast");
  t.textContent = msg;
  t.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.add("hidden"), 3200);
}

window.toggleMobileMenu = (force) => {
  const m = document.getElementById("mobileMenu");
  if (typeof force === "boolean") m.classList.toggle("hidden", !force);
  else m.classList.toggle("hidden");
};

document.getElementById("mobileMenuBtn").addEventListener("click", () => toggleMobileMenu());

document.getElementById("currencySelect").addEventListener("change", (e) => {
  currentCurrency = e.target.value;
  localStorage.setItem(STORAGE_KEYS.CURRENCY, currentCurrency);
  populateShippingZonesSelect();
  renderAllStorefront();
  if (!document.getElementById("checkoutModal").classList.contains("hidden")) updateCheckoutSummary();
  if (!document.getElementById("adminStudioOverlay").classList.contains("hidden")) {
    renderAdminDashboard();
    renderAdminOrders();
    renderAdminProducts();
    renderSheetMirror();
  }
  showToast(`Currency: ${currentCurrency}`);
});

document.querySelectorAll(".cat-tab").forEach((btn) => {
  btn.addEventListener("click", () => setCategoryTab(btn.dataset.category));
});

document.getElementById("searchInput").addEventListener("input", (e) => {
  searchQuery = e.target.value;
  renderCatalog();
});

document.getElementById("sortSelect").addEventListener("change", (e) => {
  activeSort = e.target.value;
  renderCatalog();
});

// Backdrop click closes modals
document.querySelectorAll(".modal-backdrop").forEach((backdrop) => {
  backdrop.addEventListener("click", () => {
    backdrop.classList.add("hidden");
    backdrop.classList.remove("flex");
    if (backdrop.id === "productModal" && window.location.pathname.startsWith("/products/")) {
      window.history.pushState({}, "", "/");
    }
  });
});

// Escape key closes topmost open overlay/modal
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  closeProductModal();
  closeSizeGuide();
  closePolicyModal();
  closeCheckoutModal();
  closeTrackModal();
  closeAccountModal();
  closeAdminGate();
  closeBag();
});

bootstrapApp();
