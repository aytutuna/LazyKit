import { readJson } from "./http";
import { purchaseKey } from "./purchase";
import { NotConfiguredError, ReceiptRejectedError, services, type Product, type Store, type StripeSubscription } from "./services";
import { accountService } from "./account/api";
import { PAST_DUE_GRACE, type Plan, entitlementOf } from "./account/entitlements";
import { RateLimiter } from "./ratelimit";
import { verifySignature } from "./stripe";

const ID = /^[0-9a-f]{32}$/;
const MAX_EVENT = 256 * 1024;
const EVENT_KEEP_MS = 7 * 86_400_000;
const LIVE = ["active", "trialing", "past_due"];
// Over for good. "unpaid" is not: it ends the time, and a later payment on the same subscription starts it again.
const DEAD = ["canceled", "incomplete_expired"];

// A Checkout or portal page is made at most this often per account.
const sessionLimit = new RateLimiter(10, 3_600_000);

const fail = (error: string, status: number) => Response.json({ error }, { status });

// Which product a store's own product id is, for the verifiers to call: the Alazy plan's two ids
// are set in the Worker's variables, and the relay add-on's where one is.
export function productOf(env: Cloudflare.Env, id: string): Product | undefined {
  if (id === (env.ALAZY_MONTHLY_ID ?? "com.alazy.alazy.plan.monthly")) return "alazy-monthly";
  if (id === (env.ALAZY_YEARLY_ID ?? "com.alazy.alazy.plan.yearly")) return "alazy-yearly";
  if (env.RELAY_PRODUCT_ID && id === env.RELAY_PRODUCT_ID) return "relay";
  return undefined;
}

export const planOf = (product: Product): Plan => (product === "relay" ? "relay" : "alazy");

const quotaOf = (env: Cloudflare.Env, account: string) => env.QUOTAS.get(env.QUOTAS.idFromName(account));

// The account service's purchase routes, under /account/v1/. Receipts and checkout need a session;
// the store notices and Stripe's webhook prove themselves by signature.
export async function planApi(req: Request, env: Cloudflare.Env, path: string): Promise<Response> {
  if (path === "stripe/webhook") return req.method === "POST" ? stripeWebhook(req, env) : fail("method not allowed", 405);
  const hook = /^store\/(apple|google)$/.exec(path);
  if (hook) return req.method === "POST" ? storeNotice(req, env, hook[1] as Store) : fail("method not allowed", 405);

  const s = await accountService(env).session(req.headers.get("Authorization"));
  if (!s) return fail("sign in", 401);
  const entitlements = () => entitlementOf(env, s.account).get();

  if (path === "plan") {
    if (req.method !== "GET") return fail("method not allowed", 405);
    // The token the stores must carry as the buyer's account id (Apple's appAccountToken, Google's obfuscatedAccountId).
    return Response.json({ accountToken: (await quotaOf(env, s.account).status()).accountToken, entitlements: await entitlements() });
  }
  if (req.method !== "POST") return fail("method not allowed", 405);
  const body = (await readJson(req)) ?? {};

  if (path === "plan/receipt") {
    const { store, receipt } = body;
    if (store !== "apple" && store !== "google" && store !== "microsoft") return fail("bad store", 400);
    if (typeof receipt !== "string" || receipt.length === 0) return fail("bad receipt", 400);
    const r = await quotaOf(env, s.account).buy(store, receipt);
    if (r === "not-configured") return fail("not configured", 501);
    if (r === "rejected") return fail("receipt rejected", 422);
    if (r === "bound") return fail("purchase belongs to another account", 409);
    return Response.json({ entitlements: await entitlements() });
  }

  if (path === "plan/checkout" || path === "plan/portal") {
    if (!sessionLimit.allow(s.account)) return Response.json({ error: "slow down" }, { status: 429, headers: { "Retry-After": "3600" } });
    const ent = entitlementOf(env, s.account);
    try {
      if (path === "plan/portal") {
        // The account's default portal is another product's, so without its own configuration there is no portal.
        if (!env.STRIPE_PORTAL_CONFIG) return fail("not configured", 501);
        const customer = await ent.customer();
        return customer ? Response.json(await services().stripe.portal(env, customer)) : fail("no billing", 409);
      }
      if (body.plan !== "monthly" && body.plan !== "yearly") return fail("bad plan", 400);
      const price = body.plan === "monthly" ? env.STRIPE_PRICE_MONTHLY : env.STRIPE_PRICE_YEARLY;
      if (!price) return fail("not configured", 501);
      // Whoever already holds the plan, from a store or Stripe, changes it there; a second one would bill twice.
      if ((await ent.get()).alazy) return fail("subscribed", 409);
      let customer = await ent.customer();
      if (!customer) {
        customer = await services().stripe.customer(env, s.account);
        if (!(await ent.setCustomer(customer))) return fail("account is being deleted", 409);
      }
      return Response.json(await services().stripe.checkout(env, { account: s.account, customer, price }));
    } catch (e) {
      if (e instanceof NotConfiguredError) return fail("not configured", 501);
      console.error("stripe call failed", e instanceof Error ? e.message : "error");
      return fail("billing", 502);
    }
  }
  return fail("not found", 404);
}

