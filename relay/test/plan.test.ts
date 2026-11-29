import { env, exports } from "cloudflare:workers";
import { runInDurableObject } from "cloudflare:test";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { productOf } from "../src/plan";
import { accountHash, purchaseKey } from "../src/purchase";
import { stripeApi } from "../src/stripe";
import { WEEKLY_CAP } from "../src/group";
import { ReceiptRejectedError, useServices, type Product, type StoreEvent } from "../src/services";
import { account, fakes, signUp, tweak, who } from "./helpers";

const PASSWORD = "correct horse battery";
const rpc = exports.AccountRpc;
const idOf = (token: string) => token.split(".")[0];
const quotaOf = (id: string) => env.QUOTAS.get(env.QUOTAS.idFromName(id));
const hour = 3_600_000;
const day = 24 * hour;

let counter = 0;
const fresh = (p: string) => `${p}-${++counter}-${Math.random()}`;

// The verifier says what the receipt text asks for: "<purchase>|<product>|<until>".
function storeFakes() {
  fakes({
    verifier: {
      verify: async (_store, receipt) => {
        const [purchase, product, until] = receipt.split("|");
        return { purchase, product: product as Product, until: Number(until) };
      },
      notification: async (_store, body) => {
        if (body === "forged") throw new ReceiptRejectedError("bad signature");
        const [purchase, kind, until] = body.split("|");
        return { purchase, kind: kind as "revoked" | "renewed", until: until ? Number(until) : undefined } satisfies StoreEvent;
      },
    },
  });
}

const post = (path: string, body: unknown, token?: string, headers: Record<string, string> = {}) =>
  account(path, "POST", body, token, headers);
const receipt = (token: string, text: string, store = "apple") => post("plan/receipt", { store, receipt: text }, token);
const notice = (store: string, body: string) => exports.default.fetch(`https://alazy.app/account/v1/store/${store}`, { method: "POST", body });
const held = async (token: string) => rpc.entitlements(idOf(token));

beforeEach(() => storeFakes());
afterEach(() => useServices());

describe("buying the Alazy plan with a store receipt", () => {
  it("names the product ids and keeps the relay add-on apart", () => {
    expect(productOf(env, "com.alazy.alazy.plan.monthly")).toBe("alazy-monthly");
    expect(productOf(env, "com.alazy.alazy.plan.yearly")).toBe("alazy-yearly");
    expect(productOf(env, "something.else")).toBeUndefined();
  });

  it("grants the plan for a monthly receipt", async () => {
    const token = await signUp(who.email, PASSWORD);
    const until = Date.now() + 31 * day;
    const res = await receipt(token, `${fresh("m")}|alazy-monthly|${until}`);
    expect(res.status).toBe(200);
    expect(((await res.json()) as any).entitlements).toEqual({ alazy: until });
    expect(await held(token)).toEqual({ alazy: until });
  });

  it("grants the plan for a yearly receipt", async () => {
    const token = await signUp(who.email, PASSWORD);
    const until = Date.now() + 366 * day;
    await receipt(token, `${fresh("y")}|alazy-yearly|${until}`, "google");
    expect(await held(token)).toEqual({ alazy: until });
  });

  it("keeps the add-on and the plan as separate times", async () => {
    const token = await signUp(who.email, PASSWORD);
    const a = Date.now() + 10 * day;
    const r = Date.now() + 5 * day;
    await receipt(token, `${fresh("a")}|alazy-monthly|${a}`);
    await receipt(token, `${fresh("r")}|relay|${r}`);
    expect(await held(token)).toEqual({ alazy: a, relay: r });
  });

  it("serves the account token the stores must carry, and the plan held", async () => {
    const token = await signUp(who.email, PASSWORD);
    const res = await account("plan", "GET", undefined, token);
    const body = (await res.json()) as any;
    expect(body.accountToken).toMatch(/^[0-9a-f-]{36}$/);
    expect(body.entitlements).toEqual({});
    expect((await account("plan", "GET")).status).toBe(401);
    expect((await receipt("", "x|relay|1")).status).toBe(401);
  });

  it("refuses a bad store, an empty receipt and an unconfigured verifier", async () => {
    const token = await signUp(who.email, PASSWORD);
    expect((await post("plan/receipt", { store: "nope", receipt: "x" }, token)).status).toBe(400);
    expect((await post("plan/receipt", { store: "apple", receipt: "" }, token)).status).toBe(400);
    useServices();
    expect((await receipt(token, "x|relay|1")).status).toBe(501);
  });
});

