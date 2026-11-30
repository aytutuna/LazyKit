import { env, exports } from "cloudflare:workers";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { planApi } from "../src/plan";
import { PAST_DUE_GRACE } from "../src/account/entitlements";
import type { StripeApi } from "../src/services";
import { useServices } from "../src/services";
import { stripeApi } from "../src/stripe";
import { account, fakes, signUp, tweak, who } from "./helpers";

const PASSWORD = "correct horse battery";
const rpc = exports.AccountRpc;
const idOf = (token: string) => token.split(".")[0];
const ent = (id: string) => env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(id));
const held = (token: string) => rpc.entitlements(idOf(token));
const day = 86_400_000;
const SECRET = "whsec_test";
const MONTHLY = "price_test_monthly";
const YEARLY = "price_test_yearly";

let counter = 0;
const fresh = (p: string) => `${p}-${++counter}-${Math.random()}`;
const seconds = (ms: number) => Math.floor(ms / 1000) * 1000;

// A stand-in for Stripe that remembers what it was asked.
function fakeStripe() {
  const f = {
    customers: [] as string[],
    dropped: [] as string[],
    cancelled: [] as { id: string; refund: boolean }[],
    checkouts: [] as { account: string; customer: string; price: string }[],
    charges: {} as Record<string, { id: string; status: string; account?: string }>,
    ours: new Set<string>(),
    live: {} as Record<string, unknown>,
    failDrop: false,
    failCheckout: false,
  };
  const api: StripeApi = {
    subscription: async (_e, id) => f.live[id] as any,
    customer: async (_e, acct) => {
      const id = `cus_${acct}`;
      if (!f.customers.includes(id)) f.customers.push(id);
      return id;
    },
    checkout: async (_e, args) => {
      if (f.failCheckout) throw new Error("stripe down");
      f.checkouts.push(args);
      return { url: `https://checkout.test/${args.customer}/${args.price}` };
    },
    portal: async (_e, customer) => ({ url: `https://portal.test/${customer}` }),
    cancel: async (_e, id, refund = false) => void f.cancelled.push({ id, refund }),
    dropCustomer: async (_e, customer) => {
      if (f.failDrop) throw new Error("stripe down");
      f.dropped.push(customer);
    },
    subscriptionOfCharge: async (_e, charge) => f.charges[charge],
    refundedByUs: async (_e, charge) => f.ours.has(charge),
    invoicePaid: async (_e, invoice) => invoice.startsWith("in_paid"),
  };
  return { f, api };
}

async function sign(body: string, secret = SECRET, at = Date.now()) {
  const t = Math.floor(at / 1000);
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`${t}.${body}`)));
  return `t=${t},v1=${Array.from(mac, (b) => b.toString(16).padStart(2, "0")).join("")}`;
}

async function webhook(event: unknown, signature?: string, body = JSON.stringify(event)) {
  return exports.default.fetch("https://alazy.app/account/v1/stripe/webhook", {
    method: "POST",
    body,
    headers: { "Stripe-Signature": signature ?? (await sign(body)) },
  });
}

interface Opts {
  status?: string;
  end?: number;
  price?: string;
  customer?: string;
  created?: number;
  type?: string;
  metadata?: Record<string, string>;
  paid?: boolean;
}

const subscription = (accountId: string, sub: string, o: Opts = {}) => ({
  id: fresh("evt"),
  type: o.type ?? "customer.subscription.updated",
  created: Math.floor((o.created ?? Date.now()) / 1000),
  data: {
    object: {
      id: sub,
      status: o.status ?? "active",
      latest_invoice: o.paid === false ? "in_open_1" : "in_paid_1",
      customer: o.customer ?? `cus_${accountId}`,
      metadata: o.metadata ?? { account: accountId },
      items: { data: [{ current_period_end: Math.floor((o.end ?? Date.now() + 30 * day) / 1000), price: { id: o.price ?? MONTHLY } }] },
    },
  },
});

