import { env, exports } from "cloudflare:workers";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fromBase64 } from "../src/appattest";
import { APPLE_ROOT_G3 } from "../src/applecert";
import { appleNotification, verifyApple } from "../src/apple";
import { ReceiptRejectedError, useServices } from "../src/services";
import { apiKey, appleChain, b64u, signJws, type AppleChain } from "./storekit";

const BUNDLE = "com.alazy.alazy";
const TOKEN = "3f2c9a52-1b7e-4d0b-9f3a-0a5d6c1e8b77";
const OTHER_TOKEN = "11111111-2222-3333-4444-555555555555";
const MONTHLY = "com.alazy.alazy.plan.monthly";
const day = 86_400_000;

let chain: AppleChain;
let key: Awaited<ReturnType<typeof apiKey>>;
let E: Cloudflare.Env;
let calls: { url: string; auth: string }[];
let answer: () => Response;

const tx = (over: Record<string, unknown> = {}) => ({
  bundleId: BUNDLE,
  transactionId: "2000000000000002",
  originalTransactionId: "2000000000000001",
  productId: MONTHLY,
  environment: "Production",
  appAccountToken: TOKEN,
  expiresDate: Date.now() + 20 * day,
  ...over,
});

// Apple's answer for a subscription: one group holding the latest transaction.
const status = async (t: Record<string, unknown>, over: Record<string, unknown> = {}, renewal?: Record<string, unknown>) => {
  const res = Response.json({
    data: [
      {
        lastTransactions: [
          {
            originalTransactionId: t.originalTransactionId,
            status: 1,
            signedTransactionInfo: await signJws(chain, t),
            ...(renewal ? { signedRenewalInfo: await signJws(chain, renewal) } : {}),
            ...over,
          },
        ],
      },
    ],
  });
  return () => res.clone();
};

beforeEach(async () => {
  chain = await appleChain();
  key = await apiKey();
  useServices({ appleStoreRoots: [chain.root] });
  E = {
    APPLE_APP_IDS: `8XT2U634Z4.${BUNDLE},8XT2U634Z4.com.lazysend.lazysend`,
    APPLE_IAP_KEY: key.pem,
    APPLE_IAP_KEY_ID: "ABC123DEFG",
    APPLE_ISSUER_ID: "issuer-1",
  } as Cloudflare.Env;
  calls = [];
  answer = () => new Response("unexpected", { status: 500 });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = String(input instanceof Request ? input.url : input);
    calls.push({ url, auth: String((init?.headers as Record<string, string> | undefined)?.Authorization ?? "") });
    return answer();
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  useServices();
});

const reject = async (p: Promise<unknown>, why?: RegExp) => {
  const e = await p.catch((x) => x);
  expect(e).toBeInstanceOf(ReceiptRejectedError);
  if (why) expect((e as Error).message).toMatch(why);
};

