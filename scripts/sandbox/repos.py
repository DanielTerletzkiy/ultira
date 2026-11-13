"""Git histories and source files of Acme's repositories, built by world.py.

Each `build_<repo>(r, t)` gets a RepoBuild `r` with two actors:
  r.team  writes the shared history in the bare remote, in chronological order, as whoever
          authored it (Sam included) and merges pull requests the way Bitbucket/GitHub do;
  r.local is Sam's clone (made by r.clone()), with his local branches, unpushed commits,
          worktrees and uncommitted changes.
`t` is content.py's time helper. Go sources and Makefiles are written with 4-space indents and
converted to tabs by `tabs()`.
"""

import json
import re


def tabs(text):
    return re.sub(r"(?m)^(    )+", lambda m: "\t" * (len(m.group(0)) // 4), text)


def pkg(obj):
    return json.dumps(obj, indent=2) + "\n"


# =============================================================================================
# web-shop (TypeScript / React, WebStorm, JetBrains project icon)
# =============================================================================================

def web_package(react="18.2.0", axios="1.7.2", playwright=False):
    dev = {"@types/react": "^18.3.12", "@types/react-dom": "^18.3.1", "@vitejs/plugin-react": "^4.3.3",
           "typescript": "^5.6.3", "vite": "^5.4.10", "vitest": "^2.1.4", "@testing-library/react": "^16.0.1"}
    scripts = {"dev": "vite", "build": "tsc -b && vite build", "test": "vitest run", "lint": "eslint src --max-warnings 0"}
    if playwright:
        dev["@playwright/test"] = "^1.48.2"
        scripts["e2e"] = "playwright test"
    return pkg({
        "name": "@acme/web-shop", "private": True, "version": "2026.11.2", "type": "module", "scripts": scripts,
        "dependencies": {"@acme/design-system": "^4.3.0", "axios": f"^{axios}", "react": f"^{react}", "react-dom": f"^{react}", "react-router-dom": "^6.28.0"},
        "devDependencies": dict(sorted(dev.items())),
    })


WEB_FILES = {
    ".gitignore": "node_modules/\ndist/\ncoverage/\nplaywright-report/\ntest-results/\n.env\n.env.local\n.idea/workspace.xml\n.idea/shelf/\n.DS_Store\n",
    ".idea/.gitignore": "# Default ignored files\n/shelf/\n/workspace.xml\n",
    ".idea/icon.svg": '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32"><rect width="32" height="32" rx="7" fill="#ff6b35"/><path d="M9 12h14l-1.2 13H10.2z" fill="#fff"/><path d="M12.5 12a3.5 3.5 0 0 1 7 0" stroke="#fff" stroke-width="2" fill="none"/></svg>\n',
    "README.md": """# Acme Web Shop

The customer-facing shop at acme.dev: catalog, cart and the new step-based checkout (Checkout 2.0).

## Development

    npm ci
    npm run dev        # http://localhost:5173, proxies /api to localhost:8080
    npm test           # unit tests (Vitest)

Feature flags live in `src/lib/flags.ts`; `?ff_checkout_v2=1` turns one on for a single page load.

Tickets are in the SHOP space in Jira. Name branches after the ticket: `SHOP-123-short-description`.
""",
    "index.html": """<!doctype html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>Acme Shop</title>
  </head>
  <body>
    <div id="root"></div>
    <script type="module" src="/src/main.tsx"></script>
  </body>
</html>
""",
    "tsconfig.json": pkg({"compilerOptions": {"target": "ES2022", "lib": ["ES2022", "DOM", "DOM.Iterable"], "module": "ESNext", "moduleResolution": "bundler",
                                              "jsx": "react-jsx", "strict": True, "noEmit": True, "skipLibCheck": True}, "include": ["src", "e2e"]}),
    "vite.config.ts": """import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  server: { proxy: { "/api": "http://localhost:8080" } },
});
""",
    "src/main.tsx": """import React from "react";
import ReactDOM from "react-dom/client";
import { BrowserRouter } from "react-router-dom";
import { App } from "./App";
import { CartProvider } from "./cart/CartContext";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <BrowserRouter>
      <CartProvider>
        <App />
      </CartProvider>
    </BrowserRouter>
  </React.StrictMode>,
);
""",
    "src/App.tsx": """import { Route, Routes } from "react-router-dom";
import { Header } from "./layout/Header";
import { ProductList } from "./catalog/ProductList";

export function App() {
  return (
    <>
      <Header />
      <main>
        <Routes>
          <Route path="/" element={<ProductList category="featured" />} />
          <Route path="/c/:category" element={<ProductList />} />
        </Routes>
      </main>
    </>
  );
}
""",
    "src/layout/Header.tsx": """import { Link } from "react-router-dom";

export function Header() {
  return (
    <header className="site-header">
      <Link to="/" className="logo">acme</Link>
      <nav>
        <Link to="/c/shoes">Shoes</Link>
        <Link to="/c/outdoor">Outdoor</Link>
      </nav>
    </header>
  );
}
""",
    "src/lib/api.ts": """import axios from "axios";

export const api = axios.create({
  baseURL: "/api",
  timeout: 10_000,
  headers: { "X-Client": "web-shop" },
});
""",
    "src/lib/flags.ts": """const defaults = { checkout_v2: false, lazy_images: false } as const;
export type Flag = keyof typeof defaults;

declare global {
  interface Window { __FLAGS__?: Partial<Record<Flag, boolean>> }
}

export function isEnabled(flag: Flag): boolean {
  const override = new URLSearchParams(location.search).get(`ff_${flag}`);
  if (override !== null) return override === "1";
  return window.__FLAGS__?.[flag] ?? defaults[flag];
}
""",
}

PRODUCT_LIST = """import { useEffect, useState } from "react";
import { useParams } from "react-router-dom";
import { api } from "../lib/api";
import { ProductCard, type Product } from "./ProductCard";

export function ProductList({ category }: { category?: string }) {
  const params = useParams();
  const slug = category ?? params.category ?? "featured";
  const [products, setProducts] = useState<Product[]>([]);

  useEffect(() => {
    api.get<Product[]>(`/catalog/${slug}`).then((res) => setProducts(res.data));
  }, [slug]);

  return (
    <section className="product-grid">
      {products.map((p, i) => (
        <ProductCard key={p.id} product={p} index={i} />
      ))}
    </section>
  );
}
"""

PRODUCT_CARD_V1 = """export type Product = { id: string; name: string; price: number; currency: string; image: string };

export function ProductCard({ product }: { product: Product; index: number }) {
  return (
    <article className="product-card">
      <img src={product.image} alt={product.name} width={320} height={320} />
      <h3>{product.name}</h3>
      <p className="price">{product.price.toFixed(2)} {product.currency}</p>
    </article>
  );
}
"""

PRODUCT_CARD_V2 = """import { formatPrice } from "../lib/price";

export type Product = { id: string; name: string; price: number; currency: string; image: string };

export function ProductCard({ product }: { product: Product; index: number }) {
  return (
    <article className="product-card">
      <img src={product.image} alt={product.name} width={320} height={320} />
      <h3>{product.name}</h3>
      <p className="price">{formatPrice(product.price, product.currency)}</p>
    </article>
  );
}
"""

PRODUCT_CARD_LAZY = """import { formatPrice } from "../lib/price";

export type Product = { id: string; name: string; price: number; currency: string; image: string };

/** The first two rows (4 per row on desktop) are above the fold; everything below loads lazily. */
const EAGER = 8;

export function ProductCard({ product, index }: { product: Product; index: number }) {
  return (
    <article className="product-card">
      <img
        src={product.image}
        alt={product.name}
        width={320}
        height={320}
        loading={index < EAGER ? "eager" : "lazy"}
        fetchPriority={index === 0 ? "high" : "auto"}
        decoding="async"
      />
      <h3>{product.name}</h3>
      <p className="price">{formatPrice(product.price, product.currency)}</p>
    </article>
  );
}
"""

CART_CONTEXT = """import { createContext, useContext, useMemo, useReducer, type ReactNode } from "react";

export type CartLine = { productId: string; name: string; quantity: number; price: number; currency: string };
type Action = { type: "add"; line: CartLine } | { type: "remove"; productId: string } | { type: "clear" };

function reducer(lines: CartLine[], action: Action): CartLine[] {
  switch (action.type) {
    case "add": {
      const existing = lines.find((l) => l.productId === action.line.productId);
      if (existing) return lines.map((l) => (l === existing ? { ...l, quantity: l.quantity + action.line.quantity } : l));
      return [...lines, action.line];
    }
    case "remove":
      return lines.filter((l) => l.productId !== action.productId);
    case "clear":
      return [];
  }
}

const CartContext = createContext<{ lines: CartLine[]; dispatch: (a: Action) => void } | null>(null);

export function CartProvider({ children }: { children: ReactNode }) {
  const [lines, dispatch] = useReducer(reducer, []);
  const value = useMemo(() => ({ lines, dispatch }), [lines]);
  return <CartContext.Provider value={value}>{children}</CartContext.Provider>;
}

export function useCart() {
  const cart = useContext(CartContext);
  if (!cart) throw new Error("useCart must be used inside <CartProvider>");
  return cart;
}
"""

CART_BADGE_BUGGY = """import { useMemo, useRef } from "react";
import { useCart } from "./CartContext";

export function CartBadge() {
  const { lines } = useCart();
  const last = useRef(0);
  // Keep the last count while the cart reloads, so the badge doesn't blink.
  const count = useMemo(() => {
    if (lines.length > 0) last.current = lines.reduce((n, l) => n + l.quantity, 0);
    return last.current;
  }, [lines]);
  return count > 0 ? <span className="cart-badge" aria-label={`${count} items in your cart`}>{count}</span> : null;
}
"""

CART_BADGE_FIXED = """import { useMemo } from "react";
import { useCart } from "./CartContext";

export function CartBadge() {
  const { lines } = useCart();
  // Derived from the lines on every change: an empty cart must hide the badge (SHOP-151).
  const count = useMemo(() => lines.reduce((n, l) => n + l.quantity, 0), [lines]);
  return count > 0 ? <span className="cart-badge" aria-label={`${count} items in your cart`}>{count}</span> : null;
}
"""

CART_BADGE_TEST = """import { act, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { CartBadge } from "./CartBadge";
import { CartProvider, useCart } from "./CartContext";

function Harness({ onReady }: { onReady: (cart: ReturnType<typeof useCart>) => void }) {
  onReady(useCart());
  return <CartBadge />;
}

describe("CartBadge", () => {
  it("disappears when the last item is removed", () => {
    let cart!: ReturnType<typeof useCart>;
    render(<CartProvider><Harness onReady={(c) => (cart = c)} /></CartProvider>);
    act(() => cart.dispatch({ type: "add", line: { productId: "p1", name: "Trail shoe", quantity: 1, price: 89.9, currency: "EUR" } }));
    expect(screen.getByText("1")).toBeTruthy();
    act(() => cart.dispatch({ type: "remove", productId: "p1" }));
    expect(screen.queryByText("1")).toBeNull();
  });
});
"""

HEADER_WITH_BADGE = """import { Link } from "react-router-dom";
import { CartBadge } from "../cart/CartBadge";

export function Header() {
  return (
    <header className="site-header">
      <Link to="/" className="logo">acme</Link>
      <nav>
        <Link to="/c/shoes">Shoes</Link>
        <Link to="/c/outdoor">Outdoor</Link>
      </nav>
      <Link to="/cart" className="cart-link" aria-label="Cart">
        <CartBadge />
      </Link>
    </header>
  );
}
"""

PRICE_V1 = """const formatters = new Map<string, Intl.NumberFormat>();

export function formatPrice(amount: number, currency: string, locale = navigator.language): string {
  const key = `${locale}:${currency}`;
  let format = formatters.get(key);
  if (!format) {
    format = new Intl.NumberFormat(locale, { style: "currency", currency });
    formatters.set(key, format);
  }
  return format.format(amount);
}
"""

PRICE_V2 = """const formatters = new Map<string, Intl.NumberFormat>();

export function formatPrice(amount: number, currency: string, locale = navigator.language): string {
  const key = `${locale}:${currency}`;
  let format = formatters.get(key);
  if (!format) {
    format = new Intl.NumberFormat(locale, { style: "currency", currency });
    formatters.set(key, format);
  }
  return format.format(roundForCurrency(amount, currency));
}

/** Cash rounding: Swiss francs are shown in 0.05 steps (Rappen), everything else in cents. */
export function roundForCurrency(amount: number, currency: string): number {
  if (currency === "CHF") return Math.round(amount * 20) / 20;
  return Math.round(amount * 100) / 100;
}
"""

PRICE_TEST_V1 = """import { describe, expect, it } from "vitest";
import { formatPrice } from "./price";

describe("formatPrice", () => {
  it("formats euros for German customers", () => {
    expect(formatPrice(1234.5, "EUR", "de-DE")).toBe("1.234,50\\u00a0€");
  });
});
"""

PRICE_TEST_V2 = PRICE_TEST_V1.replace("import { formatPrice } from", "import { formatPrice, roundForCurrency } from") + """
describe("roundForCurrency", () => {
  it("rounds CHF to 0.05", () => {
    expect(roundForCurrency(12.37, "CHF")).toBe(12.35);
    expect(roundForCurrency(12.38, "CHF")).toBe(12.4);
  });
  it("keeps cents for EUR", () => {
    expect(roundForCurrency(12.37, "EUR")).toBe(12.37);
  });
});
"""

CHECKOUT_PAGE_V1 = """export function CheckoutPage() {
  return (
    <div className="checkout">
      <h1>Checkout</h1>
      <p>Address, payment and summary on one page for now.</p>
    </div>
  );
}
"""

CHECKOUT_PAGE_V2 = """import { useState } from "react";
import { AddressStep } from "./steps/AddressStep";
import { PaymentStep } from "./steps/PaymentStep";
import { SummaryStep } from "./steps/SummaryStep";

const steps = ["address", "payment", "summary"] as const;
type Step = (typeof steps)[number];

export function CheckoutPage() {
  const [step, setStep] = useState<Step>("address");
  const next = () => setStep(steps[Math.min(steps.indexOf(step) + 1, steps.length - 1)]);
  return (
    <div className="checkout">
      <ol className="checkout-steps">
        {steps.map((s) => (
          <li key={s} aria-current={s === step ? "step" : undefined}>{s}</li>
        ))}
      </ol>
      {step === "address" && <AddressStep onDone={next} />}
      {step === "payment" && <PaymentStep onDone={next} />}
      {step === "summary" && <SummaryStep />}
    </div>
  );
}
"""

ADDRESS_STEP = """export function AddressStep({ onDone }: { onDone: () => void }) {
  return (
    <form className="address-step" onSubmit={(e) => { e.preventDefault(); onDone(); }}>
      <label>Email <input name="email" type="email" required /></label>
      <label>Full name <input name="name" required /></label>
      <label>Street and number <input name="street" required /></label>
      <label>Postcode <input name="postcode" required /></label>
      <label>City <input name="city" required /></label>
      <button type="submit">Continue to payment</button>
    </form>
  );
}
"""

PAYMENT_STEP = """export function PaymentStep({ onDone }: { onDone: () => void }) {
  return (
    <section className="payment-step">
      <div className="payment-frame">
        <iframe title="Card number" src="/payments/card-frame.html" />
      </div>
      <button onClick={onDone}>Review order</button>
    </section>
  );
}
"""

SUMMARY_STEP_V1 = """import { useCart } from "../../cart/CartContext";
import { formatPrice } from "../../lib/price";

export function SummaryStep() {
  const { lines } = useCart();
  const subtotal = lines.reduce((sum, l) => sum + l.price * l.quantity, 0);
  const currency = lines[0]?.currency ?? "EUR";
  return (
    <section className="summary-step">
      <ul>
        {lines.map((l) => (
          <li key={l.productId}>{l.quantity} × {l.name}</li>
        ))}
      </ul>
      <p className="subtotal">Subtotal {formatPrice(subtotal, currency)}</p>
      <button className="pay">Pay now</button>
    </section>
  );
}
"""

SUMMARY_STEP_COUPON = """import { useCart } from "../../cart/CartContext";
import { formatPrice } from "../../lib/price";
import { CouponField } from "../CouponField";
import { useCouponCode } from "../useCoupon";

export function SummaryStep({ cartId = "current" }: { cartId?: string }) {
  const { lines } = useCart();
  const { coupon } = useCouponCode(cartId);
  const subtotal = lines.reduce((sum, l) => sum + l.price * l.quantity, 0);
  const currency = lines[0]?.currency ?? "EUR";
  const discount = coupon ? Math.min(coupon.discount, subtotal) : 0;
  return (
    <section className="summary-step">
      <ul>
        {lines.map((l) => (
          <li key={l.productId}>{l.quantity} × {l.name}</li>
        ))}
      </ul>
      <CouponField cartId={cartId} />
      <p className="subtotal">Subtotal {formatPrice(subtotal, currency)}</p>
      {discount > 0 && <p className="discount">Discount ({coupon!.code}) −{formatPrice(discount, currency)}</p>}
      <p className="total">Total {formatPrice(subtotal - discount, currency)}</p>
      <button className="pay">Pay now</button>
    </section>
  );
}
"""

USE_COUPON_V1 = """import { useCallback, useState } from "react";
import { api } from "../lib/api";

export type CouponError = "COUPON_EXPIRED" | "COUPON_USED" | "COUPON_UNKNOWN";
export type Coupon = { code: string; discount: number; currency: string };

export function useCoupon(cartId: string) {
  const [coupon, setCoupon] = useState<Coupon | null>(null);
  const [error, setError] = useState<CouponError | null>(null);

  const apply = useCallback(
    async (raw: string) => {
      const code = raw.trim().toUpperCase();
      setError(null);
      try {
        const { data } = await api.post<Coupon>("/coupons/validate", { code, cartId });
        setCoupon(data);
      } catch (err: any) {
        setCoupon(null);
        setError(err.response?.data?.code ?? "COUPON_UNKNOWN");
      }
    },
    [cartId],
  );

  return { coupon, error, apply, clear: () => setCoupon(null) };
}
"""

USE_COUPON_V2 = USE_COUPON_V1.replace("export function useCoupon(", "export function useCouponCode(")

# Sam's uncommitted fix for Maria's edge case (the requires_action agent is working on it).
USE_COUPON_WIP = """import { useCallback, useEffect, useState } from "react";
import { api } from "../lib/api";

export type CouponError = "COUPON_EXPIRED" | "COUPON_USED" | "COUPON_UNKNOWN";
export type Coupon = { code: string; discount: number; currency: string };

export function useCouponCode(cartId: string, lineCount: number) {
  const [coupon, setCoupon] = useState<Coupon | null>(null);
  const [error, setError] = useState<CouponError | null>(null);

  // Removing the last item must drop the discount (SHOP-142, found by Maria on staging).
  useEffect(() => {
    if (lineCount === 0) setCoupon(null);
  }, [lineCount]);

  const apply = useCallback(
    async (raw: string) => {
      const code = raw.trim().toUpperCase();
      setError(null);
      try {
        const { data } = await api.post<Coupon>("/coupons/validate", { code, cartId });
        setCoupon(data);
      } catch (err: any) {
        setCoupon(null);
        setError(err.response?.data?.code ?? "COUPON_UNKNOWN");
      }
    },
    [cartId],
  );

  return { coupon, error, apply, clear: () => setCoupon(null) };
}
"""

COUPON_FIELD_V1 = """import { useState } from "react";
import { useCoupon } from "./useCoupon";

export function CouponField({ cartId }: { cartId: string }) {
  const [value, setValue] = useState("");
  const { coupon, apply } = useCoupon(cartId);
  return (
    <form className="coupon-field" onSubmit={(e) => { e.preventDefault(); apply(value); }}>
      <label htmlFor="coupon">Coupon code</label>
      <input id="coupon" value={value} onChange={(e) => setValue(e.target.value)} autoComplete="off" />
      <button type="submit" disabled={!value.trim()}>Apply</button>
      {coupon && <p className="success">{coupon.code} applied</p>}
    </form>
  );
}
"""

COUPON_FIELD_V2 = """import { useState } from "react";
import { useCouponCode, type CouponError } from "./useCoupon";

const messages: Record<CouponError, string> = {
  COUPON_EXPIRED: "This code has expired.",
  COUPON_USED: "This code has already been used.",
  COUPON_UNKNOWN: "We don't know this code. Check it for typos?",
};

export function CouponField({ cartId }: { cartId: string }) {
  const [value, setValue] = useState("");
  const { coupon, error, apply } = useCouponCode(cartId);
  return (
    <form className="coupon-field" onSubmit={(e) => { e.preventDefault(); apply(value); }}>
      <label htmlFor="coupon">Coupon code</label>
      <input id="coupon" value={value} onChange={(e) => setValue(e.target.value)} autoComplete="off" />
      <button type="submit" disabled={!value.trim()}>Apply</button>
      {error && <p className="error">{messages[error]}</p>}
      {coupon && <p className="success">{coupon.code} applied</p>}
    </form>
  );
}
"""

COUPON_FIELD_WIP = """import { useState } from "react";
import { useCart } from "../cart/CartContext";
import { useCouponCode, type CouponError } from "./useCoupon";

const messages: Record<CouponError, string> = {
  COUPON_EXPIRED: "This code has expired.",
  COUPON_USED: "This code has already been used.",
  COUPON_UNKNOWN: "We don't know this code. Check it for typos?",
};

export function CouponField({ cartId }: { cartId: string }) {
  const [value, setValue] = useState("");
  const { lines } = useCart();
  const { coupon, error, apply } = useCouponCode(cartId, lines.length);
  return (
    <form className="coupon-field" onSubmit={(e) => { e.preventDefault(); apply(value); }}>
      <label htmlFor="coupon">Coupon code</label>
      <input id="coupon" value={value} onChange={(e) => setValue(e.target.value)} autoComplete="off" />
      <button type="submit" disabled={!value.trim()}>Apply</button>
      {error && <p className="error" role="alert">{messages[error]}</p>}
      {coupon && <p className="success">{coupon.code} applied</p>}
    </form>
  );
}
"""

COUPON_FIELD_TEST_WIP = """import { describe, expect, it } from "vitest";

// TODO(SHOP-142): render CouponField inside CartProvider, apply a code, remove the last line,
// and check the discount line disappears.
describe("CouponField", () => {
  it.todo("drops the discount when the cart becomes empty");
});
"""

SERVER_COUPONS = """// Edge function behind /api/coupons/validate, deployed with the shop.
import { promotions } from "./promotions";

export type CouponResult =
  | { ok: true; code: string; discount: number; currency: string }
  | { ok: false; code: "COUPON_EXPIRED" | "COUPON_USED" | "COUPON_UNKNOWN" };

const cache = new Map<string, { at: number; result: CouponResult }>();
const TTL_MS = 60_000;

export async function validateCoupon(code: string, cartId: string): Promise<CouponResult> {
  const normalised = code.trim().toUpperCase();
  const key = `${cartId}:${normalised}`;
  const hit = cache.get(key);
  if (hit && Date.now() - hit.at < TTL_MS) return hit.result;

  const promo = await promotions.lookup(normalised, cartId);
  const result: CouponResult = !promo
    ? { ok: false, code: "COUPON_UNKNOWN" }
    : promo.expired
      ? { ok: false, code: "COUPON_EXPIRED" }
      : promo.used
        ? { ok: false, code: "COUPON_USED" }
        : { ok: true, code: normalised, discount: promo.discount, currency: promo.currency };
  cache.set(key, { at: Date.now(), result });
  return result;
}
"""

SERVER_PROMOTIONS = """export type Promotion = { discount: number; currency: string; expired: boolean; used: boolean };

const BASE = process.env.PROMOTIONS_URL ?? "http://promotions.internal:8080";

export const promotions = {
  async lookup(code: string, cartId: string): Promise<Promotion | null> {
    const res = await fetch(`${BASE}/v1/promotions/${encodeURIComponent(code)}?cart=${cartId}`);
    if (res.status === 404) return null;
    if (!res.ok) throw new Error(`promotions answered ${res.status}`);
    return res.json();
  },
};
"""

DELIVERY_ESTIMATE_V1 = """import { useEffect, useState } from "react";
import { api } from "../lib/api";

type Sla = { warehouse: string; days: number; cutoff: string };

export function DeliveryEstimate({ productId }: { productId: string }) {
  const [sla, setSla] = useState<Sla | null>(null);
  useEffect(() => {
    api.get<Sla>(`/logistics/sla/${productId}`).then((res) => setSla(res.data));
  }, [productId]);
  if (!sla) return null;
  return <p className="delivery-estimate">Delivered by {formatEstimate(sla, new Date())}</p>;
}

export function formatEstimate(sla: Sla, now: Date): string {
  const date = new Date(now);
  date.setDate(date.getDate() + sla.days);
  return date.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
}
"""

DELIVERY_ESTIMATE_V2 = """import { useEffect, useState } from "react";
import { api } from "../lib/api";

type Sla = { warehouse: string; days: number; cutoff: string; madeToOrder: boolean };

export function DeliveryEstimate({ productId }: { productId: string }) {
  const [sla, setSla] = useState<Sla | null>(null);
  useEffect(() => {
    api.get<Sla>(`/logistics/sla/${productId}`).then((res) => setSla(res.data));
  }, [productId]);
  if (!sla || sla.madeToOrder) return null;
  return <p className="delivery-estimate">Delivered {formatEstimate(sla, new Date())}</p>;
}

/** Orders after the warehouse cut-off ship the next working day. */
export function formatEstimate(sla: Sla, now: Date): string {
  const [h, m] = sla.cutoff.split(":").map(Number);
  const date = new Date(now);
  const afterCutoff = now.getHours() * 60 + now.getMinutes() >= h * 60 + m;
  let days = sla.days + (afterCutoff ? 1 : 0);
  while (days > 0) {
    date.setDate(date.getDate() + 1);
    if (date.getDay() !== 0 && date.getDay() !== 6) days--;
  }
  const tomorrow = new Date(now);
  tomorrow.setDate(tomorrow.getDate() + 1);
  if (date.toDateString() === tomorrow.toDateString()) return "tomorrow";
  return "by " + date.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
}
"""

GUEST_CHECKOUT_SPEC = """import { expect, test } from "@playwright/test";

test("a guest can buy one product", async ({ page }) => {
  await page.goto("/c/shoes?ff_checkout_v2=1");
  await page.getByRole("article").first().getByRole("button", { name: "Add to cart" }).click();
  await page.getByRole("link", { name: "Cart" }).click();
  await page.getByRole("button", { name: "Checkout as guest" }).click();

  await page.getByLabel("Email").fill("smoke@acme.dev");
  await page.getByLabel("Full name").fill("Smoke Test");
  await page.getByLabel("Street and number").fill("Teststraße 1");
  await page.getByLabel("Postcode").fill("10115");
  await page.getByLabel("City").fill("Berlin");
  await page.getByRole("button", { name: "Continue to payment" }).click();

  await page.frameLocator("iframe[title='Card number']").getByRole("textbox").fill("4111 1111 1111 1111");
  await page.getByRole("button", { name: "Review order" }).click();
  await page.getByRole("button", { name: "Pay now" }).click();
  await expect(page.getByRole("heading", { name: "Thank you for your order" })).toBeVisible();
});
"""

PLAYWRIGHT_CONFIG = """import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "e2e",
  retries: process.env.CI ? 1 : 0,
  use: { baseURL: process.env.BASE_URL ?? "http://localhost:5173", trace: "on-first-retry" },
});
"""

PIPELINES_WEB = """image: node:20

definitions:
  caches:
    npm: ~/.npm

pipelines:
  pull-requests:
    '**':
      - parallel:
          - step:
              name: build
              caches: [npm]
              script: [npm ci, npm run build, npm test]
          - step:
              name: lint
              caches: [npm]
              script: [npm ci, npm run lint]
"""

PIPELINES_WEB_E2E = PIPELINES_WEB + """          - step:
              name: e2e
              caches: [npm]
              script: [npm ci, npx playwright install --with-deps chromium, npm run e2e]
"""

WISHLIST_PAGE = """import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { ProductCard, type Product } from "../catalog/ProductCard";

export function WishlistPage() {
  const [items, setItems] = useState<Product[]>([]);
  useEffect(() => {
    api.get<Product[]>("/wishlist").then((res) => setItems(res.data));
  }, []);
  return (
    <section className="wishlist">
      <h1>Your wishlist</h1>
      <div className="product-grid">
        {items.map((p, i) => <ProductCard key={p.id} product={p} index={i} />)}
      </div>
    </section>
  );
}
"""

SHARE_WISHLIST = """import { useState } from "react";
import { api } from "../lib/api";

export function ShareWishlist() {
  const [link, setLink] = useState<string | null>(null);
  async function share() {
    const { data } = await api.post<{ token: string }>("/wishlist/share");
    const url = `${location.origin}/wishlist/shared/${data.token}`;
    await navigator.clipboard.writeText(url);
    setLink(url);
  }
  return (
    <div className="share-wishlist">
      <button onClick={share}>Share wishlist</button>
      {link && <p role="status">Link copied. It stays valid for 30 days.</p>}
    </div>
  );
}
"""

SHARED_WISHLIST = """import { useEffect, useState } from "react";
import { useParams } from "react-router-dom";
import { api } from "../lib/api";
import { ProductCard, type Product } from "../catalog/ProductCard";

/** Read-only view of someone else's wishlist. */
export function SharedWishlist() {
  const { token } = useParams();
  const [items, setItems] = useState<Product[] | null>(null);
  useEffect(() => {
    api.get<Product[]>(`/wishlist/shared/${token}`).then((res) => setItems(res.data), () => setItems([]));
  }, [token]);
  if (items === null) return <p>Loading…</p>;
  return (
    <section className="wishlist shared">
      <h1>A wishlist shared with you</h1>
      <div className="product-grid">{items.map((p, i) => <ProductCard key={p.id} product={p} index={i} />)}</div>
    </section>
  );
}
"""

FOOTER = """export function Footer() {
  return (
    <footer className="site-footer">
      <a href="/legal/imprint">Imprint</a>
      <a href="/legal/privacy">Privacy</a>
      <a href="/legal/terms">Terms</a>
      <a href="/legal/withdrawal">Right of withdrawal</a>
    </footer>
  );
}
"""

RSC_PDP = """// Experiment: render the product page with React Server Components.
// Needs a server runtime we don't have in production yet; see SHOP-120 notes.
import { getProduct } from "./data";

export default async function ProductPage({ id }: { id: string }) {
  const product = await getProduct(id);
  return (
    <article className="pdp">
      <h1>{product.name}</h1>
      <img src={product.image} alt={product.name} />
    </article>
  );
}
"""

INTERSECTION_FALLBACK = """/** Lazy-loads carousel images in browsers where `loading="lazy"` doesn't apply (inside overflow containers). */
export function observeLazyImages(root: HTMLElement) {
  if (!("IntersectionObserver" in window)) return () => {};
  const observer = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const img = entry.target as HTMLImageElement;
        img.src = img.dataset.src ?? img.src;
        observer.unobserve(img);
      }
    },
    { root, rootMargin: "200px" },
  );
  root.querySelectorAll<HTMLImageElement>("img[data-src]").forEach((img) => observer.observe(img));
  return () => observer.disconnect();
}
"""


def build_web_shop(r, t):
    T = r.team
    T.commit("alex", t(95, "10:12"), "Initial commit: Vite + React + TypeScript", files={
        **WEB_FILES, "package.json": web_package(), "bitbucket-pipelines.yml": PIPELINES_WEB})
    T.commit("maria", t(88, "15:40"), "Product listing and product cards", files={
        "src/catalog/ProductList.tsx": PRODUCT_LIST, "src/catalog/ProductCard.tsx": PRODUCT_CARD_V1})
    T.commit("alex", t(80, "11:05"), "Cart context and header badge", files={
        "src/cart/CartContext.tsx": CART_CONTEXT, "src/cart/CartBadge.tsx": CART_BADGE_BUGGY, "src/layout/Header.tsx": HEADER_WITH_BADGE})
    T.commit("sam", t(71, "14:30"), "Price formatting helpers with Intl.NumberFormat", files={
        "src/lib/price.ts": PRICE_V1, "src/lib/price.test.ts": PRICE_TEST_V1, "src/catalog/ProductCard.tsx": PRODUCT_CARD_V2})
    T.commit("maria", t(60, "16:20"), "Checkout page skeleton", files={"src/checkout/CheckoutPage.tsx": CHECKOUT_PAGE_V1})
    T.commit("alex", t(45, "10:50"), "SHOP-120 Split checkout into address, payment and summary steps", files={
        "src/checkout/CheckoutPage.tsx": CHECKOUT_PAGE_V2, "src/checkout/steps/AddressStep.tsx": ADDRESS_STEP,
        "src/checkout/steps/PaymentStep.tsx": PAYMENT_STEP, "src/checkout/steps/SummaryStep.tsx": SUMMARY_STEP_V1})
    T.commit("bot", t(30, "06:04"), "chore(deps): update react to 18.3.1", files={"package.json": web_package(react="18.3.1")})
    T.commit("alex", t(22, "16:30"), "Wishlist page", files={"src/wishlist/WishlistPage.tsx": WISHLIST_PAGE})
    T.push("main")

    T.branch("experiment/rsc-pdp")
    T.commit("alex", t(15, "11:00"), "Experiment: render the product page with React Server Components", files={"src/pdp/ProductPage.server.tsx": RSC_PDP})
    T.push("experiment/rsc-pdp")
    T.switch("main")

    T.branch("SHOP-133-chf-rounding")
    T.commit("sam", t(14, "15:10"), "SHOP-133 Round CHF to 0.05 steps", files={"src/lib/price.ts": PRICE_V2})
    T.commit("sam", t(13, "15:30"), "SHOP-133 Add tests for Rappen rounding", files={"src/lib/price.test.ts": PRICE_TEST_V2})
    T.push("SHOP-133-chf-rounding")
    T.switch("main")
    T.commit("maria", t(12, "14:00"), "Footer with links to the new legal pages", files={"src/layout/Footer.tsx": FOOTER})
    T.push("main")
    T.merge_pr(79)

    T.branch("SHOP-149-delivery-estimate")
    T.commit("sam", t(8, "10:40"), "SHOP-149 Delivery estimate on the product page", files={"src/pdp/DeliveryEstimate.tsx": DELIVERY_ESTIMATE_V1})
    T.commit("sam", t(6, "15:15"), "SHOP-149 Respect the warehouse cut-off time", files={"src/pdp/DeliveryEstimate.tsx": DELIVERY_ESTIMATE_V2.replace('  if (date.toDateString() === tomorrow.toDateString()) return "tomorrow";\n', "")})
    T.commit("sam", t(5, "12:55"), "SHOP-149 Hide the estimate for made-to-order products, say tomorrow", files={"src/pdp/DeliveryEstimate.tsx": DELIVERY_ESTIMATE_V2})
    T.push("SHOP-149-delivery-estimate")
    T.switch("main")

    T.branch("SHOP-142-coupon-codes")
    T.commit("sam", t(7, "11:20"), "SHOP-142 Coupon field in the order summary step", files={
        "src/checkout/CouponField.tsx": COUPON_FIELD_V1, "src/checkout/useCoupon.ts": USE_COUPON_V1,
        "src/checkout/steps/SummaryStep.tsx": SUMMARY_STEP_V1.replace('import { formatPrice } from "../../lib/price";\n', 'import { formatPrice } from "../../lib/price";\nimport { CouponField } from "../CouponField";\n').replace(
            "export function SummaryStep() {", 'export function SummaryStep({ cartId = "current" }: { cartId?: string }) {').replace(
            "      <p className=\"subtotal\">", "      <CouponField cartId={cartId} />\n      <p className=\"subtotal\">")})
    T.commit("sam", t(6, "16:45"), "SHOP-143 Validate coupon codes server-side", files={"src/server/coupons.ts": SERVER_COUPONS, "src/server/promotions.ts": SERVER_PROMOTIONS})
    T.commit("sam", t(4, "14:10"), "SHOP-142 Apply the discount to the order total", files={"src/checkout/steps/SummaryStep.tsx": SUMMARY_STEP_COUPON.replace("useCouponCode", "useCoupon")})
    T.commit("sam", t(3, "17:55"), "SHOP-142 Error messages for expired and used codes", files={"src/checkout/CouponField.tsx": COUPON_FIELD_V2.replace("useCouponCode", "useCoupon")})
    T.push("SHOP-142-coupon-codes")
    T.commit("sam", t(2, "11:05"), "SHOP-142 Rename useCoupon to useCouponCode", files={
        "src/checkout/useCoupon.ts": USE_COUPON_V2, "src/checkout/CouponField.tsx": COUPON_FIELD_V2, "src/checkout/steps/SummaryStep.tsx": SUMMARY_STEP_COUPON})
    T.push("SHOP-142-coupon-codes")
    T.switch("main")

    T.branch("SHOP-146-playwright-guest")
    T.commit("maria", t(5, "10:30"), "SHOP-146 Playwright smoke test for guest checkout", files={
        "e2e/guest-checkout.spec.ts": GUEST_CHECKOUT_SPEC, "playwright.config.ts": PLAYWRIGHT_CONFIG, "package.json": web_package(react="18.3.1", playwright=True)})
    T.commit("maria", t(4, "15:20"), "SHOP-146 Run the smoke test in the PR pipeline", files={"bitbucket-pipelines.yml": PIPELINES_WEB_E2E})
    T.push("SHOP-146-playwright-guest")
    T.switch("main")

    T.branch("feature/SHOP-137-share-wishlist")
    T.commit("alex", t(5, "09:50"), "SHOP-137 Share button and token endpoint", files={"src/wishlist/ShareWishlist.tsx": SHARE_WISHLIST})
    T.commit("alex", t(3, "13:40"), "SHOP-137 Read-only shared wishlist route", files={"src/wishlist/SharedWishlist.tsx": SHARED_WISHLIST})
    T.commit("alex", t(1, "10:55"), "SHOP-137 Toast when the link is copied", files={"src/wishlist/ShareWishlist.tsx": SHARE_WISHLIST.replace('<p role="status">', '<p role="status" className="toast">')})
    T.push("feature/SHOP-137-share-wishlist")
    T.switch("main")

    T.branch("deps/axios-1.7.9")
    # A lockfile long enough to be folded on the PR page, and a binary file (git sees the NULs).
    lock = "".join(f'    "node_modules/pkg-{n:03}": {{\n      "version": "1.{n % 9}.{n % 7}",\n      "integrity": "sha512-{n:064x}"\n    }},\n' for n in range(220))
    T.commit("bot", t(2, "06:00"), "chore(deps): bump axios from 1.7.2 to 1.7.9", files={
        "package.json": web_package(react="18.3.1", axios="1.7.9"),
        "package-lock.json": '{\n  "name": "web-shop",\n  "lockfileVersion": 3,\n  "packages": {\n' + lock + '    "": {}\n  }\n}\n',
        "public/axios-badge.png": "\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x10\x00\x00\x00\x10\x08\x06\x00\x00\x00",
    })
    T.push("deps/axios-1.7.9")
    T.switch("main")
    r.mark("main-before-86", T.tip("main"))

    T.merge_pr(86)
    T.merge_pr(85)

    T.branch("SHOP-160-lazy-images")
    T.commit("maria", t(1, "16:20"), "SHOP-160 Lazy-load images below the first two rows", files={"src/catalog/ProductCard.tsx": PRODUCT_CARD_LAZY})
    T.commit("maria", t(hours=3, minutes=10), "SHOP-160 IntersectionObserver fallback for the carousel", files={"src/catalog/lazy.ts": INTERSECTION_FALLBACK})
    T.push("SHOP-160-lazy-images")
    T.switch("main")

    # Sam's clone
    L = r.clone()
    L.gone("SHOP-133-chf-rounding")
    L.gone("SHOP-149-delivery-estimate")
    L.local_branch("SHOP-151-cart-badge-count", r.marks["main-before-86"])
    wt151 = L.worktree("web-shop.worktrees/SHOP-151-cart-badge-count", "SHOP-151-cart-badge-count")
    wt151.commit("sam", t(2, "09:30"), "SHOP-151 Recompute the badge count from the cart lines", files={"src/cart/CartBadge.tsx": CART_BADGE_FIXED})
    wt151.commit("sam", t(hours=20), "SHOP-151 Test removing the last item", files={"src/cart/CartBadge.test.tsx": CART_BADGE_TEST})
    L.worktree("web-shop.worktrees/SHOP-149-delivery-estimate", "SHOP-149-delivery-estimate")
    L.track("SHOP-142-coupon-codes")
    L.switch("SHOP-142-coupon-codes")
    # Uncommitted: the fix for Maria's edge case (the waiting agent made it).
    L.write({"src/checkout/useCoupon.ts": USE_COUPON_WIP, "src/checkout/CouponField.tsx": COUPON_FIELD_WIP,
             "src/checkout/CouponField.test.tsx": COUPON_FIELD_TEST_WIP})
    r.last_used(t(hours=1))


# =============================================================================================
# payments-api (Go, GoLand, Claude Code worktree, prunable worktree, main behind)
# =============================================================================================

GO_MOD = tabs("""module bitbucket.org/acme/payments-api

go {go}

require (
    github.com/go-chi/chi/v5 v5.1.0
    github.com/jackc/pgx/v5 v5.7.1
    github.com/prometheus/client_golang v1.20.5{extra}
)
""")

GO_SUM = """github.com/go-chi/chi/v5 v5.1.0 h1:acVI1TYaD+hhedDJ3r54HyA6sExp3HfXq7QWEEY/xMw=
github.com/go-chi/chi/v5 v5.1.0/go.mod h1:DslCQbL2OYiznFReuXYUmQ2hGd1aDpCnlMNITLSKoi8=
github.com/jackc/pgx/v5 v5.7.1 h1:x7SYsPBYDkHDksogeSmZZ5xzThcTgRz++I5E+ePFUcs=
github.com/jackc/pgx/v5 v5.7.1/go.mod h1:e7O26IywZZ+naJtWWos6i6fvWK+29etgITqrqHLfoZA=
github.com/prometheus/client_golang v1.20.5 h1:cxppBPuYhUnsO6yo/aoRol4L7q7UFfdm+bR9r+8l63Y=
github.com/prometheus/client_golang v1.20.5/go.mod h1:PIEt8X02hGcP8JWbeHyeZ53Y/jReSnHgO035n//V5WE=
"""

GO_MAIN = tabs("""package main

import (
    "context"
    "log/slog"
    "net/http"
    "os"
    "os/signal"
    "time"

    "bitbucket.org/acme/payments-api/internal/httpapi"
)

func main() {
    logger := slog.New(slog.NewJSONHandler(os.Stdout, nil))
    srv := &http.Server{
        Addr:              ":8080",
        Handler:           httpapi.NewRouter(logger),
        ReadHeaderTimeout: 5 * time.Second,
    }
    go func() {
        if err := srv.ListenAndServe(); err != nil && err != http.ErrServerClosed {
            logger.Error("server stopped", "err", err)
            os.Exit(1)
        }
    }()

    ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
    defer stop()
    <-ctx.Done()
    shutdown, cancel := context.WithTimeout(context.Background(), 10*time.Second)
    defer cancel()
    _ = srv.Shutdown(shutdown)
}
""")

GO_ROUTER = tabs("""package httpapi

import (
    "log/slog"
    "net/http"

    "github.com/go-chi/chi/v5"
    "github.com/go-chi/chi/v5/middleware"
)

func NewRouter(logger *slog.Logger) http.Handler {
    r := chi.NewRouter()
    r.Use(middleware.RequestID, middleware.Recoverer)
    r.Route("/v1", func(r chi.Router) {
        r.Post("/payments/{id}/captures", notImplemented)
        r.Post("/payments/{id}/refunds", notImplemented)
        r.Get("/payouts/{date}", notImplemented)
    })
    return r
}

func notImplemented(w http.ResponseWriter, _ *http.Request) {
    http.Error(w, "not implemented", http.StatusNotImplemented)
}
""")

GO_HEALTH = tabs("""package httpapi

import (
    "context"
    "net/http"
    "time"
)

// Pinger is satisfied by *pgxpool.Pool.
type Pinger interface {
    Ping(ctx context.Context) error
}

func Health(w http.ResponseWriter, _ *http.Request) {
    w.WriteHeader(http.StatusOK)
}

func Ready(db Pinger) http.HandlerFunc {
    return func(w http.ResponseWriter, r *http.Request) {
        ctx, cancel := context.WithTimeout(r.Context(), 2*time.Second)
        defer cancel()
        if err := db.Ping(ctx); err != nil {
            http.Error(w, "database unavailable", http.StatusServiceUnavailable)
            return
        }
        w.WriteHeader(http.StatusOK)
    }
}
""")

GO_REFUND = tabs("""package refunds

import (
    "context"
    "errors"
)

var ErrAmountExceedsCapture = errors.New("refund amount exceeds the captured amount")

type Refund struct {
    ID             string
    PaymentID      string
    Amount         int64 // minor units
    Currency       string
    IdempotencyKey string
}

type Store interface {
    Captured(ctx context.Context, paymentID string) (int64, error)
    Refunded(ctx context.Context, paymentID string) (int64, error)
    Insert(ctx context.Context, r Refund) (Refund, error)
}

type Service struct{ store Store }

func NewService(store Store) *Service { return &Service{store: store} }

func (s *Service) Create(ctx context.Context, r Refund) (Refund, error) {
    captured, err := s.store.Captured(ctx, r.PaymentID)
    if err != nil {
        return Refund{}, err
    }
    refunded, err := s.store.Refunded(ctx, r.PaymentID)
    if err != nil {
        return Refund{}, err
    }
    if refunded+r.Amount > captured {
        return Refund{}, ErrAmountExceedsCapture
    }
    return s.store.Insert(ctx, r)
}
""")

GO_REFUND_TEST = tabs("""package refunds

import (
    "context"
    "errors"
    "testing"
)

type memStore struct{ captured, refunded int64 }

func (m *memStore) Captured(context.Context, string) (int64, error) { return m.captured, nil }
func (m *memStore) Refunded(context.Context, string) (int64, error) { return m.refunded, nil }
func (m *memStore) Insert(_ context.Context, r Refund) (Refund, error) {
    m.refunded += r.Amount
    r.ID = "re_test"
    return r, nil
}

func TestRefundCannotExceedCapture(t *testing.T) {
    s := NewService(&memStore{captured: 1000, refunded: 800})
    _, err := s.Create(context.Background(), Refund{PaymentID: "pay_1", Amount: 300, Currency: "EUR"})
    if !errors.Is(err, ErrAmountExceedsCapture) {
        t.Fatalf("got %v, want ErrAmountExceedsCapture", err)
    }
}
""")

GO_IDEMPOTENCY = tabs("""package refunds

import "context"

// KeyedStore finds a refund by its idempotency key (unique per payment, see migration 0042).
type KeyedStore interface {
    Store
    ByIdempotencyKey(ctx context.Context, paymentID, key string) (Refund, bool, error)
}

// CreateIdempotent returns the refund made earlier with the same key instead of refunding again.
func (s *Service) CreateIdempotent(ctx context.Context, store KeyedStore, r Refund) (Refund, error) {
    if r.IdempotencyKey != "" {
        existing, found, err := store.ByIdempotencyKey(ctx, r.PaymentID, r.IdempotencyKey)
        if err != nil {
            return Refund{}, err
        }
        if found {
            return existing, nil
        }
    }
    return s.Create(ctx, r)
}
""")

MIGRATION_0042 = """-- PAY-318: one refund per payment and idempotency key.
CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS refunds_payment_idempotency_key
    ON refunds (payment_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
"""

GO_DISPATCHER = tabs("""package webhooks

import (
    "bytes"
    "context"
    "fmt"
    "net/http"
    "time"
)

type Event struct {
    ID       string
    Merchant string
    Type     string
    Payload  []byte
}

type Dispatcher struct {
    client *http.Client
    signer *Signer
}

func NewDispatcher(signer *Signer) *Dispatcher {
    return &Dispatcher{client: &http.Client{Timeout: 10 * time.Second}, signer: signer}
}

// Deliver posts the event once. A non-2xx answer is an error.
func (d *Dispatcher) Deliver(ctx context.Context, endpoint string, e Event) error {
    req, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(e.Payload))
    if err != nil {
        return err
    }
    req.Header.Set("Content-Type", "application/json")
    req.Header.Set("Acme-Event-Id", e.ID)
    req.Header.Set("Acme-Signature", d.signer.Sign(e.Payload))
    res, err := d.client.Do(req)
    if err != nil {
        return err
    }
    defer res.Body.Close()
    if res.StatusCode/100 != 2 {
        return fmt.Errorf("endpoint answered %d", res.StatusCode)
    }
    return nil
}
""")

GO_SIGNER = tabs("""package webhooks

import (
    "crypto/hmac"
    "crypto/sha256"
    "encoding/hex"
    "strconv"
    "time"
)

type Signer struct {
    secret []byte
    now    func() time.Time
}

func NewSigner(secret string) *Signer { return &Signer{secret: []byte(secret), now: time.Now} }

// Sign returns "t=<unix>,v1=<hex hmac>" over "<unix>.<payload>".
func (s *Signer) Sign(payload []byte) string {
    ts := strconv.FormatInt(s.now().Unix(), 10)
    mac := hmac.New(sha256.New, s.secret)
    mac.Write([]byte(ts + "."))
    mac.Write(payload)
    return "t=" + ts + ",v1=" + hex.EncodeToString(mac.Sum(nil))
}
""")

GO_RETRY_V1 = tabs("""package webhooks

import (
    "context"
    "time"
)

// Attempt is a failed delivery waiting for its next try.
type Attempt struct {
    EventID   string
    Endpoint  string
    Failures  int
    FirstFail time.Time
    NextAfter time.Time
}

// Queue persists attempts (Postgres table webhook_attempts).
type Queue interface {
    Save(ctx context.Context, a Attempt) error
    Due(ctx context.Context, now time.Time, limit int) ([]Attempt, error)
}
""")

GO_RETRY_V0 = GO_RETRY_V1.replace("\tFirstFail time.Time\n", "")

GO_RETRY_V2 = tabs("""package webhooks

import (
    "context"
    "time"
)

const (
    baseDelay = 30 * time.Second
    maxDelay  = 6 * time.Hour
)

// Attempt is a failed delivery waiting for its next try.
type Attempt struct {
    EventID   string
    Endpoint  string
    Failures  int
    FirstFail time.Time
    NextAfter time.Time
}

// Queue persists attempts (Postgres table webhook_attempts).
type Queue interface {
    Save(ctx context.Context, a Attempt) error
    Due(ctx context.Context, now time.Time, limit int) ([]Attempt, error)
}

// nextAttempt schedules the retry after another failure: base * 2^(failures-1), capped.
func nextAttempt(a Attempt, now time.Time) Attempt {
    if a.Failures == 0 {
        a.FirstFail = now
    }
    a.Failures++
    delay := baseDelay << (a.Failures - 1)
    if delay > maxDelay || delay <= 0 {
        delay = maxDelay
    }
    a.NextAfter = now.Add(delay)
    return a
}
""")

GO_RETRY_V3 = GO_RETRY_V2.replace("\tmaxDelay  = 6 * time.Hour\n)", "\tmaxDelay  = 6 * time.Hour\n\t// Merchants accept events for 24 hours (contract, section 4.2).\n\tgiveUpAfter = 24 * time.Hour\n)").replace(
    "\n// nextAttempt", "\n// expired reports whether the attempt is past the 24 h delivery window.\nfunc expired(a Attempt, now time.Time) bool {\n\treturn !a.FirstFail.IsZero() && now.Sub(a.FirstFail) > giveUpAfter\n}\n\n// nextAttempt")

GO_JITTER = tabs("""package webhooks

import (
    "math/rand/v2"
    "time"
)

// jitter spreads a delay over [0, d) ("full jitter"), so retries after a big outage don't
// arrive in waves. rnd is injected for tests.
func jitter(d time.Duration, rnd func(int64) int64) time.Duration {
    if d <= 0 {
        return 0
    }
    if rnd == nil {
        rnd = rand.Int64N
    }
    return time.Duration(rnd(int64(d)))
}
""")

GO_RETRY_WIP = GO_RETRY_V3.replace("\ta.NextAfter = now.Add(delay)\n", "\ta.NextAfter = now.Add(jitter(delay, nil))\n").replace(
    "// nextAttempt schedules the retry after another failure: base * 2^(failures-1), capped.",
    "// nextAttempt schedules the retry after another failure: a random delay in\n// [0, base * 2^(failures-1)), capped at maxDelay (full jitter).")

GO_JITTER_TEST_WIP = tabs("""package webhooks

import (
    "testing"
    "time"
)

func TestJitterStaysWithinBounds(t *testing.T) {
    for _, d := range []time.Duration{time.Second, baseDelay, maxDelay} {
        if got := jitter(d, func(n int64) int64 { return n - 1 }); got >= d {
            t.Fatalf("jitter(%v) = %v, want < %v", d, got, d)
        }
        if got := jitter(d, func(int64) int64 { return 0 }); got != 0 {
            t.Fatalf("jitter(%v) with zero source = %v", d, got)
        }
    }
}

func TestNextAttemptNeverExceedsCap(t *testing.T) {
    a := Attempt{}
    now := time.Now()
    for i := 0; i < 40; i++ {
        a = nextAttempt(a, now)
        if a.NextAfter.Sub(now) > maxDelay {
            t.Fatalf("attempt %d scheduled after %v", a.Failures, a.NextAfter.Sub(now))
        }
    }
}
""")

GO_PAYOUT_REPORT = tabs("""package payouts

import (
    "encoding/csv"
    "io"
    "strconv"
    "time"
)

type Payout struct {
    ID       string
    Merchant string
    Amount   int64
    Currency string
    PaidAt   time.Time
}

// WriteCSV writes the daily payout report.
func WriteCSV(w io.Writer, payouts []Payout) error {
    out := csv.NewWriter(w)
    _ = out.Write([]string{"payout_id", "merchant", "amount", "currency", "payout_date"})
    for _, p := range payouts {
        _ = out.Write([]string{p.ID, p.Merchant, strconv.FormatInt(p.Amount, 10), p.Currency, p.PaidAt.UTC().Format("2006-01-02")})
    }
    out.Flush()
    return out.Error()
}
""")

GO_PAYOUT_REPORT_TZ = tabs("""package payouts

import (
    "encoding/csv"
    "io"
    "strconv"
    "time"
)

type Payout struct {
    ID       string
    Merchant string
    Amount   int64
    Currency string
    PaidAt   time.Time
}

// WriteCSV writes the daily payout report with dates in the merchant's timezone (PAY-305).
// payout_date_utc stays for integrations that parse the old column.
func WriteCSV(w io.Writer, payouts []Payout, loc *time.Location) error {
    out := csv.NewWriter(w)
    _ = out.Write([]string{"payout_id", "merchant", "amount", "currency", "payout_date", "payout_date_utc"})
    for _, p := range payouts {
        _ = out.Write([]string{
            p.ID, p.Merchant, strconv.FormatInt(p.Amount, 10), p.Currency,
            p.PaidAt.In(loc).Format("2006-01-02"), p.PaidAt.UTC().Format("2006-01-02"),
        })
    }
    out.Flush()
    return out.Error()
}
""")

GO_SEPA_INSTANT = tabs("""package payouts

import (
    "context"
    "errors"
)

var ErrInstantUnsupported = errors.New("receiving bank does not support SEPA Instant")

type Rail interface {
    Send(ctx context.Context, p Payout, iban string) error
}

// SendSEPA tries SEPA Instant first and falls back to a regular SEPA transfer (PAY-290).
func SendSEPA(ctx context.Context, instant, regular Rail, p Payout, iban string) error {
    err := instant.Send(ctx, p, iban)
    if errors.Is(err, ErrInstantUnsupported) {
        return regular.Send(ctx, p, iban)
    }
    return err
}
""")

GO_TRACING = tabs("""package telemetry

import (
    "context"

    "go.opentelemetry.io/otel"
    "go.opentelemetry.io/otel/exporters/otlp/otlptrace/otlptracegrpc"
    sdktrace "go.opentelemetry.io/otel/sdk/trace"
)

// Init installs a tracer provider exporting to the collector (OTEL_EXPORTER_OTLP_ENDPOINT).
func Init(ctx context.Context, ratio float64) (func(context.Context) error, error) {
    exporter, err := otlptracegrpc.New(ctx)
    if err != nil {
        return nil, err
    }
    tp := sdktrace.NewTracerProvider(
        sdktrace.WithBatcher(exporter),
        sdktrace.WithSampler(sdktrace.ParentBased(sdktrace.TraceIDRatioBased(ratio))),
    )
    otel.SetTracerProvider(tp)
    return tp.Shutdown, nil
}
""")

GO_MAKEFILE = tabs("""ENV ?= staging

.PHONY: build test lint deploy

build:
    go build -o bin/payments-api ./cmd/payments-api

test:
    go test ./...

lint:
    golangci-lint run

deploy:
    helm upgrade --install payments-api deploy/chart -f deploy/values-$(ENV).yaml
""")

GO_DOCKERFILE = """FROM golang:{go}-alpine AS build
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
RUN CGO_ENABLED=0 go build -o /payments-api ./cmd/payments-api

FROM gcr.io/distroless/static-debian12
COPY --from=build /payments-api /payments-api
USER nonroot
ENTRYPOINT ["/payments-api"]
"""

PIPELINES_GO = """image: golang:{go}

pipelines:
  pull-requests:
    '**':
      - parallel:
          - step:
              name: unit tests
              script: [go test ./...]
          - step:
              name: integration tests
              services: [postgres]
              script: [go test -tags integration ./...]
definitions:
  services:
    postgres:
      image: postgres:16
      variables: {{POSTGRES_PASSWORD: test}}
"""


def build_payments_api(r, t):
    T = r.team
    T.commit("priya", t(120, "10:00"), "Initial commit: chi router, graceful shutdown", files={
        "go.mod": GO_MOD.format(go="1.23", extra=""), "go.sum": GO_SUM, "cmd/payments-api/main.go": GO_MAIN,
        "internal/httpapi/router.go": GO_ROUTER, "Makefile": GO_MAKEFILE, "Dockerfile": GO_DOCKERFILE.format(go="1.23"),
        "bitbucket-pipelines.yml": PIPELINES_GO.format(go="1.23"), ".gitignore": "bin/\n*.test\ncoverage.out\n.env\n.idea/\n",
        "README.md": "# payments-api\n\nPayments, refunds, payouts and merchant webhooks.\n\n    make test\n    make build\n    make deploy ENV=staging\n\nTickets: PAY space in Jira.\n"})
    T.commit("priya", t(110, "14:20"), "Refunds: create with capture check", files={"internal/refunds/refund.go": GO_REFUND, "internal/refunds/refund_test.go": GO_REFUND_TEST})
    T.commit("jonas", t(95, "09:40"), "Health and readiness probes", files={"internal/httpapi/health.go": GO_HEALTH})
    T.commit("sam", t(80, "16:10"), "Webhook dispatcher with signed payloads", files={"internal/webhooks/dispatcher.go": GO_DISPATCHER, "internal/webhooks/signer.go": GO_SIGNER})
    T.commit("priya", t(61, "11:30"), "Payouts: daily CSV report", files={"internal/payouts/report.go": GO_PAYOUT_REPORT})
    T.commit("sam", t(50, "10:15"), "Webhooks: persist failed attempts", files={"internal/webhooks/retry.go": GO_RETRY_V0})
    T.push("main")

    T.branch("PAY-290-sepa-instant")
    T.commit("priya", t(30, "15:00"), "PAY-290 SEPA Instant rail", files={"internal/payouts/sepa_instant.go": GO_SEPA_INSTANT})
    T.commit("priya", t(27, "11:20"), "PAY-290 Fall back to regular SEPA when Instant isn't supported", files={"internal/payouts/sepa_instant.go": GO_SEPA_INSTANT.replace("(PAY-290)", "(PAY-290).\n// Any other error is returned as is; the payout is retried by the scheduler")})
    T.push("PAY-290-sepa-instant")
    T.switch("main")
    T.merge_pr(210)
    PAY290_TIP = r.tips["PAY-290-sepa-instant"]

    T.commit("jonas", t(18, "13:30"), "Bump the Go toolchain to 1.24", files={
        "go.mod": GO_MOD.format(go="1.24", extra=""), "Dockerfile": GO_DOCKERFILE.format(go="1.24"), "bitbucket-pipelines.yml": PIPELINES_GO.format(go="1.24")})
    T.push("main")

    T.branch("otel/refund-tracing")
    T.commit("jonas", t(9, "10:10"), "Add an OpenTelemetry tracer provider", files={
        "internal/telemetry/tracing.go": GO_TRACING,
        "go.mod": GO_MOD.format(go="1.24", extra="\n\tgo.opentelemetry.io/otel v1.31.0\n\tgo.opentelemetry.io/otel/sdk v1.31.0")})
    T.commit("jonas", t(4, "10:25"), "Trace create, capture and refund", files={"internal/httpapi/router.go": GO_ROUTER.replace(
        "r.Use(middleware.RequestID, middleware.Recoverer)", "r.Use(middleware.RequestID, middleware.Recoverer, otelhttp.NewMiddleware(\"payments-api\"))").replace(
        '\t"github.com/go-chi/chi/v5/middleware"\n', '\t"github.com/go-chi/chi/v5/middleware"\n\t"go.opentelemetry.io/contrib/instrumentation/net/http/otelhttp"\n')})
    T.push("otel/refund-tracing")
    T.switch("main")

    T.branch("PAY-305-payout-csv-timezone")
    T.commit("priya", t(6, "09:30"), "PAY-305 Payout dates in the merchant's timezone", files={"internal/payouts/report.go": GO_PAYOUT_REPORT_TZ})
    T.commit("priya", t(3, "16:00"), "PAY-305 Keep payout_date_utc for existing integrations", files={"internal/payouts/report.go": GO_PAYOUT_REPORT_TZ.replace("// payout_date_utc stays", "// The payout_date_utc column stays")})
    T.push("PAY-305-payout-csv-timezone")
    T.switch("main")

    T.branch("PAY-318-idempotent-partial-refunds")
    T.commit("sam", t(5, "10:05"), "PAY-318 Look up refunds by idempotency key", files={"internal/refunds/idempotency.go": GO_IDEMPOTENCY})
    T.commit("sam", t(4, "15:40"), "PAY-318 Return the existing refund for a retried request", files={"internal/refunds/idempotency.go": GO_IDEMPOTENCY.replace("// CreateIdempotent returns", "// CreateIdempotent (PAY-318) returns")})
    T.commit("sam", t(3, "11:10"), "PAY-318 Migration for the idempotency index", files={"migrations/0042_refund_idempotency.sql": MIGRATION_0042})
    T.push("PAY-318-idempotent-partial-refunds")
    T.switch("main")

    T.branch("feature/PAY-311-retry-webhooks")
    T.commit("sam", t(4, "11:30"), "PAY-311 Track the first failure of every attempt", files={"internal/webhooks/retry.go": GO_RETRY_V1})
    T.commit("sam", t(2, "18:20"), "PAY-311 Exponential backoff for webhook retries", files={"internal/webhooks/retry.go": GO_RETRY_V2})
    T.push("feature/PAY-311-retry-webhooks")
    T.switch("main")
    r.mark("main-sam", T.tip("main"))

    T.commit("priya", t(1, "15:45"), "Refunds: reject negative amounts", files={"internal/refunds/refund.go": GO_REFUND.replace(
        "\tcaptured, err := s.store.Captured", "\tif r.Amount <= 0 {\n\t\treturn Refund{}, errors.New(\"refund amount must be positive\")\n\t}\n\tcaptured, err := s.store.Captured")})
    T.commit("jonas", t(hours=6), "CI: cache Go modules between pipeline steps", files={"bitbucket-pipelines.yml": PIPELINES_GO.format(go="1.24").replace("image: golang:1.24\n", "image: golang:1.24\n\noptions:\n  max-time: 20\n")})
    T.push("main")

    L = r.clone()
    L.reset_branch("main", r.marks["main-sam"])           # Sam hasn't pulled the last two commits
    L.gone("PAY-290-sepa-instant", PAY290_TIP)
    L.worktree("payments-api.worktrees/PAY-290-sepa-instant", "PAY-290-sepa-instant", delete_folder=True)
    L.track("PAY-318-idempotent-partial-refunds")
    L.track("feature/PAY-311-retry-webhooks")
    L.switch("feature/PAY-311-retry-webhooks")
    L.commit("sam", t(hours=3), "PAY-311 Give up after the 24 h delivery window", files={"internal/webhooks/retry.go": GO_RETRY_V3})   # not pushed
    L.switch("main")
    L.exclude(".claude/")
    claude = L.worktree("payments-api/.claude/worktrees/pay-311-backoff-jitter", "claude/PAY-311-backoff-jitter", start="feature/PAY-311-retry-webhooks")
    claude.commit("sam", t(minutes=40), "PAY-311 Add full jitter to the retry backoff\n\nCo-Authored-By: Claude <noreply@anthropic.com>", files={"internal/webhooks/jitter.go": GO_JITTER})
    claude.write({"internal/webhooks/retry.go": GO_RETRY_WIP, "internal/webhooks/jitter_test.go": GO_JITTER_TEST_WIP})
    L.local_branch("PAY-322-rotate-adyen-creds", "main")
    L.switch("main")
    r.last_used(t(hours=3))


# =============================================================================================
# infra-ansible (Ansible + Python, default branch master, only untracked files, stale worktree)
# =============================================================================================

ANSIBLE_FILES = {
    "ansible.cfg": "[defaults]\ninventory = inventories/staging\nroles_path = roles\nfilter_plugins = filter_plugins\nstdout_callback = yaml\nretry_files_enabled = False\n\n[ssh_connection]\npipelining = True\n",
    "requirements.yml": "collections:\n  - name: community.general\n    version: \">=9.0.0\"\n  - name: community.postgresql\n    version: \">=3.4.0\"\n  - name: amazon.aws\n    version: \">=8.0.0\"\n",
    "requirements-dev.txt": "ansible-core==2.17.5\nansible-lint==24.9.2\nmolecule==24.9.0\nboto3==1.35.54\n",
    "inventories/staging/hosts.yml": "all:\n  children:\n    db:\n      hosts:\n        staging-db-1: {ansible_host: 10.20.1.11}\n    app:\n      hosts:\n        staging-app-1: {ansible_host: 10.20.2.21}\n        staging-app-2: {ansible_host: 10.20.2.22}\n",
    "inventories/production/hosts.yml": "all:\n  children:\n    db:\n      hosts:\n        prod-db-1: {ansible_host: 10.10.1.11}\n        prod-db-2: {ansible_host: 10.10.1.12}\n    app:\n      hosts:\n        prod-app-[1:6]: {}\n",
    "playbooks/site.yml": "- name: Base configuration\n  hosts: all\n  become: true\n  roles: [common]\n\n- name: Databases\n  hosts: db\n  become: true\n  roles: [postgres]\n",
    "roles/common/tasks/main.yml": "- name: Install base packages\n  ansible.builtin.apt:\n    name: [curl, htop, jq, unattended-upgrades]\n    state: present\n    update_cache: true\n\n- name: Set the timezone\n  community.general.timezone:\n    name: UTC\n",
    ".gitignore": "*.retry\n.vault_pass\n.venv/\n__pycache__/\n.idea/\n",
    "README.md": "# infra-ansible\n\nAnsible for staging and production.\n\n    python -m venv .venv && . .venv/bin/activate\n    pip install -r requirements-dev.txt\n    ansible-galaxy install -r requirements.yml\n    ansible-playbook playbooks/site.yml -i inventories/staging --check\n\nNever run against production without a ticket (OPS space in Jira).\n",
}

POSTGRES_DEFAULTS = "postgres_version: 13\npostgres_max_connections: 300\npostgres_shared_buffers: 4GB\npostgres_extensions: [pg_stat_statements, pgcrypto]\n"
POSTGRES_TASKS = "- name: Install PostgreSQL {{ postgres_version }}\n  ansible.builtin.apt:\n    name: \"postgresql-{{ postgres_version }}\"\n    state: present\n\n- name: Extensions\n  community.postgresql.postgresql_ext:\n    name: \"{{ item }}\"\n    db: shop\n  loop: \"{{ postgres_extensions }}\"\n"
BACKUP_DEFAULTS = "backup_database: shop\nbackup_dir: /var/backups/postgres\nbackup_bucket: acme-db-backups\nbackup_schema_owner: app\nbackup_hour: 2\n"
BACKUP_TASKS = "- name: Backup script\n  ansible.builtin.template:\n    src: pg_backup.sh.j2\n    dest: /usr/local/bin/pg_backup.sh\n    mode: \"0750\"\n\n- name: Nightly backup\n  ansible.builtin.cron:\n    name: pg_backup\n    hour: \"{{ backup_hour }}\"\n    minute: \"0\"\n    user: postgres\n    job: /usr/local/bin/pg_backup.sh >> /var/log/pg_backup.log 2>&1\n"
PG_BACKUP_V1 = """#!/usr/bin/env bash
# Managed by Ansible (roles/backup). Nightly logical backup of {{ backup_database }}.
set -euo pipefail

STAMP=$(date -u +%Y-%m-%dT%H%M%SZ)
TARGET="{{ backup_dir }}/${STAMP}"
mkdir -p "$TARGET"

SCHEMAS=$(psql -At -d "{{ backup_database }}" -c \\
  "select nspname from pg_namespace where nspowner = '{{ backup_schema_owner }}'::regrole order by 1")

echo "$(date -u +%H:%M:%S) backup: dumping schemas: $(echo $SCHEMAS | tr ' ' ',')"
for schema in $SCHEMAS; do
  pg_dump -d "{{ backup_database }}" -n "$schema" -Fc -f "$TARGET/${schema}.dump"
done
aws s3 sync "$TARGET" "s3://{{ backup_bucket }}/{{ inventory_hostname }}/${STAMP}/" --only-show-errors
echo "$(date -u +%H:%M:%S) backup: done ($(echo $SCHEMAS | wc -w | tr -d ' ') schemas)"
"""
PG_BACKUP_V2 = PG_BACKUP_V1.replace("""echo "$(date -u +%H:%M:%S) backup: dumping schemas""", """SKIPPED=$(psql -At -d "{{ backup_database }}" -c \\
  "select nspname from pg_namespace where nspowner <> '{{ backup_schema_owner }}'::regrole and nspname !~ '^(pg_|information_schema)' order by 1")
if [ -n "$SKIPPED" ]; then
  echo "$(date -u +%H:%M:%S) backup: WARNING skipping schemas: $(echo $SKIPPED | tr ' ' ',')" >&2
fi

echo "$(date -u +%H:%M:%S) backup: dumping schemas""")
PG_BACKUP_V3 = PG_BACKUP_V2.replace("""where nspowner = '{{ backup_schema_owner }}'::regrole order by 1")""",
                                    """where nspname !~ '^(pg_|information_schema)' and nspname <> all('{{ backup_exclude_schemas | join(\",\") }}'::text[]) order by 1")""")
ACME_FILTERS = '''"""Jinja filters used by the roles (see roles/*/templates)."""


def to_pg_list(values):
    """['a', 'b'] -> '{a,b}' for Postgres array literals."""
    return "{" + ",".join(str(v) for v in values) + "}"


def host_suffix(hostname):
    """'prod-db-2' -> '2'."""
    return hostname.rsplit("-", 1)[-1]


class FilterModule:
    def filters(self):
        return {"to_pg_list": to_pg_list, "host_suffix": host_suffix}
'''
REGISTRY_TLS = "- name: Internal CA bundle\n  ansible.builtin.copy:\n    src: acme-internal-ca-2026.pem\n    dest: /usr/local/share/ca-certificates/acme-internal-ca.crt\n  notify: update-ca-certificates\n\n- name: Registry certificate\n  ansible.builtin.copy:\n    content: \"{{ vault_registry_tls_cert }}\"\n    dest: /etc/docker/certs.d/registry.acme.internal/ca.crt\n    mode: \"0644\"\n"
VAULT_AGENT_SPIKE = "# Spike: render secrets with vault-agent instead of ansible-vault.\n- name: vault-agent config\n  ansible.builtin.template:\n    src: vault-agent.hcl.j2\n    dest: /etc/vault-agent.hcl\n\n- name: vault-agent service\n  ansible.builtin.systemd:\n    name: vault-agent\n    enabled: true\n    state: started\n"
CHECK_ORDERS_SQL = """-- OPS-91: which schemas does the nightly backup skip?
select n.nspname as schema, r.rolname as owner
from pg_namespace n
join pg_roles r on r.oid = n.nspowner
where n.nspname !~ '^(pg_|information_schema)'
  and r.rolname <> 'app'
order by 1;
"""
OPS91_NOTES = """# OPS-91 investigation

- 2 of the last 7 nightly runs logged 4 schemas; `orders` is missing in all of them
- `orders` changed owner to `orders_app` in the October migration (see payments-api migration 0039)
- the backup query filters `nspowner = 'app'::regrole`

Next: switch to a deny list (`backup_exclude_schemas`), log skipped schemas, alert on a shrinking schema count.
Restore test with the auditors on Friday: staging-db-1, last good dump.
"""


RETRY_QUEUE_ALERT = """groups:
  - name: payments
    rules:
      - alert: WebhookRetryQueueDeep
        expr: webhook_retry_queue_depth > 500
        for: 10m
        labels:
          severity: page
        annotations:
          summary: Webhook retries are piling up ({{ $value }} queued)
          runbook: https://wiki.acme.dev/ops/runbooks/webhook-retries
"""


def build_infra_ansible(r, t):
    T = r.team
    T.commit("jonas", t(200, "11:00"), "Initial import from ops-scripts", files=ANSIBLE_FILES)
    T.commit("jonas", t(150, "15:30"), "Postgres role", files={"roles/postgres/defaults/main.yml": POSTGRES_DEFAULTS, "roles/postgres/tasks/main.yml": POSTGRES_TASKS})
    T.commit("sam", t(120, "10:45"), "Backup role: nightly pg_dump to S3", files={
        "roles/backup/defaults/main.yml": BACKUP_DEFAULTS, "roles/backup/tasks/main.yml": BACKUP_TASKS, "roles/backup/templates/pg_backup.sh.j2": PG_BACKUP_V1,
        "playbooks/backup.yml": "- name: Database backups\n  hosts: db\n  become: true\n  roles: [backup]\n"})
    T.commit("jonas", t(90, "14:00"), "filter_plugins: acme_filters", files={"filter_plugins/acme_filters.py": ACME_FILTERS})
    T.push("master")
    r.mark("master-90d", T.tip("master"))

    T.branch("pin-community-general")
    T.commit("jonas", t(20, "09:50"), "Pin community.general to 9.x", files={"requirements.yml": ANSIBLE_FILES["requirements.yml"].replace('">=9.0.0"', '"9.5.0"')})
    T.push("pin-community-general")
    T.switch("master")

    T.branch("OPS-94-registry-tls")
    T.commit("sam", t(9, "14:20"), "OPS-94 Registry TLS with the new internal CA", files={"roles/registry/tasks/tls.yml": REGISTRY_TLS})
    T.commit("sam", t(8, "11:00"), "OPS-94 Roll the CA bundle out to the build agents", files={"playbooks/site.yml": ANSIBLE_FILES["playbooks/site.yml"] + "\n- name: Build agents\n  hosts: build\n  become: true\n  roles: [registry]\n"})
    T.push("OPS-94-registry-tls")
    T.switch("master")
    T.merge_pr(57)

    T.branch("OPS-88-postgres-16")
    T.commit("jonas", t(3, "10:40"), "OPS-88 Postgres 16 defaults for staging", files={"inventories/staging/group_vars/db.yml": "postgres_version: 16\npostgres_shared_buffers: 2GB\n"})
    T.commit("jonas", t(2, "15:30"), "OPS-88 Logical replication for the cut-over", files={"roles/postgres/tasks/replication.yml": "- name: Publication for the cut-over\n  community.postgresql.postgresql_publication:\n    db: shop\n    name: pg16_cutover\n"})
    T.push("OPS-88-postgres-16")
    T.switch("master")

    T.branch("OPS-91-backup-orders-schema")
    T.commit("sam", t(2, "14:50"), "OPS-91 Log the schemas the backup skips", files={"roles/backup/templates/pg_backup.sh.j2": PG_BACKUP_V2})
    T.push("OPS-91-backup-orders-schema")
    T.switch("master")

    T.branch("OPS-99-retry-queue-alert")
    T.commit("sam", t(1, "11:05"), "OPS-99 Alert on webhook retry queue depth", files={"roles/monitoring/files/alerts/payments.yml": RETRY_QUEUE_ALERT})
    T.push("OPS-99-retry-queue-alert")
    T.switch("master")

    L = r.clone()
    L.gone("OPS-94-registry-tls")
    L.local_branch("spike/vault-agent", r.marks["master-90d"])
    spike = L.worktree("infra-ansible.worktrees/spike-vault-agent", "spike/vault-agent")
    spike.commit("sam", t(45, "17:20"), "Spike: render secrets with vault-agent templates", files={"roles/vault_agent/tasks/main.yml": VAULT_AGENT_SPIKE})
    L.track("OPS-91-backup-orders-schema")
    L.switch("OPS-91-backup-orders-schema")
    L.commit("sam", t(minutes=55), "OPS-91 WIP: dump every schema except a deny list", files={
        "roles/backup/templates/pg_backup.sh.j2": PG_BACKUP_V3,
        "roles/backup/defaults/main.yml": BACKUP_DEFAULTS + "backup_exclude_schemas: [scratch, tmp_import]\n"})
    # Only untracked files (the stalled agent wrote them).
    L.write({"roles/backup/files/check_orders_schema.sql": CHECK_ORDERS_SQL, "notes/OPS-91-investigation.md": OPS91_NOTES})
    r.last_used(t(minutes=55))


# =============================================================================================
# mobile-app (Kotlin / Android, default branch develop, detached worktree on a release tag)
# =============================================================================================

def libs_versions(kotlin="2.0.21", agp="8.5.2"):
    return f"""[versions]
agp = "{agp}"
kotlin = "{kotlin}"
compose-bom = "2024.10.01"
room = "2.6.1"
retrofit = "2.11.0"

[libraries]
compose-bom = {{ group = "androidx.compose", name = "compose-bom", version.ref = "compose-bom" }}
room-runtime = {{ group = "androidx.room", name = "room-runtime", version.ref = "room" }}
retrofit = {{ group = "com.squareup.retrofit2", name = "retrofit", version.ref = "retrofit" }}

[plugins]
android-application = {{ id = "com.android.application", version.ref = "agp" }}
kotlin-android = {{ id = "org.jetbrains.kotlin.android", version.ref = "kotlin" }}
"""


def app_gradle(version="3.13.2", code=31302):
    return f"""plugins {{
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
}}

android {{
    namespace = "dev.acme.shop"
    compileSdk = 35
    defaultConfig {{
        applicationId = "dev.acme.shop"
        minSdk = 26
        targetSdk = 35
        versionCode = {code}
        versionName = "{version}"
    }}
    buildFeatures {{ compose = true }}
}}

dependencies {{
    implementation(platform(libs.compose.bom))
    implementation(libs.room.runtime)
    implementation(libs.retrofit)
}}
"""


MOBILE_FILES = {
    "settings.gradle.kts": 'pluginManagement {\n    repositories { google(); mavenCentral(); gradlePluginPortal() }\n}\ndependencyResolutionManagement {\n    repositories { google(); mavenCentral() }\n}\nrootProject.name = "acme-shop"\ninclude(":app")\n',
    "build.gradle.kts": "plugins {\n    alias(libs.plugins.android.application) apply false\n    alias(libs.plugins.kotlin.android) apply false\n}\n",
    "gradle.properties": "org.gradle.jvmargs=-Xmx4g -Dfile.encoding=UTF-8\nandroid.useAndroidX=true\nkotlin.code.style=official\n",
    "gradle/wrapper/gradle-wrapper.properties": "distributionBase=GRADLE_USER_HOME\ndistributionPath=wrapper/dists\ndistributionUrl=https\\://services.gradle.org/distributions/gradle-8.10.2-bin.zip\nzipStoreBase=GRADLE_USER_HOME\nzipStorePath=wrapper/dists\n",
    "app/src/main/AndroidManifest.xml": '<?xml version="1.0" encoding="utf-8"?>\n<manifest xmlns:android="http://schemas.android.com/apk/res/android">\n    <uses-permission android:name="android.permission.INTERNET" />\n    <application android:label="Acme Shop" android:theme="@style/Theme.Acme">\n        <activity android:name=".MainActivity" android:exported="true">\n            <intent-filter>\n                <action android:name="android.intent.action.MAIN" />\n                <category android:name="android.intent.category.LAUNCHER" />\n            </intent-filter>\n        </activity>\n    </application>\n</manifest>\n',
    "app/src/main/java/dev/acme/shop/MainActivity.kt": "package dev.acme.shop\n\nimport android.os.Bundle\nimport androidx.activity.ComponentActivity\nimport androidx.activity.compose.setContent\nimport dev.acme.shop.catalog.CatalogScreen\n\nclass MainActivity : ComponentActivity() {\n    override fun onCreate(savedInstanceState: Bundle?) {\n        super.onCreate(savedInstanceState)\n        setContent { CatalogScreen() }\n    }\n}\n",
    ".gitignore": "*.iml\n.gradle/\n/local.properties\n/.idea/\n.DS_Store\n/build\n/captures\n.externalNativeBuild\n.cxx\n",
    "README.md": "# Acme Shop for Android\n\n    ./gradlew assembleDebug\n    ./gradlew connectedCheck   # emulator tests\n\nBranch from `develop`; releases are tagged `vX.Y.Z` on `develop`. Tickets: MOB space in Jira.\n",
}

CATALOG_SCREEN = "package dev.acme.shop.catalog\n\nimport androidx.compose.foundation.lazy.LazyColumn\nimport androidx.compose.foundation.lazy.items\nimport androidx.compose.material3.Text\nimport androidx.compose.runtime.Composable\n\n@Composable\nfun CatalogScreen(products: List<String> = emptyList()) {\n    LazyColumn {\n        items(products) { name -> Text(name) }\n    }\n}\n"
CHECKOUT_BRIDGE = "package dev.acme.shop.checkout\n\nimport android.webkit.JavascriptInterface\n\n/** Lets the web checkout (Checkout 2.0) talk to the app: payment results and navigation. */\nclass CheckoutBridge(private val onDone: (orderId: String) -> Unit) {\n    @JavascriptInterface\n    fun orderPlaced(orderId: String) = onDone(orderId)\n}\n"
ORDER_HISTORY = "package dev.acme.shop.orders\n\nimport androidx.compose.material3.MaterialTheme\nimport androidx.compose.material3.Text\nimport androidx.compose.runtime.Composable\n\n@Composable\nfun OrderHistoryScreen(orders: List<String>) {\n    // MOB-190: colors come from the theme, so dark mode works.\n    orders.forEach { Text(it, color = MaterialTheme.colorScheme.onSurface) }\n}\n"
OFFLINE_CACHE_V1 = "package dev.acme.shop.data\n\nimport android.content.Context\n\nclass OfflineCache(private val context: Context) {\n    fun load(): List<String> = AppDatabase.get(context).products().all()\n}\n"
OFFLINE_CACHE_V2 = "package dev.acme.shop.data\n\nimport android.content.Context\nimport kotlinx.coroutines.Dispatchers\nimport kotlinx.coroutines.withContext\n\nclass OfflineCache(private val context: Context) {\n    /** MOB-204: never on the main thread, and only after Room finished migrating. */\n    suspend fun load(): List<String> = withContext(Dispatchers.IO) {\n        AppDatabase.get(context).awaitMigrations().products().all()\n    }\n}\n"


def build_mobile_app(r, t):
    T = r.team
    T.commit("chen", t(150, "09:30"), "Initial commit: Compose app skeleton", files={**MOBILE_FILES, "app/build.gradle.kts": app_gradle("3.12.0", 31200), "gradle/libs.versions.toml": libs_versions()})
    T.commit("chen", t(120, "14:10"), "Catalog screen", files={"app/src/main/java/dev/acme/shop/catalog/CatalogScreen.kt": CATALOG_SCREEN})
    T.commit("maria", t(90, "11:25"), "Checkout bridge to the web checkout", files={"app/src/main/java/dev/acme/shop/checkout/CheckoutBridge.kt": CHECKOUT_BRIDGE})
    T.commit("chen", t(75, "10:00"), "Offline cache for the catalog", files={"app/src/main/java/dev/acme/shop/data/OfflineCache.kt": OFFLINE_CACHE_V1})
    T.commit("chen", t(60, "16:00"), "Release 3.14.0", files={"app/build.gradle.kts": app_gradle("3.14.0", 31400)})
    T.tag("v3.14.0", "chen", t(60, "16:05"), "Acme Shop 3.14.0")
    T.push("develop")
    T.push_tags()

    T.branch("MOB-190-dark-order-history")
    T.commit("chen", t(40, "13:30"), "MOB-190 Theme colors in the order history", files={"app/src/main/java/dev/acme/shop/orders/OrderHistoryScreen.kt": ORDER_HISTORY})
    T.push("MOB-190-dark-order-history")
    T.switch("develop")
    T.merge_pr(126)

    T.branch("MOB-198-kotlin-2.1")
    T.commit("sam", t(6, "15:10"), "MOB-198 Kotlin 2.1 and AGP 8.7", files={"gradle/libs.versions.toml": libs_versions(kotlin="2.1.0", agp="8.7.2")})
    T.commit("sam", t(5, "15:50"), "MOB-198 Fix deprecations in CheckoutBridge", files={"app/src/main/java/dev/acme/shop/checkout/CheckoutBridge.kt": CHECKOUT_BRIDGE.replace("    fun orderPlaced(orderId: String) = onDone(orderId)", "    fun orderPlaced(orderId: String) {\n        onDone(orderId)\n    }")})
    T.push("MOB-198-kotlin-2.1")
    T.switch("develop")

    T.branch("MOB-204-offline-cold-start")
    T.commit("chen", t(3, "17:00"), "MOB-204 Load the offline cache off the main thread", files={"app/src/main/java/dev/acme/shop/data/OfflineCache.kt": OFFLINE_CACHE_V2.replace(".awaitMigrations()", "")})
    T.commit("chen", t(1, "18:10"), "MOB-204 Wait for the Room migration before reading", files={"app/src/main/java/dev/acme/shop/data/OfflineCache.kt": OFFLINE_CACHE_V2})
    T.push("MOB-204-offline-cold-start")
    T.switch("develop")

    L = r.clone()
    L.track("MOB-198-kotlin-2.1")
    # Sam checked out the 3.14.0 release to reproduce MOB-204: a detached worktree.
    L.worktree("mobile-app.worktrees/release-3.14.0", detach="v3.14.0")
    r.last_used(t(3, "10:00"))


# =============================================================================================
# design-system (TypeScript, WebStorm, unpushed local branch)
# =============================================================================================

DS_FILES = {
    "package.json": pkg({"name": "@acme/design-system", "version": "4.3.0", "type": "module", "main": "dist/index.js", "types": "dist/index.d.ts",
                         "scripts": {"build": "tsc -p tsconfig.json", "storybook": "storybook dev -p 6006", "test": "vitest run"},
                         "peerDependencies": {"react": ">=18"},
                         "devDependencies": {"@storybook/react-vite": "^7.6.20", "storybook": "^7.6.20", "typescript": "^5.6.3", "vitest": "^2.1.4"}}),
    "tsconfig.json": pkg({"compilerOptions": {"target": "ES2020", "module": "ESNext", "moduleResolution": "bundler", "jsx": "react-jsx", "declaration": True, "outDir": "dist", "strict": True}, "include": ["src"]}),
    ".storybook/main.ts": 'import type { StorybookConfig } from "@storybook/react-vite";\n\nconst config: StorybookConfig = {\n  stories: ["../src/**/*.stories.tsx"],\n  framework: "@storybook/react-vite",\n};\nexport default config;\n',
    "src/index.ts": 'export * from "./components/Button/Button";\nexport * from "./tokens/colors";\n',
    "src/tokens/colors.ts": 'export const colors = {\n  brand: "#ff6b35",\n  ink: "#1d1d1f",\n  surface: "#ffffff",\n  danger: "#de350b",\n  success: "#00875a",\n} as const;\n',
    "src/components/Button/Button.tsx": 'import type { ButtonHTMLAttributes } from "react";\n\nexport type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & { variant?: "primary" | "secondary" };\n\nexport function Button({ variant = "primary", className = "", ...rest }: ButtonProps) {\n  return <button className={`acme-btn acme-btn--${variant} ${className}`} {...rest} />;\n}\n',
    "src/components/Button/Button.stories.tsx": 'import type { Meta, StoryObj } from "@storybook/react";\nimport { Button } from "./Button";\n\nconst meta: Meta<typeof Button> = { component: Button };\nexport default meta;\n\nexport const Primary: StoryObj<typeof Button> = { args: { children: "Add to cart" } };\nexport const Secondary: StoryObj<typeof Button> = { args: { children: "Save for later", variant: "secondary" } };\n',
    ".gitignore": "node_modules/\ndist/\nstorybook-static/\n.DS_Store\n",
    "README.md": "# @acme/design-system\n\nReact components and design tokens shared by the shop and the apps.\n\n    npm ci\n    npm run storybook\n",
}

DS_BUTTON_LOADING = 'import type { ButtonHTMLAttributes } from "react";\n\nexport type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & { variant?: "primary" | "secondary"; loading?: boolean };\n\nexport function Button({ variant = "primary", loading = false, className = "", children, disabled, ...rest }: ButtonProps) {\n  return (\n    <button className={`acme-btn acme-btn--${variant} ${className}`} aria-busy={loading} disabled={disabled || loading} {...rest}>\n      {loading && <span className="acme-btn__spinner" aria-hidden />}\n      <span className={loading ? "acme-btn__label--hidden" : undefined}>{children}</span>\n    </button>\n  );\n}\n'


def build_design_system(r, t):
    T = r.team
    T.commit("alex", t(180, "10:00"), "Initial commit: tokens and Button", files=DS_FILES)
    T.commit("maria", t(140, "15:20"), "Input and Select components", files={
        "src/components/Input/Input.tsx": 'import type { InputHTMLAttributes } from "react";\n\nexport function Input({ className = "", ...rest }: InputHTMLAttributes<HTMLInputElement>) {\n  return <input className={`acme-input ${className}`} {...rest} />;\n}\n'})
    T.commit("sam", t(100, "13:45"), "Toast component", files={
        "src/components/Toast/Toast.tsx": 'export function Toast({ children, tone = "info" }: { children: React.ReactNode; tone?: "info" | "success" | "error" }) {\n  return <div role="status" className={`acme-toast acme-toast--${tone}`}>{children}</div>;\n}\n'})
    T.push("main")

    T.branch("tokens-spacing")
    T.commit("maria", t(28, "11:00"), "Spacing scale tokens", files={"src/tokens/spacing.ts": "export const space = { 0: 0, 1: 4, 2: 8, 3: 12, 4: 16, 6: 24, 8: 32, 12: 48 } as const;\n",
                                                                     "src/index.ts": DS_FILES["src/index.ts"] + 'export * from "./tokens/spacing";\n'})
    T.push("tokens-spacing")
    T.switch("main")
    T.merge_pr(40)

    T.branch("button-loading-state")
    T.commit("alex", t(4, "12:30"), "Button: loading state with a spinner", files={"src/components/Button/Button.tsx": DS_BUTTON_LOADING.replace('      <span className={loading ? "acme-btn__label--hidden" : undefined}>{children}</span>\n', "      {children}\n")})
    T.commit("alex", t(3, "10:15"), "Button: keep the width while loading", files={"src/components/Button/Button.tsx": DS_BUTTON_LOADING})
    T.push("button-loading-state")
    T.switch("main")

    L = r.clone()
    L.local_branch("chore/storybook-8", "main")
    L.switch("chore/storybook-8")
    L.commit("sam", t(10, "16:45"), "Upgrade Storybook to 8.4", files={"package.json": DS_FILES["package.json"].replace("^7.6.20", "^8.4.2")})
    L.switch("main")
    r.last_used(t(10, "16:45"))


# =============================================================================================
# data-pipeline (Python, declined PR whose branch still exists)
# =============================================================================================

PIPELINE_FILES = {
    "pyproject.toml": '[project]\nname = "acme-data-pipeline"\nversion = "0.9.0"\nrequires-python = ">=3.11"\ndependencies = ["apache-airflow==2.10.3", "pandas>=2.2", "pyarrow>=17", "psycopg[binary]>=3.2"]\n\n[project.optional-dependencies]\ndev = ["pytest>=8", "ruff>=0.7"]\n\n[tool.ruff]\nline-length = 110\n',
    "src/pipeline/__init__.py": '"""Nightly exports and event ingestion for Acme."""\n',
    "src/pipeline/orders_export.py": '"""Nightly export of yesterday\'s orders for finance."""\nimport datetime as dt\n\nimport pandas as pd\n\n\ndef export_orders(conn, day: dt.date, target: str) -> int:\n    frame = pd.read_sql(\n        "select id, merchant_id, total_minor, currency, created_at from orders where created_at::date = %(day)s",\n        conn,\n        params={"day": day},\n    )\n    frame.to_csv(target, index=False)\n    return len(frame)\n',
    "dags/orders_export_dag.py": 'import pendulum\nfrom airflow.decorators import dag, task\n\n\n@dag(schedule="0 3 * * *", start_date=pendulum.datetime(2026, 1, 1, tz="UTC"), catchup=False, tags=["finance"])\ndef orders_export():\n    @task\n    def export(ds=None):\n        from pipeline.orders_export import export_orders\n        ...\n\n    export()\n\n\norders_export()\n',
    "tests/test_orders_export.py": 'def test_placeholder():\n    assert True\n',
    ".gitignore": "__pycache__/\n*.pyc\n.venv/\n.pytest_cache/\n.ruff_cache/\n*.parquet\n.idea/\n",
    "README.md": "# data-pipeline\n\nAirflow DAGs for nightly exports and event ingestion.\n\n    uv sync --extra dev\n    uv run pytest\n",
}
DEDUPE_V1 = '"""Drop duplicate events that arrive late (at-least-once delivery)."""\nimport datetime as dt\n\nWINDOW = dt.timedelta(hours=2)\n\n\ndef dedupe(events):\n    """Keep the first event per id within the window."""\n    seen = {}\n    for event in sorted(events, key=lambda e: e["received_at"]):\n        first = seen.get(event["id"])\n        if first is None or event["received_at"] - first["received_at"] > WINDOW:\n            seen[event["id"]] = event\n    return list(seen.values())\n'


def build_data_pipeline(r, t):
    T = r.team
    T.commit("jonas", t(160, "10:30"), "Initial commit: orders export DAG", files=PIPELINE_FILES)
    T.commit("priya", t(130, "16:00"), "Ingest payout events", files={"src/pipeline/payout_events.py": '"""Payout events from the payments-api outbox."""\n\n\ndef parse(row):\n    return {"id": row["event_id"], "payout": row["payout_id"], "received_at": row["received_at"]}\n'})
    T.commit("jonas", t(70, "11:15"), "Dedupe late-arriving events with a 2 h window", files={"src/pipeline/dedupe.py": DEDUPE_V1, "tests/test_dedupe.py": 'from pipeline.dedupe import dedupe\n\n\ndef test_empty():\n    assert dedupe([]) == []\n'})
    T.push("main")

    T.branch("fix/dedupe-late-events")
    T.commit("sam", t(45, "11:00"), "Dedupe late events by event_id instead of the window", files={"src/pipeline/dedupe.py": DEDUPE_V1.replace('        if first is None or event["received_at"] - first["received_at"] > WINDOW:\n', "        if first is None:\n")})
    T.push("fix/dedupe-late-events")
    T.switch("main")
    T.commit("jonas", t(38, "14:30"), "Windowed dedupe: make the window configurable", files={"src/pipeline/dedupe.py": DEDUPE_V1.replace("WINDOW = dt.timedelta(hours=2)", 'WINDOW = dt.timedelta(hours=int(__import__("os").environ.get("DEDUPE_WINDOW_HOURS", "2")))')})
    T.push("main")

    T.branch("orders-export-parquet")
    T.commit("jonas", t(3, "09:55"), "Write the nightly orders export as Parquet", files={"src/pipeline/orders_export.py": PIPELINE_FILES["src/pipeline/orders_export.py"].replace("frame.to_csv(target, index=False)", "frame.to_parquet(target.replace('.csv', '.parquet'), index=False)\n    frame.to_csv(target, index=False)  # both formats for two weeks")})
    T.push("orders-export-parquet")
    T.switch("main")

    L = r.clone()
    L.track("fix/dedupe-late-events")
    r.last_used(t(14, "11:00"))


# =============================================================================================
# dotfiles (GitHub: sam-rivera/dotfiles)
# =============================================================================================

DOTFILES = {
    "README.md": "# dotfiles\n\nzsh, tmux and neovim, linked into `$HOME` by `install.sh`.\n\n    git clone git@github.com:sam-rivera/dotfiles.git ~/Projects/dotfiles\n    ~/Projects/dotfiles/install.sh\n",
    "install.sh": '#!/usr/bin/env bash\nset -euo pipefail\nhere="$(cd "$(dirname "$0")" && pwd)"\nln -sf "$here/zshrc" "$HOME/.zshrc"\nmkdir -p "$HOME/.config/nvim"\nln -sf "$here/nvim/init.lua" "$HOME/.config/nvim/init.lua"\n[ -f "$here/tmux.conf" ] && ln -sf "$here/tmux.conf" "$HOME/.tmux.conf"\necho "linked"\n',
    "zshrc": 'export EDITOR=nvim\nexport PATH="$HOME/.local/bin:$PATH"\n\nalias g=git\nalias gs="git status -sb"\nalias k=kubectl\n\nautoload -Uz vcs_info\nprecmd() { vcs_info }\nPROMPT=\'%F{cyan}%~%f ${vcs_info_msg_0_} %# \'\n',
    "nvim/init.lua": 'vim.opt.number = true\nvim.opt.relativenumber = true\nvim.opt.expandtab = true\nvim.opt.shiftwidth = 2\nvim.g.mapleader = " "\n',
    ".github/workflows/lint.yml": "name: lint\non: [push, pull_request]\njobs:\n  shellcheck:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: shellcheck install.sh\n",
}


def build_dotfiles(r, t):
    T = r.team
    T.commit("sam", t(400, "21:15"), "Initial dotfiles", files=DOTFILES)
    T.commit("sam", t(200, "22:05"), "nvim: switch to lazy.nvim", files={"nvim/init.lua": DOTFILES["nvim/init.lua"] + '\nlocal lazypath = vim.fn.stdpath("data") .. "/lazy/lazy.nvim"\nvim.opt.rtp:prepend(lazypath)\nrequire("lazy").setup("plugins")\n'})
    T.push("main")
    T.branch("tmux-config")
    T.commit("sam", t(32, "20:00"), "Add tmux config", files={"tmux.conf": "set -g mode-keys vi\nset -g mouse on\nset -g status-style 'bg=default fg=colour244'\nset -g base-index 1\n"})
    T.push("tmux-config")
    T.switch("main")
    T.merge_pr(2)
    T.branch("starship-prompt")
    T.commit("sam", t(6, "21:30"), "Switch prompt to starship", files={"starship.toml": 'add_newline = false\n\n[git_branch]\nformat = "[$branch]($style) "\n\n[directory]\ntruncation_length = 3\n',
                                                                      "zshrc": DOTFILES["zshrc"].replace("autoload -Uz vcs_info\nprecmd() { vcs_info }\nPROMPT='%F{cyan}%~%f ${vcs_info_msg_0_} %# '\n", 'eval "$(starship init zsh)"\n')})
    T.push("starship-prompt")
    T.switch("main")
    T.branch("dependabot/github_actions/actions/checkout-5")
    T.commit("dependabot", t(3, "05:12"), "Bump actions/checkout from 4 to 5", files={".github/workflows/lint.yml": DOTFILES[".github/workflows/lint.yml"].replace("actions/checkout@v4", "actions/checkout@v5")})
    T.push("dependabot/github_actions/actions/checkout-5")
    T.switch("main")

    L = r.clone()
    L.track("starship-prompt")
    r.last_used(t(6, "21:30"))


BUILDERS = {
    "web-shop": build_web_shop,
    "payments-api": build_payments_api,
    "infra-ansible": build_infra_ansible,
    "mobile-app": build_mobile_app,
    "design-system": build_design_system,
    "data-pipeline": build_data_pipeline,
}