let stripe: ReturnType<typeof fakeStripe>;
beforeEach(() => {
  fakes();
  stripe = fakeStripe();
  tweak({ stripe: stripe.api });
});
afterEach(() => useServices());

const post = (path: string, body: unknown, token?: string) => account(path, "POST", body, token);

describe("checkout and the billing portal", () => {
  it("makes one customer per account and starts a checkout for it", async () => {
    const token = await signUp(who.email, PASSWORD);
    const res = await post("plan/checkout", { plan: "yearly" }, token);
    expect(await res.json()).toEqual({ url: `https://checkout.test/cus_${idOf(token)}/${YEARLY}` });
    await post("plan/checkout", { plan: "monthly" }, token);
    expect(stripe.f.customers).toEqual([`cus_${idOf(token)}`]);
    expect(await ent(idOf(token)).customer()).toBe(`cus_${idOf(token)}`);
    expect((await post("plan/checkout", { plan: "weekly" }, token)).status).toBe(400);
    expect((await post("plan/checkout", { plan: "monthly" })).status).toBe(401);
  });

  it("refuses a second checkout while the plan is held, from Stripe or a store, but not for the relay add-on", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = idOf(token);
    await ent(id).grant("relay", Date.now() + day, { key: fresh("k") });
    expect((await post("plan/checkout", { plan: "monthly" }, token)).status).toBe(200);
    await webhook(subscription(id, fresh("sub")));
    const again = await post("plan/checkout", { plan: "yearly" }, token);
    expect(again.status).toBe(409);
    const other = await signUp(who.other, PASSWORD);
    await ent(idOf(other)).grant("alazy", Date.now() + day, { key: fresh("store") });
    expect((await post("plan/checkout", { plan: "monthly" }, other)).status).toBe(409);
  });

  it("answers with a JSON error when Stripe fails, and says not configured without a key", async () => {
    const token = await signUp(who.email, PASSWORD);
    stripe.f.failCheckout = true;
    const failed = await post("plan/checkout", { plan: "monthly" }, token);
    expect(failed.status).toBe(502);
    expect(await failed.json()).toEqual({ error: "billing" });
    tweak({ stripe: stripeApi });
    expect((await post("plan/checkout", { plan: "monthly" }, token)).status).toBe(501);
  });

  it("opens the portal only for an account with a customer", async () => {
    const token = await signUp(who.email, PASSWORD);
    expect((await post("plan/portal", {}, token)).status).toBe(409);
    await post("plan/checkout", { plan: "monthly" }, token);
    expect(await (await post("plan/portal", {}, token)).json()).toEqual({ url: `https://portal.test/cus_${idOf(token)}` });
    expect((await post("plan/portal", {})).status).toBe(401);
  });

  it("has no portal without the Alazy portal configuration, rather than the account's default", async () => {
    const token = await signUp(who.email, PASSWORD);
    await post("plan/checkout", { plan: "monthly" }, token);
    const req = new Request("https://alazy.app/account/v1/plan/portal", { method: "POST", body: "{}", headers: { Authorization: `Bearer ${token}` } });
    const res = await planApi(req, { ...env, STRIPE_PORTAL_CONFIG: undefined } as Cloudflare.Env, "plan/portal");
    expect(res.status).toBe(501);
  });

  it("limits how many pages one account can ask for", async () => {
    const token = await signUp(who.email, PASSWORD);
    const codes: number[] = [];
    for (let i = 0; i < 12; i++) codes.push((await post("plan/checkout", { plan: "monthly" }, token)).status);
    expect(codes.slice(0, 10).every((c) => c === 200)).toBe(true);
    expect(codes.slice(10)).toEqual([429, 429]);
  });
});