describe("renewals", () => {
  it("runs longer when the same receipt comes back with a later time", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("renew");
    const first = Date.now() + 30 * day;
    const second = first + 30 * day;
    await receipt(token, `${id}|alazy-monthly|${first}`);
    await receipt(token, `${id}|alazy-monthly|${second}`);
    expect(await held(token)).toEqual({ alazy: second });
    // An older receipt arriving late changes nothing.
    await receipt(token, `${id}|alazy-monthly|${first}`);
    expect(await held(token)).toEqual({ alazy: second });
  });

  it("runs longer on the store's renewal notice, without the app being opened", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("notice");
    const first = Date.now() + 30 * day;
    const second = first + 30 * day;
    await receipt(token, `${id}|alazy-monthly|${first}`);
    expect((await notice("apple", `${id}|renewed|${second}`)).status).toBe(204);
    expect(await held(token)).toEqual({ alazy: second });
  });

  it("ignores a renewal notice for a purchase no account holds", async () => {
    const id = fresh("stray");
    expect((await notice("google", `${id}|renewed|${Date.now() + day}`)).status).toBe(204);
    const owner = env.PURCHASES.get(env.PURCHASES.idFromName(await purchaseKey("google", id)));
    expect(await owner.state()).toBeUndefined();
  });

  it("lapses by itself when the paid time ends", async () => {
    const token = await signUp(who.email, PASSWORD);
    await receipt(token, `${fresh("lapse")}|alazy-monthly|${Date.now() + 1500}`);
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    await new Promise((r) => setTimeout(r, 1600));
    expect(await held(token)).toEqual({});
  });
});

describe("refunds and revocations", () => {
  it("end the plan, and the same receipt cannot buy it back", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("refund");
    const until = Date.now() + 30 * day;
    await receipt(token, `${id}|alazy-monthly|${until}`);
    expect((await notice("apple", `${id}|revoked`)).status).toBe(204);
    expect(await held(token)).toEqual({});
    expect((await receipt(token, `${id}|alazy-monthly|${until}`)).status).toBe(422);
    expect(await held(token)).toEqual({});
  });

  it("ends only the refunded purchase", async () => {
    const token = await signUp(who.email, PASSWORD);
    const gone = fresh("gone");
    const kept = fresh("kept");
    const r = Date.now() + 5 * day;
    await receipt(token, `${gone}|alazy-yearly|${Date.now() + 300 * day}`);
    await receipt(token, `${kept}|relay|${r}`);
    await notice("apple", `${gone}|revoked`);
    expect(await held(token)).toEqual({ relay: r });
  });

  it("is remembered when the refund notice comes before the receipt", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("early");
    await notice("google", `${id}|revoked`);
    expect((await receipt(token, `${id}|alazy-monthly|${Date.now() + day}`, "google")).status).toBe(422);
    expect(await held(token)).toEqual({});
  });

  it("refuses a notice with a bad signature or from a store with no check", async () => {
    expect((await notice("apple", "forged")).status).toBe(422);
    expect((await notice("microsoft", "x|revoked")).status).toBe(404);
    useServices();
    expect((await notice("apple", "x|revoked")).status).toBe(501);
  });
});

describe("one receipt pays for one account", () => {
  it("is refused for a second account, and the second gets nothing", async () => {
    const first = await signUp(who.email, PASSWORD);
    const second = await signUp(who.other, PASSWORD);
    const id = fresh("shared");
    const until = Date.now() + 30 * day;
    expect((await receipt(first, `${id}|alazy-monthly|${until}`)).status).toBe(200);
    expect((await receipt(second, `${id}|alazy-monthly|${until}`)).status).toBe(409);
    expect(await held(second)).toEqual({});
    expect(await held(first)).toEqual({ alazy: until });
  });

  it("keeps only hashes of the purchase and the account", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("hashed");
    await receipt(token, `${id}|alazy-monthly|${Date.now() + day}`);
    const owner = env.PURCHASES.get(env.PURCHASES.idFromName(await purchaseKey("apple", id)));
    await runInDurableObject(owner, async (_o, state) => {
      const kept = (await state.storage.get("bound")) as { account: string };
      expect(kept.account).toMatch(/^[0-9a-f]{64}$/);
      expect(JSON.stringify(kept)).not.toContain(idOf(token));
    });
  });
});

describe("the plan and the relay cap", () => {
  it("lifts the weekly cap while it runs and puts it back when refunded", async () => {
    const token = await signUp(who.email, PASSWORD);
    const q = quotaOf(idOf(token));
    const id = fresh("cap");
    await q.record(WEEKLY_CAP + 5);
    expect((await q.status()).capped).toBe(true);
    await receipt(token, `${id}|alazy-monthly|${Date.now() + 30 * day}`);
    const lifted = await q.status();
    expect(lifted.capped).toBe(false);
    expect(lifted.paid).toBe(true);
    expect(await q.record(1)).toBe(true);
    await notice("apple", `${id}|revoked`);
    expect((await q.status()).capped).toBe(true);
    expect(await q.record(1)).toBe(false);
  });
});

