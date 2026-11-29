import { env, exports } from "cloudflare:workers";
import { evictDurableObject, runInDurableObject } from "cloudflare:test";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { appData } from "../src/account/api";
import { WEEKLY_CAP } from "../src/group";
import { useServices } from "../src/services";
import { DEVICE_A, account, fakes, signUp, who } from "./helpers";

const PASSWORD = "correct horse battery";
const rpc = exports.AccountRpc;
const idOf = (token: string) => token.split(".")[0];
const grants = (id: string) => env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(id));
const quotaOf = (id: string) => env.QUOTAS.get(env.QUOTAS.idFromName(id));
const hour = 3_600_000;

beforeEach(() => fakes());
afterEach(() => useServices());

const signIn = async (device: string) =>
  (await (await account("signin", "POST", { email: who.email, password: PASSWORD, app: "alazy", device })).json()) as { token: string; session: string };

describe("session and alive over a service binding", () => {
  it("answers a valid session with who it is", async () => {
    const token = await signUp(who.email, PASSWORD, "alazy", DEVICE_A);
    const res = await signIn("b".repeat(32));
    const checked = await rpc.session(`Bearer ${res.token}`);
    expect(checked).toEqual({ account: idOf(token), session: res.session, app: "alazy", device: "b".repeat(32), fresh: true });
    expect(await rpc.alive(idOf(token), res.session)).toBe(true);
  });

  it("answers nothing for a missing, malformed or wrong token", async () => {
    const token = await signUp(who.email, PASSWORD);
    for (const bad of [null, "", "x", `Bearer ${token.slice(0, -1)}${token.endsWith("A") ? "B" : "A"}`, `Bearer ${idOf(token)}.${"A".repeat(43)}`, `Bearer ${"0".repeat(32)}.${"A".repeat(43)}`]) {
      expect(await rpc.session(bad), String(bad)).toBeUndefined();
    }
    expect(await rpc.session(7 as unknown as string)).toBeUndefined();
  });

  it("answers nothing for a revoked session and says it is not alive", async () => {
    const token = await signUp(who.email, PASSWORD);
    const other = await signIn("c".repeat(32));
    expect(await rpc.session(`Bearer ${other.token}`)).toBeDefined();
    expect((await account(`sessions/${other.session}`, "DELETE", undefined, token)).status).toBe(204);
    expect(await rpc.session(`Bearer ${other.token}`)).toBeUndefined();
    expect(await rpc.alive(idOf(token), other.session)).toBe(false);
    await account("signout", "POST", {}, token);
    expect(await rpc.session(`Bearer ${token}`)).toBeUndefined();
  });

  it("says a session that never existed is not alive, and tolerates junk", async () => {
    expect(await rpc.alive("0".repeat(32), "A".repeat(12))).toBe(false);
    expect(await rpc.alive("not an id", "A".repeat(12))).toBe(false);
    expect(await rpc.alive("0".repeat(32), "short")).toBe(false);
  });

  it("is not reachable over public HTTP", async () => {
    const token = await signUp(who.email, PASSWORD);
    for (const path of ["rpc/session", "account/v1/session", "account/v1/alive", "account/v1/entitlements", "relay/v1/entitlements", "AccountRpc/session"]) {
      const res = await exports.default.fetch(`https://alazy.app/${path}`, { method: "POST", body: "{}", headers: { Authorization: `Bearer ${token}` } });
      expect(res.status, path).toBeGreaterThanOrEqual(400);
      expect(res.status, path).toBeLessThan(500);
    }
  });
});

describe("quota naming", () => {
  const inside = runInDurableObject as unknown as (stub: unknown, f: (o: any) => Promise<unknown>) => Promise<unknown>;

  it("refuses an object that is not named by an account id", async () => {
    for (const stub of [env.QUOTAS.get(env.QUOTAS.newUniqueId()), env.QUOTAS.get(env.QUOTAS.idFromName("not an account id"))]) {
      expect(await inside(stub, async (o) => (() => { try { return o.account; } catch (e) { return (e as Error).message; } })())).toBe("a quota is named by its account id");
    }
  });

  it("does not count bytes twice when the entitlement read fails once", async () => {
    const id = idOf(await signUp(who.email, PASSWORD));
    await quotaOf(id).record(100);
    const outcome = await inside(quotaOf(id), async (o) => {
      const real = o.paid;
      o.paid = async () => {
        throw new Error("entitlements unavailable");
      };
      const failed = await o.record(50).then(() => "counted", (e: Error) => e.message);
      o.paid = real;
      return failed;
    });
    expect(outcome).toBe("entitlements unavailable");
    expect((await quotaOf(id).status()).used).toBe(100);
    await quotaOf(id).record(50);
    expect((await quotaOf(id).status()).used).toBe(150);
  });
});