describe("an App Store receipt", () => {
  it("is checked against the signed transaction and Apple's own answer", async () => {
    const t = tx();
    answer = await status(tx({ expiresDate: t.expiresDate + 5 * day }));
    const got = await verifyApple(E, await signJws(chain, t), TOKEN);
    expect(got).toEqual({ until: t.expiresDate + 5 * day, purchase: "2000000000000001", product: "alazy-monthly" });

    // The subscription is asked of the production API, with a bearer token made from the shared key.
    expect(calls).toHaveLength(1);
    expect(calls[0].url).toBe("https://api.storekit.itunes.apple.com/inApps/v1/subscriptions/2000000000000002");
    const [h, c, s] = calls[0].auth.replace("Bearer ", "").split(".");
    const dec = (x: string) => JSON.parse(atob(x.replaceAll("-", "+").replaceAll("_", "/")));
    expect(dec(h)).toEqual({ alg: "ES256", kid: "ABC123DEFG", typ: "JWT" });
    expect(dec(c)).toMatchObject({ iss: "issuer-1", aud: "appstoreconnect-v1", bid: BUNDLE });
    const raw = fromBase64(s) as Uint8Array<ArrayBuffer>;
    expect(await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, key.publicKey, raw, new TextEncoder().encode(`${h}.${c}`))).toBe(true);
  });

  it("takes the account token in any case", async () => {
    const t = tx({ appAccountToken: TOKEN.toUpperCase() });
    answer = await status(t);
    expect((await verifyApple(E, await signJws(chain, t), TOKEN)).purchase).toBe("2000000000000001");
  });

  it("refuses a transaction that was not signed by Apple's root", async () => {
    const other = await appleChain();
    await reject(verifyApple(E, await signJws(other, tx()), TOKEN), /root/);
    expect(calls).toHaveLength(0);
  });

  it("refuses a changed body, a changed signature and an unsigned token", async () => {
    const good = await signJws(chain, tx());
    const [h, c, s] = good.split(".");
    const forged = b64u(JSON.stringify({ ...tx(), expiresDate: Date.now() + 900 * day, signedDate: Date.now() }));
    await reject(verifyApple(E, `${h}.${forged}.${s}`, TOKEN), /signature/);
    await reject(verifyApple(E, `${h}.${c}.${b64u(new Uint8Array(64))}`, TOKEN), /signature/);
    await reject(verifyApple(E, `${h}.${c}.`, TOKEN));
    await reject(verifyApple(E, "not a token", TOKEN));
    await reject(verifyApple(E, await signJws(chain, tx(), { alg: "none" }), TOKEN), /Apple signs/);
    await reject(verifyApple(E, await signJws(chain, tx(), { x5c: [] }), TOKEN), /Apple signs/);
    expect(calls).toHaveLength(0);
  });

  it("refuses a chain whose certificates lack Apple's marks, or whose intermediate is no CA", async () => {
    const plain = await appleChain({ marks: false });
    useServices({ appleStoreRoots: [plain.root] });
    await reject(verifyApple(E, await signJws(plain, tx()), TOKEN), /signing certificates/);
    const notCa = await appleChain({ intermediateCa: false });
    useServices({ appleStoreRoots: [notCa.root] });
    await reject(verifyApple(E, await signJws(notCa, tx()), TOKEN), /signing certificates/);
  });

  it("refuses a chain that does not link up", async () => {
    const a = await appleChain();
    const b = await appleChain();
    // b's leaf under a's intermediate and root: the leaf was not signed by that intermediate.
    useServices({ appleStoreRoots: [a.root] });
    await reject(verifyApple(E, await signJws({ ...b, intermediate: a.intermediate, root: a.root }, tx()), TOKEN), /chain/);
  });

  it("refuses a transaction signed outside the certificates' validity, or in the future", async () => {
    await reject(verifyApple(E, await signJws(chain, tx({ signedDate: Date.now() - 5 * day })), TOKEN), /not valid when signed/);
    await reject(verifyApple(E, await signJws(chain, tx({ signedDate: Date.now() + 5 * day })), TOKEN), /future/);
  });

  it("refuses another app, an unknown product and a missing or other account token", async () => {
    await reject(verifyApple(E, await signJws(chain, tx({ bundleId: "com.someone.else" })), TOKEN), /our apps/);
    await reject(verifyApple(E, await signJws(chain, tx({ productId: "com.alazy.alazy.coins" })), TOKEN), /product/);
    await reject(verifyApple(E, await signJws(chain, tx({ appAccountToken: OTHER_TOKEN })), TOKEN), /another account/);
    await reject(verifyApple(E, await signJws(chain, tx({ appAccountToken: undefined })), TOKEN), /another account/);
    expect(calls).toHaveLength(0);
  });

  it("takes the relay add-on's product too", async () => {
    const t = tx({ productId: "com.lazysend.lazysend.relay" });
    answer = await status(t);
    const withAddOn = { ...E, RELAY_PRODUCT_ID: "com.lazysend.lazysend.relay" } as Cloudflare.Env;
    expect((await verifyApple(withAddOn, await signJws(chain, t), TOKEN)).product).toBe("relay");
  });

  it("takes sandbox purchases only while they are switched on, and then asks the sandbox API", async () => {
    const t = tx({ environment: "Sandbox" });
    await reject(verifyApple(E, await signJws(chain, t), TOKEN), /sandbox/);
    answer = await status(t);
    await verifyApple({ ...E, APPLE_IAP_SANDBOX: "1" } as Cloudflare.Env, await signJws(chain, t), TOKEN);
    expect(calls[0].url).toMatch(/^https:\/\/api\.storekit-sandbox\.itunes\.apple\.com\//);
  });

  it("refuses an expired, revoked or refunded subscription", async () => {
    const receipt = await signJws(chain, tx());
    const cases: [() => Response, RegExp][] = [
      [await status(tx(), { status: 2 }), /not paid/],
      [await status(tx(), { status: 3 }), /not paid/],
      [await status(tx(), { status: 5 }), /refunded/],
      [await status(tx({ revocationDate: Date.now() - day })), /refunded/],
      [await status(tx({ expiresDate: Date.now() - day })), /ended/],
    ];
    for (const [now, why] of cases) {
      answer = now;
      await reject(verifyApple(E, receipt, TOKEN), why);
    }
  });

  it("refuses an expired transaction even when the status says active", async () => {
    const t = tx({ expiresDate: Date.now() - 2 * day });
    answer = await status(t);
    await reject(verifyApple(E, await signJws(chain, t), TOKEN), /ended/);
  });

  it("refuses when Apple's record is for another product, account or environment than the receipt", async () => {
    const receipt = await signJws(chain, tx());
    for (const over of [{ productId: "com.alazy.alazy.plan.yearly" }, { appAccountToken: OTHER_TOKEN }, { environment: "Sandbox" }]) {
      answer = await status(tx(over));
      await reject(verifyApple({ ...E, APPLE_IAP_SANDBOX: "1" } as Cloudflare.Env, receipt, TOKEN), /differs/);
    }
  });

  it("refuses a record of another subscription and a subscription Apple does not know", async () => {
    const receipt = await signJws(chain, tx());
    answer = await status(tx({ originalTransactionId: "9" }));
    await reject(verifyApple(E, receipt, TOKEN), /no such/);
    answer = () => new Response("{}", { status: 404 });
    await reject(verifyApple(E, receipt, TOKEN), /no such/);
  });

  it("keeps a subscription in the billing grace period until Apple's own grace date", async () => {
    const grace = Date.now() + 9 * day;
    const t = tx({ expiresDate: Date.now() - day });
    answer = await status(t, { status: 4 }, { gracePeriodExpiresDate: grace });
    expect((await verifyApple(E, await signJws(chain, t), TOKEN)).until).toBe(grace);
  });

  it("says so when Apple cannot be reached, and when the key or the app list is not set", async () => {
    const receipt = await signJws(chain, tx());
    answer = () => new Response("down", { status: 503 });
    await expect(verifyApple(E, receipt, TOKEN)).rejects.toThrow(/answered 503/);
    await expect(verifyApple({ ...E, APPLE_IAP_KEY: undefined } as Cloudflare.Env, receipt, TOKEN)).rejects.toThrow(/not configured/);
    await expect(verifyApple({ ...E, APPLE_APP_IDS: "" } as Cloudflare.Env, receipt, TOKEN)).rejects.toThrow(/not configured/);
  });
});