describe("the webhook", () => {
  it("grants the plan on a signed subscription event and extends it on renewal", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const first = Date.now() + 30 * day;
    expect((await webhook(subscription(idOf(token), sub, { end: first }))).status).toBe(200);
    expect(await held(token)).toEqual({ alazy: seconds(first) });
    const next = first + 30 * day;
    await webhook(subscription(idOf(token), sub, { end: next }));
    expect(await held(token)).toEqual({ alazy: seconds(next) });
  });

  it("does nothing the second time the same event arrives", async () => {
    const token = await signUp(who.email, PASSWORD);
    const event = subscription(idOf(token), fresh("sub"));
    expect(await (await webhook(event)).json()).toEqual({ received: true });
    const before = await held(token);
    const again = await webhook(event);
    expect(await again.json()).toEqual({ duplicate: true });
    expect(await held(token)).toEqual(before);
  });

  it("refuses a bad, stale, future, tampered or missing signature", async () => {
    const token = await signUp(who.email, PASSWORD);
    const event = subscription(idOf(token), fresh("sub"));
    const body = JSON.stringify(event);
    expect((await webhook(event, await sign(body, "whsec_other"))).status).toBe(400);
    expect((await webhook(event, await sign(body, SECRET, Date.now() - 3_600_000))).status).toBe(400);
    expect((await webhook(event, await sign(body, SECRET, Date.now() + 3_600_000))).status).toBe(400);
    expect((await webhook(event, "")).status).toBe(400);
    // Signed for one body, delivered with another.
    const other = JSON.stringify({ ...event, id: "evt_other" });
    expect((await webhook(event, await sign(body), other)).status).toBe(400);
    expect(await held(token)).toEqual({});
  });

  it("accepts several signatures when one of them is valid", async () => {
    const token = await signUp(who.email, PASSWORD);
    const event = subscription(idOf(token), fresh("sub"));
    const body = JSON.stringify(event);
    const good = await sign(body);
    const t = /t=(\d+)/.exec(good)![1];
    const header = `t=${t},v1=${"0".repeat(64)},${good.split(",")[1]},v1=${"1".repeat(64)}`;
    expect((await webhook(event, header, body)).status).toBe(200);
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
  });

  it("ends the plan when the subscription is deleted, and a late update does not bring it back", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    await webhook(subscription(idOf(token), sub));
    await webhook(subscription(idOf(token), sub, { type: "customer.subscription.deleted" }));
    expect(await held(token)).toEqual({});
    await webhook(subscription(idOf(token), sub));
    expect(await held(token)).toEqual({});
  });

  it("takes back the grace of an unpaid subscription but takes the next payment on it", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const paidEnd = Date.now() + day;
    await webhook(subscription(idOf(token), sub, { end: paidEnd }));
    await webhook(subscription(idOf(token), sub, { status: "past_due", paid: false, created: Date.now() - day }));
    expect((await held(token)).alazy).toBeGreaterThan(paidEnd);
    await webhook(subscription(idOf(token), sub, { status: "unpaid", paid: false }));
    expect(await held(token)).toEqual({ alazy: seconds(paidEnd) });
    const end = Date.now() + 30 * day;
    await webhook(subscription(idOf(token), sub, { end }));
    expect(await held(token)).toEqual({ alazy: seconds(end) });
  });

  it("does not end a paid period when the subscription goes unpaid", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const end = Date.now() + 200 * day;
    await webhook(subscription(idOf(token), sub, { end }));
    await webhook(subscription(idOf(token), sub, { status: "unpaid", paid: false }));
    expect(await held(token)).toEqual({ alazy: seconds(end) });
  });

  it("gives a failed renewal seven days from the first failure, not the period Stripe moved ahead", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const paidEnd = Date.now() - 30 * 60_000;
    await webhook(subscription(idOf(token), sub, { end: paidEnd, created: paidEnd - 30 * day }));
    // Renewal: the period moves ahead while the subscription is still active and the invoice is open.
    const moved = Date.now() + 30 * day;
    await webhook(subscription(idOf(token), sub, { end: moved, paid: false, created: paidEnd }));
    expect(await held(token)).toEqual({});
    const failed = Date.now();
    await webhook(subscription(idOf(token), sub, { status: "past_due", end: moved, paid: false, created: failed }));
    expect(await held(token)).toEqual({ alazy: seconds(failed) + PAST_DUE_GRACE });
    // A retry's event comes later and does not move the start.
    await webhook(subscription(idOf(token), sub, { status: "past_due", end: moved, paid: false, created: failed + day }));
    expect(await held(token)).toEqual({ alazy: seconds(failed) + PAST_DUE_GRACE });
    // Paid at last: the whole period counts.
    await webhook(subscription(idOf(token), sub, { end: moved }));
    expect(await held(token)).toEqual({ alazy: seconds(moved) });
  });

  it("takes a renewal whose invoice is paid straight away", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    await webhook(subscription(idOf(token), sub, { end: Date.now() + 5 * day }));
    const next = Date.now() + 35 * day;
    await webhook(subscription(idOf(token), sub, { end: next }));
    expect(await held(token)).toEqual({ alazy: seconds(next) });
  });

  it("keeps a paid year when a mid-period invoice fails", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const end = Date.now() + 300 * day;
    await webhook(subscription(idOf(token), sub, { end, price: YEARLY }));
    await webhook(subscription(idOf(token), sub, { status: "past_due", paid: false, created: Date.now(), end, price: YEARLY }));
    expect(await held(token)).toEqual({ alazy: seconds(end) });
  });

  it("extends the plan when the renewal's invoice is paid after the period was announced", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const first = Date.now() + 2 * day;
    await webhook(subscription(idOf(token), sub, { end: first }));
    // At renewal: the new period arrives while the invoice is open.
    const next = first + 30 * day;
    await webhook(subscription(idOf(token), sub, { end: next, paid: false }));
    expect(await held(token)).toEqual({ alazy: seconds(first) });
    // An hour later the payment goes through and only the invoice says so.
    stripe.f.live[sub] = subscription(idOf(token), sub, { end: next }).data.object;
    const paid = { id: fresh("evt"), type: "invoice.paid", created: Math.floor(Date.now() / 1000), data: { object: { id: "in_paid_1", parent: { subscription_details: { subscription: sub } } } } };
    expect((await webhook(paid)).status).toBe(200);
    expect(await held(token)).toEqual({ alazy: seconds(next) });
    // The older kind of invoice names its subscription directly.
    const again = { ...paid, id: fresh("evt"), data: { object: { id: "in_paid_1", subscription: sub } } };
    expect((await webhook(again)).status).toBe(200);
    expect(await held(token)).toEqual({ alazy: seconds(next) });
  });

  it("ignores an invoice that belongs to no subscription or one Stripe no longer has", async () => {
    const token = await signUp(who.email, PASSWORD);
    for (const object of [{ id: "in_paid_x" }, { id: "in_paid_y", subscription: "sub_gone" }]) {
      expect((await webhook({ id: fresh("evt"), type: "invoice.paid", created: 1, data: { object } })).status).toBe(200);
    }
    expect(await held(token)).toEqual({});
  });

  it("grants nothing for a price it does not sell or no account", async () => {
    const token = await signUp(who.email, PASSWORD);
    await webhook(subscription(idOf(token), fresh("sub"), { price: "price_other" }));
    await webhook(subscription(idOf(token), fresh("sub"), { metadata: {} }));
    expect(await held(token)).toEqual({});
  });

  it("does not let one subscription pay for two accounts", async () => {
    const first = await signUp(who.email, PASSWORD);
    const second = await signUp(who.other, PASSWORD);
    const sub = fresh("sub");
    await webhook(subscription(idOf(first), sub));
    await webhook(subscription(idOf(second), sub));
    expect(await held(second)).toEqual({});
    expect(await held(first)).toEqual({ alazy: expect.any(Number) });
  });

  it("takes a renewal after the first tie ran out", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    await webhook(subscription(idOf(token), sub, { end: Date.now() + 2500 }));
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    await new Promise((r) => setTimeout(r, 2600));
    expect(await held(token)).toEqual({});
    const end = Date.now() + 30 * day;
    await webhook(subscription(idOf(token), sub, { end }));
    expect(await held(token)).toEqual({ alazy: seconds(end) });
  });
});

