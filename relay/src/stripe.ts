import { NotConfiguredError, type StripeApi, type StripeSubscription } from "./services";

// The version the code was written against, not the account's default.
const API_VERSION = "2025-10-29.clover";
const MINUTE = 60_000;
const HEX = /^[0-9a-f]+$/;
const MAX_SIGNATURES = 3;
const ENDED = ["canceled", "incomplete_expired"];

class StripeError extends Error {
  constructor(
    public status: number,
    public code?: string,
  ) {
    super(`stripe request failed: HTTP ${status}`);
  }
}

type Param = string | number | boolean | undefined | Param[] | { [key: string]: Param };

function encode(value: Param, key: string, out: URLSearchParams): void {
  if (value === undefined) return;
  if (Array.isArray(value)) value.forEach((v, i) => encode(v, `${key}[${i}]`, out));
  else if (typeof value === "object") for (const [k, v] of Object.entries(value)) encode(v, key ? `${key}[${k}]` : k, out);
  else out.append(key, String(value));
}

async function call<T>(env: Cloudflare.Env, method: "GET" | "POST" | "DELETE", path: string, params?: Param, idempotencyKey?: string): Promise<T> {
  if (!env.STRIPE_SECRET_KEY) throw new NotConfiguredError("Stripe is not configured");
  const body = new URLSearchParams();
  if (params) encode(params, "", body);
  const headers: Record<string, string> = { authorization: `Bearer ${env.STRIPE_SECRET_KEY}`, "stripe-version": API_VERSION };
  if (method === "POST") {
    headers["content-type"] = "application/x-www-form-urlencoded";
    headers["idempotency-key"] = idempotencyKey ?? crypto.randomUUID();
  }
  const res = await fetch(`https://api.stripe.com${path}${method === "GET" && params ? `?${body}` : ""}`, {
    method,
    headers,
    body: method === "POST" ? body : undefined,
    signal: AbortSignal.timeout(15_000),
  });
  if (!res.ok) throw new StripeError(res.status, ((await res.json().catch(() => null)) as { error?: { code?: string } } | null)?.error?.code);
  return (await res.json()) as T;
}

const missing = (e: unknown) => e instanceof StripeError && e.status === 404;
const idOf = (v: unknown) => (typeof v === "string" ? v : v && typeof v === "object" ? (v as { id?: string }).id : undefined);

interface Sub {
  id: string;
  status: string;
  latest_invoice?: unknown;
  metadata?: { account?: string };
}

async function subscriptionsOf(env: Cloudflare.Env, customer: string) {
  try {
    const subs = await call<{ data: Sub[] }>(env, "GET", "/v1/subscriptions", { customer, status: "all", limit: 10 });
    return subs.data;
  } catch (e) {
    if (missing(e)) return [];
    throw e;
  }
}