async function storeNotice(req: Request, env: Cloudflare.Env, store: Store): Promise<Response> {
  const raw = await rawBody(req);
  if (raw === undefined) return fail("bad body", 400);
  try {
    const verifier = services().verifier;
    if (!verifier.notification) throw new NotConfiguredError(`${store} notices are not configured`);
    const e = await verifier.notification(store, raw, env, req.headers.get("Authorization"));
    const seen = e.id ? env.SPENT.get(env.SPENT.idFromName(`store notice ${store} ${e.id}`)) : undefined;
    if (seen && (await seen.has())) return new Response(null, { status: 204 });
    const owner = env.PURCHASES.get(env.PURCHASES.idFromName(await purchaseKey(store, e.purchase)));
    if (e.kind === "revoked") await owner.revoke();
    else if (typeof e.until === "number") await owner.renew(e.until);
    await seen?.take(Date.now() + EVENT_KEEP_MS);
    return new Response(null, { status: 204 });
  } catch (err) {
    if (err instanceof NotConfiguredError) return fail("not configured", 501);
    if (err instanceof ReceiptRejectedError) return fail("notice rejected", 422);
    throw err;
  }
}

async function rawBody(req: Request): Promise<string | undefined> {
  if (Number(req.headers.get("Content-Length") ?? 0) > MAX_EVENT) return undefined;
  const raw = await req.text();
  return raw.length > MAX_EVENT ? undefined : raw;
}

interface StripeObject extends StripeSubscription {
  charge?: string;
  refunded?: boolean;
  subscription?: string | { id?: string };
  parent?: { subscription_details?: { subscription?: string | { id?: string } } };
}

// Subscription events carry everything: the account (set on the subscription at checkout), the
// price, the status and the end of the paid period. Each is applied whole, so a replay or an event
// out of order changes nothing: a plan only runs longer, and a cancelled subscription stays so.
async function stripeWebhook(req: Request, env: Cloudflare.Env): Promise<Response> {
  if (!env.STRIPE_WEBHOOK_SECRET) return fail("not configured", 501);
  const raw = await rawBody(req);
  if (raw === undefined) return fail("bad body", 400);
  if (!(await verifySignature(raw, req.headers.get("Stripe-Signature"), env.STRIPE_WEBHOOK_SECRET, Date.now()))) return fail("bad signature", 400);
  let event: { id?: unknown; type?: unknown; created?: unknown; data?: { object?: StripeObject } };
  try {
    event = JSON.parse(raw);
  } catch {
    return fail("bad body", 400);
  }
  if (typeof event.id !== "string" || typeof event.type !== "string") return fail("bad body", 400);
  const seen = env.SPENT.get(env.SPENT.idFromName(`stripe event ${event.id}`));
  if (await seen.has()) return Response.json({ duplicate: true });

  const object = event.data?.object ?? {};
  const at = typeof event.created === "number" ? event.created * 1000 : Date.now();
  if (event.type.startsWith("customer.subscription.")) await subscription(env, event.type, object, at);
  else if (event.type === "invoice.paid") await invoicePaid(env, object, at);
  else if (event.type === "charge.refunded" && object.refunded) await giveBack(env, object.id, true);
  else if (event.type === "charge.dispute.created" && typeof object.charge === "string") await giveBack(env, object.charge);
  await seen.take(Date.now() + EVENT_KEEP_MS);
  return Response.json({ received: true });
}