describe("a subscription for an account that is gone or going", () => {
  it("is stopped when its account no longer exists", async () => {
    const gone = "f".repeat(32);
    await webhook(subscription(gone, fresh("sub"), { customer: "cus_gone" }));
    expect(stripe.f.dropped).toEqual(["cus_gone"]);
    expect(await rpc.entitlements(gone)).toEqual({});
  });

  it("is stopped when a payment arrives after checkout and deletion", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = idOf(token);
    await post("plan/checkout", { plan: "monthly" }, token);
    expect((await account("me", "DELETE", { confirm: "delete" }, token)).status).toBe(200);
    expect(stripe.f.dropped).toEqual([`cus_${id}`]);
    stripe.f.dropped.length = 0;
    await webhook(subscription(id, fresh("sub")));
    expect(stripe.f.dropped).toEqual([`cus_${id}`]);
    expect(await rpc.entitlements(id)).toEqual({});
  });

  it("is stopped when its payment lands while the account is being deleted", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = idOf(token);
    await post("plan/checkout", { plan: "monthly" }, token);
    // The deletion has cleared the entitlements; the account itself is still there.
    await ent(id).erase();
    stripe.f.dropped.length = 0;
    await webhook(subscription(id, fresh("sub")));
    expect(await held(token)).toEqual({});
    expect(stripe.f.dropped).toEqual([`cus_${id}`]);
  });
});