describe("entitlements", () => {
  it("is empty for an account that paid for nothing, or that does not exist", async () => {
    const token = await signUp(who.email, PASSWORD);
    expect(await rpc.entitlements(idOf(token))).toEqual({});
    expect(await rpc.entitlements("0".repeat(32))).toEqual({});
    expect(await rpc.entitlements("nonsense")).toEqual({});
  });

  it("holds the relay add-on for a verified store purchase", async () => {
    const until = Date.now() + hour;
    fakes({ verifier: { verify: async () => ({ until, purchase: "p-relay-only" }) } });
    const token = await signUp(who.email, PASSWORD);
    const group = "d".repeat(32);
    const headers = { Authorization: `Bearer ${token}` };
    await exports.default.fetch(`https://alazy.app/relay/v1/group/${group}`, { method: "PUT", body: JSON.stringify({ platform: "apple" }), headers });
    const bought = await exports.default.fetch(`https://alazy.app/relay/v1/group/${group}/paid`, { method: "POST", body: JSON.stringify({ store: "apple", receipt: "r" }), headers });
    expect(bought.status).toBe(200);
    expect(await rpc.entitlements(idOf(token))).toEqual({ relay: until });
  });

  it("holds the Alazy plan alone, and both plans each with their own time", async () => {
    const id = idOf(await signUp(who.email, PASSWORD));
    const a = Date.now() + hour;
    const r = Date.now() + 2 * hour;
    await grants(id).grant("alazy", a);
    expect(await rpc.entitlements(id)).toEqual({ alazy: a });
    await grants(id).grant("relay", r);
    expect(await rpc.entitlements(id)).toEqual({ alazy: a, relay: r });
  });

  it("leaves out a plan that has run out, and never shortens one", async () => {
    const id = idOf(await signUp(who.email, PASSWORD));
    const later = Date.now() + hour;
    await grants(id).grant("alazy", later);
    await grants(id).grant("alazy", later - 1000);
    await grants(id).grant("relay", Date.now() - 1000);
    expect(await rpc.entitlements(id)).toEqual({ alazy: later });
    expect(await grants(id).get(later + 1)).toEqual({});
  });

  it("lifts the weekly cap with an Alazy plan alone, and puts it back when the plan ends", async () => {
    const id = idOf(await signUp(who.email, PASSWORD));
    await quotaOf(id).record(WEEKLY_CAP);
    expect((await quotaOf(id).status()).capped).toBe(true);
    // A minute, not an hour: the count is per week, and an hour later can be the next one.
    const until = Date.now() + 60_000;
    await grants(id).grant("alazy", until);
    expect(await quotaOf(id).status()).toMatchObject({ capped: false, paid: true, paidUntil: until });
    expect((await quotaOf(id).status(until + 1)).capped).toBe(true);
  });

  it("pays until the later of the two plans", async () => {
    const id = idOf(await signUp(who.email, PASSWORD));
    const soon = Date.now() + hour;
    const late = Date.now() + 5 * hour;
    await grants(id).grant("relay", soon);
    await grants(id).grant("alazy", late);
    expect((await quotaOf(id).status()).paidUntil).toBe(late);
    expect((await quotaOf(id).status(soon + 1)).paid).toBe(true);
  });

  it("moves paid time an older relay kept in its own storage into the entitlements", async () => {
    const id = idOf(await signUp(who.email, PASSWORD));
    const until = Date.now() + hour;
    await runInDurableObject(quotaOf(id), async (_o, state) => void (await state.storage.put("paidUntil", until)));
    await evictDurableObject(quotaOf(id));
    expect((await quotaOf(id).status()).paidUntil).toBe(until);
    expect(await rpc.entitlements(id)).toEqual({ relay: until });
    await runInDurableObject(quotaOf(id), async (_o, state) => expect(await state.storage.get("paidUntil")).toBeUndefined());
  });

  it("drops legacy paid time that has already ended", async () => {
    const id = idOf(await signUp(who.email, PASSWORD));
    await runInDurableObject(quotaOf(id), async (_o, state) => void (await state.storage.put("paidUntil", Date.now() - 1000)));
    await evictDurableObject(quotaOf(id));
    expect((await quotaOf(id).status()).paid).toBe(false);
    expect(await rpc.entitlements(id)).toEqual({});
  });

  it("is exported and erased with the account", async () => {
    const token = await signUp(who.email, PASSWORD);
    const id = idOf(token);
    const until = Date.now() + hour;
    await grants(id).grant("alazy", until);
    const exported = (await (await account("export", "GET", undefined, token)).json()) as any;
    expect(exported.apps.entitlements).toEqual({ alazy: until });
    const res = await account("me", "DELETE", { confirm: "delete" }, token);
    expect(res.status).toBe(200);
    expect(((await res.json()) as any).deleted.apps.entitlements).toEqual({ plans: ["alazy"] });
    expect(await rpc.entitlements(id)).toEqual({});
    await runInDurableObject(grants(id), async (_o, state) => expect([...(await state.storage.list()).keys()]).toEqual(["closed"]));
  });
});