describe("paying through Stripe", () => {
  const SECRET = "whsec_test";
  const MONTHLY = "price_test_monthly";
  const YEARLY = "price_test_yearly";
  const cancelled: string[] = [];

  beforeEach(() => {
    cancelled.length = 0;
    tweak({
      stripe: {
        checkout: async (_env, args) => ({ url: `https://checkout.test/${args.account}/${args.price}` }),
        cancel: async (_env, sub) => void cancelled.push(sub),
      },
    });
  });

  async function sign(body: string, secret = SECRET, at = Date.now()) {
    const t = Math.floor(at / 1000);
    const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`${t}.${body}`)));
    return `t=${t},v1=${Array.from(mac, (b) => b.toString(16).padStart(2, "0")).join("")}`;
  }

  async function webhook(event: unknown, over: { signature?: string } = {}) {
    const body = JSON.stringify(event);
    return exports.default.fetch("https://alazy.app/account/v1/stripe/webhook", {
      method: "POST",
      body,
      headers: { "Stripe-Signature": over.signature ?? (await sign(body)) },
    });
  }

  const subscription = (accountId: string, sub: string, over: Record<string, unknown> = {}, end = Date.now() + 30 * day, price = MONTHLY) => ({
    id: fresh("evt"),
    type: "customer.subscription.updated",
    data: { object: { id: sub, status: "active", metadata: { account: accountId }, items: { data: [{ current_period_end: Math.floor(end / 1000), price: { id: price } }] }, ...over } },
  });

  it("starts a checkout for the signed-in account", async () => {
    const token = await signUp(who.email, PASSWORD);
    const res = await post("plan/checkout", { plan: "yearly" }, token);
    expect(await res.json()).toEqual({ url: `https://checkout.test/${idOf(token)}/${YEARLY}` });
    expect((await post("plan/checkout", { plan: "weekly" }, token)).status).toBe(400);
    expect((await post("plan/checkout", { plan: "monthly" })).status).toBe(401);
  });

  it("says not configured while no Stripe key is set", async () => {
    const token = await signUp(who.email, PASSWORD);
    tweak({ stripe: stripeApi });
    expect((await post("plan/checkout", { plan: "monthly" }, token)).status).toBe(501);
  });

  it("grants the plan on a signed subscription event and extends it on renewal", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const first = Date.now() + 30 * day;
    expect((await webhook(subscription(idOf(token), sub, {}, first))).status).toBe(200);
    expect(await held(token)).toEqual({ alazy: Math.floor(first / 1000) * 1000 });
    const next = first + 30 * day;
    await webhook(subscription(idOf(token), sub, {}, next));
    expect(await held(token)).toEqual({ alazy: Math.floor(next / 1000) * 1000 });
  });

  it("does nothing the second time the same event arrives", async () => {
    const token = await signUp(who.email, PASSWORD);
    const event = subscription(idOf(token), fresh("sub"));
    expect(await (await webhook(event)).json()).toEqual({ received: true });
    const before = await held(token);
    const again = await webhook(event);
    expect(again.status).toBe(200);
    expect(await again.json()).toEqual({ duplicate: true });
    expect(await held(token)).toEqual(before);
  });

  it("refuses a bad, stale or missing signature", async () => {
    const token = await signUp(who.email, PASSWORD);
    const event = subscription(idOf(token), fresh("sub"));
    const body = JSON.stringify(event);
    expect((await webhook(event, { signature: await sign(body, "whsec_other") })).status).toBe(400);
    expect((await webhook(event, { signature: await sign(body, SECRET, Date.now() - 3_600_000) })).status).toBe(400);
    expect((await webhook(event, { signature: "" })).status).toBe(400);
    expect(await held(token)).toEqual({});
  });

  it("ends the plan when the subscription is deleted or goes unpaid, and a late update does not bring it back", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    const live = subscription(idOf(token), sub);
    await webhook(live);
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
    await webhook({ ...subscription(idOf(token), sub), type: "customer.subscription.deleted" });
    expect(await held(token)).toEqual({});
    await webhook(subscription(idOf(token), sub));
    expect(await held(token)).toEqual({});
    const other = fresh("sub");
    await webhook(subscription(idOf(token), other));
    await webhook(subscription(idOf(token), other, { status: "unpaid" }));
    expect(await held(token)).toEqual({});
  });

  it("keeps the plan through a failed payment until the paid period ends", async () => {
    const token = await signUp(who.email, PASSWORD);
    await webhook(subscription(idOf(token), fresh("sub"), { status: "past_due" }));
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
  });

  it("grants nothing for a price it does not sell, an account that is gone or no account", async () => {
    const token = await signUp(who.email, PASSWORD);
    await webhook(subscription(idOf(token), fresh("sub"), {}, Date.now() + day, "price_other"));
    await webhook(subscription("f".repeat(32), fresh("sub")));
    await webhook(subscription(idOf(token), fresh("sub"), { metadata: {} }));
    expect(await held(token)).toEqual({});
    expect(await held("f".repeat(32))).toEqual({});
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

  it("is cancelled in Stripe when the account is deleted", async () => {
    const token = await signUp(who.email, PASSWORD);
    const sub = fresh("sub");
    await webhook(subscription(idOf(token), sub));
    const res = await account("me", "DELETE", { confirm: "delete" }, token);
    expect(res.status).toBe(200);
    expect(((await res.json()) as any).deleted.apps.entitlements).toEqual({ plans: ["alazy"], subscriptionsCancelled: 1 });
    expect(cancelled).toEqual([sub]);
    expect(await held(token)).toEqual({});
  });

  it("keeps the account when Stripe cannot cancel, so the delete can be tried again", async () => {
    const token = await signUp(who.email, PASSWORD);
    await webhook(subscription(idOf(token), fresh("sub")));
    tweak({ stripe: { checkout: async () => ({ url: "" }), cancel: async () => { throw new Error("stripe down"); } } });
    expect((await account("me", "DELETE", { confirm: "delete" }, token)).status).toBe(503);
    expect(await held(token)).toEqual({ alazy: expect.any(Number) });
  });
});