describe("deleting an account that pays through Stripe", () => {
  it("deletes the customer with everything that bills it", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = idOf(token);
    await post("plan/checkout", { plan: "monthly" }, token);
    await webhook(subscription(id, fresh("sub")));
    const res = await account("me", "DELETE", { confirm: "delete" }, token);
    expect(((await res.json()) as any).deleted.apps.entitlements).toEqual({ plans: ["alazy"], stripeCustomerDeleted: true });
    expect(stripe.f.dropped).toEqual([`cus_${id}`]);
    expect(await held(token)).toEqual({});
    expect(await ent(id).customer()).toBeUndefined();
  });

  it("stays unfinished while Stripe cannot be reached, so the delete can be tried again", async () => {
    const token = await signUp(who.email, PASSWORD);
    await post("plan/checkout", { plan: "monthly" }, token);
    await webhook(subscription(idOf(token), fresh("sub")));
    stripe.f.failDrop = true;
    expect((await account("me", "DELETE", { confirm: "delete" }, token)).status).toBe(503);
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    // Sessions ended first, so the person signs in again and deletes again.
    expect((await account("me", "GET", undefined, token)).status).toBe(401);
    stripe.f.failDrop = false;
    const back = await post("signin", { email: who.email, password: PASSWORD, app: "alazy", device: "c".repeat(32) });
    const { token: again } = (await back.json()) as { token: string };
    expect((await account("me", "DELETE", { confirm: "delete" }, again)).status).toBe(200);
  });

  it("does not finish without the Stripe key while a customer is on record", async () => {
    const token = await signUp(who.email, PASSWORD);
    await post("plan/checkout", { plan: "monthly" }, token);
    tweak({ stripe: stripeApi });
    expect((await account("me", "DELETE", { confirm: "delete" }, token)).status).toBe(503);
    expect(await ent(idOf(token)).customer()).toBe(`cus_${idOf(token)}`);
  });

  it("is not held up by a store plan, which has no customer", async () => {
    const token = await signUp(who.email, PASSWORD);
    await ent(idOf(token)).grant("alazy", Date.now() + day, { key: fresh("store") });
    tweak({ stripe: stripeApi });
    expect((await account("me", "DELETE", { confirm: "delete" }, token)).status).toBe(200);
  });
});