describe("other apps' data over a binding", () => {
  const fake = env.APPDATA_ALAZY as unknown as { calls(): Promise<[string, string][]>; fail(on: boolean): Promise<void> };
  beforeEach(async () => {
    await fake.fail(false);
    await fake.calls();
  });
  afterEach(() => fake.fail(false));

  it("adds the bound app to the export", async () => {
    const token = await signUp(who.email, PASSWORD);
    const exported = (await (await account("export", "GET", undefined, token)).json()) as any;
    expect(exported.apps.alazy).toEqual({ notes: 3, account: idOf(token) });
    expect(Object.keys(exported.apps).sort()).toEqual(["alazy", "entitlements", "relay"]);
    expect(await fake.calls()).toEqual([["export", idOf(token)]]);
  });

  it("asks the bound app to erase on delete and reports what it said", async () => {
    const token = await signUp(who.email, PASSWORD);
    const res = await account("me", "DELETE", { confirm: "delete" }, token);
    expect(res.status).toBe(200);
    expect(((await res.json()) as any).deleted.apps.alazy).toEqual({ erased: idOf(token) });
    expect(await fake.calls()).toEqual([["erase", idOf(token)]]);
    expect((await account("me", "GET", undefined, token)).status).toBe(401);
  });

  it("does not delete the account when the bound app fails, and finishes on a second try", async () => {
    const token = await signUp(who.email, PASSWORD);
    await fake.fail(true);
    const failed = await account("me", "DELETE", { confirm: "delete" }, token);
    expect(failed.status).toBe(503);
    expect(await failed.json()).toEqual({ error: "retry" });
    expect(failed.headers.get("Retry-After")).toBe("60");
    // Every session ended before the apps erased; the account is still there, so signing in again works.
    expect((await account("me", "GET", undefined, token)).status).toBe(401);
    await fake.fail(false);
    const back = (await signIn("c".repeat(32))).token;
    expect((await account("me", "GET", undefined, back)).status).toBe(200);
    const again = await account("me", "DELETE", { confirm: "delete" }, back);
    expect(again.status).toBe(200);
    expect((await account("me", "GET", undefined, back)).status).toBe(401);
  });

  it("says the same about the paid relay time when a deletion is retried", async () => {
    const until = Date.now() + hour;
    fakes({ verifier: { verify: async () => ({ until, purchase: "retried-delete" }) } });
    const token = await signUp(who.email, PASSWORD);
    const group = "e".repeat(32);
    const headers = { Authorization: `Bearer ${token}` };
    await exports.default.fetch(`https://alazy.app/relay/v1/group/${group}`, { method: "PUT", body: JSON.stringify({ platform: "apple" }), headers });
    await exports.default.fetch(`https://alazy.app/relay/v1/group/${group}/paid`, { method: "POST", body: JSON.stringify({ store: "apple", receipt: "r" }), headers });
    await fake.fail(true);
    expect((await account("me", "DELETE", { confirm: "delete" }, token)).status).toBe(503);
    await fake.fail(false);
    const back = (await signIn("c".repeat(32))).token;
    const done = (await (await account("me", "DELETE", { confirm: "delete" }, back)).json()) as any;
    expect(done.deleted.apps.relay).toMatchObject({ groups: 1, purchaseKeptUntil: until });
  });

  it("does not report an export when the bound app fails", async () => {
    const token = await signUp(who.email, PASSWORD);
    await fake.fail(true);
    const res = await account("export", "GET", undefined, token);
    expect(res.status).toBe(503);
    expect(await res.json()).toEqual({ error: "retry" });
  });

  it("works without any binding", () => {
    const bare = { ...env, APPDATA_ALAZY: undefined } as Cloudflare.Env;
    expect(Object.keys(appData(bare)).sort()).toEqual(["entitlements", "relay"]);
  });

  it("takes any APPDATA_ binding by its lower-cased name and lets none replace the account's own", () => {
    const stub = { export: async () => 1, erase: async () => 2 };
    const data = appData({ ...env, APPDATA_ALAZY: undefined, APPDATA_OTHER_APP: stub, APPDATA_RELAY: stub, SOMETHING: stub } as unknown as Cloudflare.Env);
    expect(Object.keys(data).sort()).toEqual(["entitlements", "other_app", "relay"]);
  });
});