export const stripeApi: StripeApi = {
  async subscription(env, id) {
    try {
      return await call<StripeSubscription>(env, "GET", `/v1/subscriptions/${encodeURIComponent(id)}`);
    } catch (e) {
      if (missing(e)) return undefined;
      throw e;
    }
  },

  async customer(env, account) {
    // The same account gets the same customer, so a retry after a lost answer finds it.
    const made = await call<{ id: string }>(env, "POST", "/v1/customers", { metadata: { account } }, `customer-${account}`);
    return made.id;
  },

  async checkout(env, { account, customer, price }) {
    const back = env.STRIPE_RETURN_URL ?? "https://alazy.app/alazy/plan";
    // A Checkout page left open could be paid after another one, so only one stays open.
    const open = await call<{ data: { id: string }[] }>(env, "GET", "/v1/checkout/sessions", { customer, status: "open", limit: 10 });
    for (const s of open.data) await call(env, "POST", `/v1/checkout/sessions/${encodeURIComponent(s.id)}/expire`);
    // TODO: automatic_tax is left off. How HST is handled on direct Stripe sales is for Aytu to decide;
    // Lazy Collect adds sales tax on top of its price.
    const made = await call<{ url: string | null }>(env, "POST", "/v1/checkout/sessions", {
      mode: "subscription",
      customer,
      client_reference_id: account,
      line_items: [{ price, quantity: 1 }],
      subscription_data: { metadata: { account } },
      success_url: `${back}?bought=1`,
      cancel_url: back,
    });
    if (!made.url) throw new Error("stripe returned no checkout page");
    return { url: made.url };
  },

  async portal(env, customer) {
    const made = await call<{ url: string }>(env, "POST", "/v1/billing_portal/sessions", { customer, configuration: env.STRIPE_PORTAL_CONFIG, return_url: env.STRIPE_RETURN_URL ?? "https://alazy.app/alazy/plan" });
    return { url: made.url };
  },

  // The live status decides, not what we last heard: a subscription that is already over is left alone.
  async cancel(env, id, refund = false) {
    const path = `/v1/subscriptions/${encodeURIComponent(id)}`;
    let sub: Sub;
    try {
      sub = await call<Sub>(env, "GET", path);
    } catch (e) {
      if (missing(e)) return;
      throw e;
    }
    if (ENDED.includes(sub.status)) return;
    // The refund goes first: a failure then leaves the subscription alive, and the retry does both again.
    const invoice = idOf(sub.latest_invoice);
    if (refund && invoice && sub.status !== "trialing") {
      const paid = await call<{ data: { status: string; payment?: { payment_intent?: string | null } }[] }>(env, "GET", "/v1/invoice_payments", { invoice });
      const intent = paid.data.find((p) => p.status === "paid")?.payment?.payment_intent;
      if (intent) {
        await call(env, "POST", "/v1/refunds", { payment_intent: intent, metadata: { lazy_duplicate: "1" } }, `refund-${intent}`).catch((e) => {
          if (!(e instanceof StripeError && e.code === "charge_already_refunded")) throw e;
        });
      }
    }
    await call(env, "DELETE", path);
  },

  // Anything still billing the customer stops, then the customer goes, so no trace is left at Stripe.
  async dropCustomer(env, customer) {
    for (const s of await subscriptionsOf(env, customer)) await stripeApi.cancel(env, s.id);
    try {
      await call(env, "DELETE", `/v1/customers/${encodeURIComponent(customer)}`);
    } catch (e) {
      if (!missing(e)) throw e;
    }
  },

  async invoicePaid(env, invoice) {
    return (await call<{ status?: string }>(env, "GET", `/v1/invoices/${encodeURIComponent(invoice)}`)).status === "paid";
  },

  // charge -> payment intent -> the invoice it paid -> that invoice's subscription.
  async subscriptionOfCharge(env, charge) {
    try {
      const intent = idOf((await call<{ payment_intent?: unknown }>(env, "GET", `/v1/charges/${encodeURIComponent(charge)}`)).payment_intent);
      if (!intent) return undefined;
      const paid = await call<{ data: { invoice?: unknown }[] }>(env, "GET", "/v1/invoice_payments", { payment: { type: "payment_intent", payment_intent: intent } });
      const invoice = idOf(paid.data[0]?.invoice);
      if (!invoice) return undefined;
      const inv = await call<{ subscription?: unknown; parent?: { subscription_details?: { subscription?: unknown } } }>(env, "GET", `/v1/invoices/${encodeURIComponent(invoice)}`);
      const id = idOf(inv.parent?.subscription_details?.subscription) ?? idOf(inv.subscription);
      if (!id) return undefined;
      const sub = await call<Sub>(env, "GET", `/v1/subscriptions/${encodeURIComponent(id)}`);
      return { id: sub.id, status: sub.status, account: sub.metadata?.account };
    } catch (e) {
      if (missing(e)) return undefined;
      throw e;
    }
  },

  async refundedByUs(env, charge) {
    const refunds = await call<{ data: { metadata?: { lazy_duplicate?: string } }[] }>(env, "GET", "/v1/refunds", { charge, limit: 10 });
    return refunds.data.length > 0 && refunds.data.every((r) => r.metadata?.lazy_duplicate === "1");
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