describe("export and deletion", () => {
  it("export lists the plan, and deletion removes its records but leaves only the purchase hash", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("erase");
    const until = Date.now() + 30 * day;
    await receipt(token, `${id}|alazy-yearly|${until}`);
    const exported = (await (await account("export", "GET", undefined, token)).json()) as any;
    expect(exported.apps.entitlements).toEqual({ alazy: until });

    const res = await account("me", "DELETE", { confirm: "delete" }, token);
    expect(res.status).toBe(200);
    expect(((await res.json()) as any).deleted.apps.entitlements).toEqual({ plans: ["alazy"] });
    expect(await held(token)).toEqual({});
    await runInDurableObject(env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(idOf(token))), async (_o, state) => expect([...(await state.storage.list())]).toEqual([]));

    const owner = env.PURCHASES.get(env.PURCHASES.idFromName(await purchaseKey("apple", id)));
    await runInDurableObject(owner, async (_o, state) => {
      expect(JSON.stringify([...(await state.storage.list())])).not.toContain(idOf(token));
    });
    // The receipt cannot be used again by a new account while its time runs.
    const other = await signUp(who.other, PASSWORD);
    expect((await receipt(other, `${id}|alazy-yearly|${until}`)).status).toBe(409);
  });
});

describe("a purchase that lapsed and was bound again", () => {
  it("pays for the new account only, never for the first one", async () => {
    const first = await signUp(who.email, PASSWORD);
    const second = await signUp(who.other, PASSWORD);
    const id = fresh("rebound");
    await receipt(first, `${id}|alazy-monthly|${Date.now() + 800}`);
    expect(await held(first)).toEqual({ alazy: expect.any(Number) });
    await new Promise((r) => setTimeout(r, 900));
    const later = Date.now() + 30 * day;
    expect((await receipt(second, `${id}|alazy-monthly|${later}`)).status).toBe(200);
    // The first account's alarm may not have run yet: its tie is still stored when the purchase is bound again.
    const key = await purchaseKey("apple", id);
    await runInDurableObject(env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(idOf(first))), async (_o, state) => {
      await state.storage.put("k", { [key]: { plan: "alazy", until: Date.now() - 100 } });
    });
    expect(await held(second)).toEqual({ alazy: later });
    expect(await held(first)).toEqual({});
  });

  it("drops a lapsed tie when the entitlements are read, not only when a grant is made", async () => {
    const token = await signUp(who.email, PASSWORD);
    await receipt(token, `${fresh("prune")}|alazy-monthly|${Date.now() + 500}`);
    await new Promise((r) => setTimeout(r, 600));
    expect(await held(token)).toEqual({});
    await runInDurableObject(env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(idOf(token))), async (_o, state) => {
      expect(Object.keys((await state.storage.get("k")) ?? {})).toEqual([]);
    });
  });
});

describe("the purchase hashes", () => {
  it("keep the exact bytes they were first made from", async () => {
    expect(await purchaseKey("apple", "abc")).toBe("ce41b37771ea24f93b56b702e92013ffd7f351fa67f104f2bdef4fb42db0d1ed");
    expect(await accountHash("acct")).toBe("ab1b98030de7bea079ee6ca3a03e09bd421129e09c8d2e0491060e4aa963bd02");
  });
});