describe("App Store Server Notifications V2", () => {
  const notice = async (type: string, t: Record<string, unknown> = tx()) =>
    JSON.stringify({ signedPayload: await signJws(chain, { notificationType: type, notificationUUID: "uuid-1", data: { bundleId: BUNDLE, environment: "Production", signedTransactionInfo: await signJws(chain, t) } }) });

  it.each(["DID_RENEW", "SUBSCRIBED", "OFFER_REDEEMED", "DID_CHANGE_RENEWAL_STATUS", "RENEWAL_EXTENDED", "DID_FAIL_TO_RENEW", "EXPIRED", "GRACE_PERIOD_EXPIRED"])(
    "reads %s as a purchase that runs to the transaction's expiry",
    async (type) => {
      const t = tx();
      expect(await appleNotification(E, await notice(type, t))).toEqual({ purchase: "2000000000000001", kind: "renewed", until: t.expiresDate, id: "uuid-1" });
    },
  );

  it.each(["REFUND", "REVOKE"])("reads %s as revoked when Apple's status agrees", async (type) => {
    answer = await status(tx({ revocationDate: Date.now() }), { status: 5 });
    expect(await appleNotification(E, await notice(type))).toEqual({ purchase: "2000000000000001", kind: "revoked", id: "uuid-1" });
    expect(calls[0].url).toBe("https://api.storekit.itunes.apple.com/inApps/v1/subscriptions/2000000000000002");
    answer = () => new Response("{}", { status: 404 });
    expect((await appleNotification(E, await notice(type))).kind).toBe("revoked");
  });

  it("keeps a purchase whose latest transaction is still paid after a refund of an earlier period", async () => {
    const later = Date.now() + 25 * day;
    answer = await status(tx({ transactionId: "2000000000000009", expiresDate: later }));
    expect(await appleNotification(E, await notice("REFUND", tx({ revocationDate: Date.now() })))).toEqual({ purchase: "2000000000000001", kind: "renewed", until: later, id: "uuid-1" });
  });

  it("keeps the plan when a monthly transaction is refunded after a switch to the yearly one, but not when the later one is another plan", async () => {
    const later = Date.now() + 300 * day;
    answer = await status(tx({ transactionId: "2000000000000009", productId: "com.alazy.alazy.plan.yearly", expiresDate: later }));
    expect(await appleNotification(E, await notice("REFUND", tx({ revocationDate: Date.now() })))).toEqual({ purchase: "2000000000000001", kind: "renewed", until: later, id: "uuid-1" });
    const withAddOn = { ...E, RELAY_PRODUCT_ID: "com.alazy.alazy.relay" } as Cloudflare.Env;
    answer = await status(tx({ transactionId: "2000000000000009", productId: "com.alazy.alazy.relay", expiresDate: later }));
    expect((await appleNotification(withAddOn, await notice("REFUND", tx({ revocationDate: Date.now() })))).kind).toBe("revoked");
  });

  it("revokes when the latest transaction is itself refunded, expired or not paid", async () => {
    for (const [over, st] of [[{ revocationDate: Date.now() }, 1], [{}, 2], [{ expiresDate: Date.now() - day }, 1]] as const) {
      answer = await status(tx(over), { status: st });
      expect((await appleNotification(E, await notice("REFUND"))).kind).toBe("revoked");
    }
  });

  it("fails, so Apple sends the notice again, when its status API is down", async () => {
    answer = () => new Response("down", { status: 503 });
    await expect(appleNotification(E, await notice("REFUND"))).rejects.toThrow(/answered 503/);
  });

  it("reads a transaction with a revocation date as revoked, whatever the type", async () => {
    answer = () => new Response("{}", { status: 404 });
    expect(await appleNotification(E, await notice("DID_RENEW", tx({ revocationDate: Date.now() })))).toMatchObject({ kind: "revoked" });
  });

  it("leaves a product it does not sell alone", async () => {
    expect(await appleNotification(E, await notice("REFUND", tx({ productId: "com.alazy.alazy.coins" })))).toEqual({ purchase: "2000000000000001", kind: "renewed" });
  });

  it("refuses a forged payload, another app's and a body that is no notification", async () => {
    const other = await appleChain();
    const forged = JSON.stringify({ signedPayload: await signJws(other, { notificationType: "REFUND", data: { signedTransactionInfo: await signJws(other, tx()) } }) });
    await reject(appleNotification(E, forged), /root/);
    await reject(appleNotification(E, await notice("REFUND", tx({ bundleId: "com.someone.else" }))), /our apps/);
    // Signed by Apple, but the transaction inside is forged.
    const inner = JSON.stringify({ signedPayload: await signJws(chain, { notificationType: "REFUND", data: { signedTransactionInfo: await signJws(other, tx()) } }) });
    await reject(appleNotification(E, inner), /root/);
    await reject(appleNotification(E, "not json"));
    await reject(appleNotification(E, JSON.stringify({ signedPayload: 5 })));
    await reject(appleNotification(E, JSON.stringify({ signedPayload: await signJws(chain, { notificationType: "REFUND" }) })));
    await expect(appleNotification({ ...E, APPLE_APP_IDS: "" } as Cloudflare.Env, await notice("REFUND"))).rejects.toThrow(/not configured/);
  });

  it("is answered by the route: 204 for a signed notice, 422 for a forged one", async () => {
    const body = await notice("REFUND", tx({ bundleId: "com.lazysend.lazysend", originalTransactionId: `3${Date.now()}` }));
    Object.assign(env, { APPLE_IAP_KEY: E.APPLE_IAP_KEY, APPLE_IAP_KEY_ID: E.APPLE_IAP_KEY_ID, APPLE_ISSUER_ID: E.APPLE_ISSUER_ID });
    answer = () => new Response("{}", { status: 404 });
    const post = (b: string) => exports.default.fetch("https://alazy.app/account/v1/store/apple", { method: "POST", body: b });
    expect((await post(body)).status).toBe(204);
    const other = await appleChain();
    expect((await post(JSON.stringify({ signedPayload: await signJws(other, { notificationType: "REFUND" }) }))).status).toBe(422);
    Object.assign(env, { APPLE_IAP_KEY: undefined, APPLE_IAP_KEY_ID: undefined, APPLE_ISSUER_ID: undefined });
  });
});

describe("the bundled root", () => {
  it("is Apple Root CA - G3, by its published SHA-256", async () => {
    const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", fromBase64(APPLE_ROOT_G3) as Uint8Array<ArrayBuffer>));
    expect(Array.from(hash, (b) => b.toString(16).padStart(2, "0")).join("")).toBe("63343abfb89a6a03ebb57e9b3f5fa7be7c4f5c756f3017b3a8c488c3653e9179");
  });
});
