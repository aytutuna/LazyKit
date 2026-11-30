import { env, exports } from "cloudflare:workers";
import { runInDurableObject } from "cloudflare:test";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { productOf } from "../src/plan";
import { accountHash, purchaseKey } from "../src/purchase";
import { WEEKLY_CAP } from "../src/group";
import { ReceiptRejectedError, useServices, type Product, type StoreEvent } from "../src/services";
import { account, fakes, signUp, who } from "./helpers";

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

  it("applies a notice the store sends twice once", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("dup");
    const until = Date.now() + 30 * day;
    await receipt(token, `${id}|alazy-monthly|${until}`);
    const send = (kind: string, uuid: string) => exports.default.fetch("https://alazy.app/account/v1/store/apple", { method: "POST", body: `${id}|${kind}|${until + 10 * day}|${uuid}` });
    useServices({
      verifier: {
        verify: async () => ({ until, purchase: id, product: "alazy-monthly" }),
        notification: async (_s, body) => {
          const [purchase, kind, until, uuid] = body.split("|");
          return { purchase, kind: kind as "renewed", until: Number(until), id: uuid };
        },
      },
    });
    expect((await send("renewed", "n-1")).status).toBe(204);
    expect(await held(token)).toEqual({ alazy: until + 10 * day });
    // The same id again does nothing, even with a later time.
    const again = await exports.default.fetch("https://alazy.app/account/v1/store/apple", { method: "POST", body: `${id}|renewed|${until + 20 * day}|n-1` });
    expect(again.status).toBe(204);
    expect(await held(token)).toEqual({ alazy: until + 10 * day });
    await exports.default.fetch("https://alazy.app/account/v1/store/apple", { method: "POST", body: `${id}|renewed|${until + 20 * day}|n-2` });
    expect(await held(token)).toEqual({ alazy: until + 20 * day });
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
    await runInDurableObject(env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(idOf(token))), async (_o, state) => expect([...(await state.storage.list()).keys()]).toEqual(["closed"]));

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

describe("store notices out of order, and the two receipt routes", () => {
  it("does not let a renewal notice undo a refund", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = fresh("order");
    await receipt(token, `${id}|alazy-monthly|${Date.now() + 30 * day}`);
    await notice("apple", `${id}|revoked`);
    expect((await notice("apple", `${id}|renewed|${Date.now() + 90 * day}`)).status).toBe(204);
    expect(await held(token)).toEqual({});
  });

  it("binds one receipt to one account whichever route the second account uses", async () => {
    const first = await signUp(who.email, PASSWORD);
    const second = await signUp(who.other, PASSWORD);
    const id = fresh("routes");
    const until = Date.now() + 30 * day;
    const group = "9".repeat(32);
    const headers = (t: string) => ({ Authorization: `Bearer ${t}` });
    await exports.default.fetch(`https://alazy.app/relay/v1/group/${group}`, { method: "PUT", body: JSON.stringify({ platform: "apple" }), headers: headers(second) });
    expect((await receipt(first, `${id}|alazy-monthly|${until}`)).status).toBe(200);
    const old = await exports.default.fetch(`https://alazy.app/relay/v1/group/${group}/paid`, { method: "POST", body: JSON.stringify({ store: "apple", receipt: `${id}|alazy-monthly|${until}` }), headers: headers(second) });
    expect(old.status).toBe(409);
    expect(await held(second)).toEqual({});
    // And the other way round: bought through the group route, refused through the plan route.
    const id2 = fresh("routes");
    expect((await exports.default.fetch(`https://alazy.app/relay/v1/group/${group}/paid`, { method: "POST", body: JSON.stringify({ store: "apple", receipt: `${id2}|alazy-yearly|${until}` }), headers: headers(second) })).status).toBe(200);
    expect(await held(second)).toEqual({ alazy: until });
    expect((await receipt(first, `${id2}|alazy-yearly|${until}`)).status).toBe(409);
  });
});