describe("a second subscription", () => {
  it("is cancelled and refunded when the account already pays another way", async () => {
    const token = await signUp(who.email, PASSWORD);
    const store = fresh("store");
    await ent(idOf(token)).grant("alazy", Date.now() + 20 * day, { key: store });
    const sub = fresh("sub");
    await webhook(subscription(idOf(token), sub));
    expect(stripe.f.cancelled).toEqual([{ id: sub, refund: true }]);
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    // The cancelled one cannot come back through a later event.
    await webhook(subscription(idOf(token), sub, { end: Date.now() + 60 * day }));
    expect((await held(token)).alazy).toBeLessThan(Date.now() + 25 * day);
  });

  it("does not touch the renewal of a subscription that already pays", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    await webhook(subscription(idOf(token), sub));
    await ent(idOf(token)).grant("alazy", Date.now() + 90 * day, { key: fresh("store") });
    await webhook(subscription(idOf(token), sub, { end: Date.now() + 60 * day }));
    expect(stripe.f.cancelled).toEqual([]);
  });
});

describe("refunds and disputes", () => {
  const charge = (type: string, object: Record<string, unknown>) => ({ id: fresh("evt"), type, created: Math.floor(Date.now() / 1000), data: { object } });

  async function paying() {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    await webhook(subscription(idOf(token), sub));
    stripe.f.charges.ch_1 = { id: sub, status: "active", account: idOf(token) };
    return { token, sub };
  }

  it("ends the plan and cancels the subscription on a full refund", async () => {
    const { token, sub } = await paying();
    await webhook(charge("charge.refunded", { id: "ch_1", refunded: true }));
    expect(await held(token)).toEqual({});
    expect(stripe.f.cancelled).toEqual([{ id: sub, refund: false }]);
    await webhook(subscription(idOf(token), sub));
    expect(await held(token)).toEqual({});
  });

  it("leaves a partial refund alone", async () => {
    const { token } = await paying();
    await webhook(charge("charge.refunded", { id: "ch_1", refunded: false, amount: 1499, amount_refunded: 500 }));
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    expect(stripe.f.cancelled).toEqual([]);
  });

  it("ends the plan when the buyer disputes the charge", async () => {
    const { token, sub } = await paying();
    await webhook(charge("charge.dispute.created", { charge: "ch_1" }));
    expect(await held(token)).toEqual({});
    expect(stripe.f.cancelled.map((c) => c.id)).toEqual([sub]);
  });

  it("leaves a charge of another product on the Stripe account alone", async () => {
    const { token } = await paying();
    stripe.f.charges.ch_collect = { id: "sub_collect", status: "active" };
    await webhook(charge("charge.refunded", { id: "ch_collect", refunded: true }));
    await webhook(charge("charge.dispute.created", { charge: "ch_collect" }));
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    expect(stripe.f.cancelled).toEqual([]);
  });

  it("does not let the refund of a duplicate end the subscription that already pays", async () => {
    const { token, sub } = await paying();
    const duplicate = fresh("sub");
    await webhook(subscription(idOf(token), duplicate));
    expect(stripe.f.cancelled).toEqual([{ id: duplicate, refund: true }]);
    stripe.f.charges.ch_2 = { id: duplicate, status: "canceled", account: idOf(token) };
    await webhook(charge("charge.refunded", { id: "ch_2", refunded: true }));
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    expect(stripe.f.cancelled).toEqual([{ id: duplicate, refund: true }, { id: duplicate, refund: false }]);
    expect(stripe.f.cancelled.some((c) => c.id === sub)).toBe(false);
  });

  it("skips a refund this service made, even if the charge were matched to the paying subscription", async () => {
    const { token } = await paying();
    stripe.f.ours.add("ch_1");
    await webhook(charge("charge.refunded", { id: "ch_1", refunded: true }));
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    expect(stripe.f.cancelled).toEqual([]);
  });

  it("leaves the current subscription alone when an old invoice is refunded by hand", async () => {
    const { token } = await paying();
    stripe.f.charges.ch_old = { id: fresh("old"), status: "canceled", account: idOf(token) };
    await webhook(charge("charge.refunded", { id: "ch_old", refunded: true }));
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
  });
});