const customerOf = (c: StripeObject["customer"]) => (typeof c === "string" ? c : c?.id);

// A full refund or a dispute ends the plan of the one subscription the charge paid for, and cancels
// it at Stripe. A charge of another subscription of the account (an old invoice refunded by hand), or
// of another product on the same Stripe account (no account in its metadata), is left alone, and so
// is a refund this service made itself when it gave a duplicate back.
async function giveBack(env: Cloudflare.Env, charge: string | undefined, ours = false): Promise<void> {
  if (!charge) return;
  if (ours && (await services().stripe.refundedByUs(env, charge))) return;
  const sub = await services().stripe.subscriptionOfCharge(env, charge);
  if (!sub?.account || !ID.test(sub.account)) return;
  await env.PURCHASES.get(env.PURCHASES.idFromName(await purchaseKey("stripe", sub.id))).revoke();
  await services().stripe.cancel(env, sub.id);
}

// A renewal is announced while its invoice is still open, and nothing says so again when it is paid
// except the invoice: the subscription is read as Stripe has it now and run like an update.
async function invoicePaid(env: Cloudflare.Env, invoice: StripeObject, at: number): Promise<void> {
  const ref = invoice.parent?.subscription_details?.subscription ?? invoice.subscription;
  const id = typeof ref === "string" ? ref : ref?.id;
  if (!id) return;
  const sub = await services().stripe.subscription(env, id);
  if (sub) await subscription(env, "customer.subscription.updated", sub, at);
}

async function subscription(env: Cloudflare.Env, type: string, sub: StripeObject, at: number): Promise<void> {
  if (!sub.id) return;
  const key = await purchaseKey("stripe", sub.id);
  const owner = env.PURCHASES.get(env.PURCHASES.idFromName(key));
  if (type === "customer.subscription.deleted" || DEAD.includes(sub.status ?? "")) return owner.revoke();

  const account = sub.metadata?.account;
  if (!account || !ID.test(account)) return;
  const ent = entitlementOf(env, account);
  // Unpaid takes back the grace of a failed renewal, not time that was paid for.
  if (sub.status === "unpaid") return owner.cap(await ent.end(key));
  if (!LIVE.includes(sub.status ?? "")) return;

  const item = sub.items?.data?.[0];
  const price = item?.price?.id;
  const known = price && (price === env.STRIPE_PRICE_MONTHLY || price === env.STRIPE_PRICE_YEARLY);
  const end = (item?.current_period_end ?? sub.current_period_end ?? 0) * 1000;
  if (!known || !end) return;
  const failed = sub.status === "past_due";
  // At renewal Stripe moves the period ahead and says so while the subscription is still active,
  // before the payment has gone through. A period counts only once its invoice is paid.
  const invoice = typeof sub.latest_invoice === "string" ? sub.latest_invoice : sub.latest_invoice?.id;
  if (!failed && !(invoice && (await services().stripe.invoicePaid(env, invoice)))) return;
  const customer = customerOf(sub.customer);
  // A subscription that outlived its account is stopped, not left billing a person who is gone.
  const stop = async () => {
    await owner.revoke();
    if (customer) await services().stripe.dropCustomer(env, customer);
    else await services().stripe.cancel(env, sub.id!);
  };
  if (!(await env.ACCOUNTS.get(env.ACCOUNTS.idFromName(account)).exists())) return stop();
  // A second subscription for an account that already pays another way is cancelled and given back.
  if (!(await ent.tied(key)) && (await ent.holdsOther("alazy", key))) {
    await owner.revoke();
    return services().stripe.cancel(env, sub.id, true);
  }

  if (failed) {
    // Seven days from the first failure, and never less than what was already paid: a failed
    // mid-period invoice cannot cut a paid year short.
    const until = (await ent.failedSince(key, at)) + PAST_DUE_GRACE;
    if (!(await owner.bind(account, until))) return;
    if (!(await ent.grant("alazy", until, { key, grace: true }))) return stop();
    return;
  }
  if (!(await owner.bind(account, end))) return;
  await ent.recovered(key);
  // The account may have been deleted while this ran.
  if (!(await ent.grant("alazy", end, { key }))) return stop();
}
