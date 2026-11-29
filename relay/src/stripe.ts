import { NotConfiguredError, type StripeApi } from "./services";

// The version the code was written against, not the account's default.
const API_VERSION = "2025-10-29.clover";
const MINUTE = 60_000;
const HEX = /^[0-9a-f]+$/;
const MAX_SIGNATURES = 3;

async function call<T>(env: Cloudflare.Env, method: "POST" | "DELETE", path: string, params: [string, string][] = []): Promise<T | undefined> {
  if (!env.STRIPE_SECRET_KEY) throw new NotConfiguredError("Stripe is not configured");
  const headers: Record<string, string> = { authorization: `Bearer ${env.STRIPE_SECRET_KEY}`, "stripe-version": API_VERSION };
  if (method === "POST") headers["content-type"] = "application/x-www-form-urlencoded";
  const res = await fetch(`${env.STRIPE_API_BASE ?? "https://api.stripe.com"}${path}`, {
    method,
    headers,
    body: method === "POST" ? new URLSearchParams(params) : undefined,
    signal: AbortSignal.timeout(15_000),
  });
  if (res.status === 404) return undefined;
  if (!res.ok) throw new Error(`stripe request failed: HTTP ${res.status}`);
  return (await res.json()) as T;
}

export const stripeApi: StripeApi = {
  async checkout(env, { account, price }) {
    const back = env.STRIPE_RETURN_URL ?? "https://alazy.app/alazy/plan";
    const made = await call<{ url: string }>(env, "POST", "/v1/checkout/sessions", [
      ["mode", "subscription"],
      ["line_items[0][price]", price],
      ["line_items[0][quantity]", "1"],
      ["client_reference_id", account],
      ["subscription_data[metadata][account]", account],
      ["success_url", `${back}?bought=1`],
      ["cancel_url", back],
    ]);
    if (!made?.url) throw new Error("stripe returned no checkout page");
    return { url: made.url };
  },
  async cancel(env, subscription) {
    await call(env, "DELETE", `/v1/subscriptions/${encodeURIComponent(subscription)}`);
  },
};

// Stripe-Signature is `t=<seconds>,v1=<hex>[,v1=<hex>...]`, an HMAC-SHA256 of `<t>.<raw body>`.
export async function verifySignature(body: string, header: string | null, secret: string, now: number, tolerance = 5 * MINUTE): Promise<boolean> {
  let stamp = NaN;
  const sigs: string[] = [];
  for (const part of (header ?? "").split(",")) {
    const [k, v] = part.split("=", 2);
    if (k === "t") stamp = Number(v);
    else if (k === "v1" && v && HEX.test(v) && sigs.length < MAX_SIGNATURES) sigs.push(v);
  }
  if (!Number.isFinite(stamp) || Math.abs(now - stamp * 1000) > tolerance || sigs.length === 0) return false;
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const signed = new TextEncoder().encode(`${stamp}.${body}`);
  let ok = false;
  // Every signature is checked, so the time taken does not say which one matched.
  for (const sig of sigs) {
    const bytes = Uint8Array.from(sig.match(/../g) ?? [], (h) => parseInt(h, 16));
    if (sig.length % 2 === 0 && (await crypto.subtle.verify("HMAC", key, bytes, signed))) ok = true;
  }
  return ok;
}