describe("the real Stripe client", () => {
  const live = { ...env, STRIPE_SECRET_KEY: "sk_test_x" } as Cloudflare.Env;
  const answer = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });

  afterEach(() => vi.restoreAllMocks());

  it("leaves a subscription that is already over alone", async () => {
    const calls: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      calls.push(`${init?.method} ${new URL(String(input instanceof Request ? input.url : input)).pathname}`);
      return answer(200, { id: "sub_1", status: "canceled" });
    });
    await stripeApi.cancel(live, "sub_1");
    expect(calls).toEqual(["GET /v1/subscriptions/sub_1"]);
  });

  it("deletes a live subscription, refunding first when asked, and then the customer", async () => {
    const calls: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const path = new URL(String(input instanceof Request ? input.url : input)).pathname;
      calls.push(`${init?.method} ${path}`);
      if (path === "/v1/subscriptions" && init?.method === "GET") return answer(200, { data: [{ id: "sub_1", status: "active", metadata: { account: "a" } }] });
      if (path === "/v1/subscriptions/sub_1" && init?.method === "GET") return answer(200, { id: "sub_1", status: "active", latest_invoice: "in_1" });
      if (path === "/v1/invoice_payments") return answer(200, { data: [{ status: "paid", payment: { payment_intent: "pi_1" } }] });
      return answer(200, {});
    });
    await stripeApi.cancel(live, "sub_1", true);
    expect(calls).toEqual(["GET /v1/subscriptions/sub_1", "GET /v1/invoice_payments", "POST /v1/refunds", "DELETE /v1/subscriptions/sub_1"]);
    calls.length = 0;
    await stripeApi.dropCustomer(live, "cus_1");
    expect(calls).toEqual(["GET /v1/subscriptions", "GET /v1/subscriptions/sub_1", "DELETE /v1/subscriptions/sub_1", "DELETE /v1/customers/cus_1"]);
  });

  it("finds the subscription of a charge through its invoice, and tags the refund of a duplicate", async () => {
    const calls: string[] = [];
    let refundBody = "";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input instanceof Request ? input.url : input));
      calls.push(`${init?.method} ${url.pathname}`);
      if (url.pathname === "/v1/charges/ch_1") return answer(200, { payment_intent: "pi_1" });
      if (url.pathname === "/v1/invoice_payments") {
        if (url.searchParams.has("payment[type]")) expect(url.searchParams.get("payment[payment_intent]")).toBe("pi_1");
        return answer(200, { data: [{ invoice: "in_1", status: "paid", payment: { payment_intent: "pi_1" } }] });
      }
      if (url.pathname === "/v1/invoices/in_1") return answer(200, { parent: { subscription_details: { subscription: "sub_1" } } });
      if (url.pathname === "/v1/subscriptions/sub_1" && init?.method === "GET") return answer(200, { id: "sub_1", status: "active", latest_invoice: "in_1", metadata: { account: "a" } });
      if (url.pathname === "/v1/refunds" && init?.method === "POST") refundBody = String(init.body);
      if (url.pathname === "/v1/refunds" && init?.method === "GET") return answer(200, { data: [{ metadata: { lazy_duplicate: "1" } }] });
      return answer(200, {});
    });
    expect(await stripeApi.subscriptionOfCharge(live, "ch_1")).toEqual({ id: "sub_1", status: "active", account: "a" });
    await stripeApi.cancel(live, "sub_1", true);
    expect(new URLSearchParams(refundBody).get("metadata[lazy_duplicate]")).toBe("1");
    expect(await stripeApi.refundedByUs(live, "ch_1")).toBe(true);
  });

  it("treats a customer that is already gone as done", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => answer(404, { error: { code: "resource_missing" } }));
    await stripeApi.dropCustomer(live, "cus_gone");
  });

  it("opens the portal with the Alazy configuration", async () => {
    let body = "";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (_i, init) => {
      body = String(init?.body);
      return answer(200, { url: "https://portal.test/x" });
    });
    await stripeApi.portal({ ...live, STRIPE_PORTAL_CONFIG: "bpc_alazy" } as Cloudflare.Env, "cus_1");
    expect(new URLSearchParams(body).get("configuration")).toBe("bpc_alazy");
  });

  it("does not set up the sessions without a key", async () => {
    await expect(stripeApi.customer(env, "a")).rejects.toThrow("not configured");
  });
});
