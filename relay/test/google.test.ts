import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fromBase64 } from "../src/appattest";
import { acknowledgeGoogle, googleNotification, verifyGoogle } from "../src/google";
import { ReceiptRejectedError, useServices } from "../src/services";
import { b64, b64u } from "./storekit";
import { jwtKit } from "./jwt";

const PKG = "com.alazy.alazy";
const TOKEN = "3f2c9a52-1b7e-4d0b-9f3a-0a5d6c1e8b77";
const AUDIENCE = "https://alazy.app/account/v1/store/google";
const PUSH_SA = "push@lazy-relay.iam.gserviceaccount.com";
const day = 86_400_000;
const purchaseToken = "opaque.purchase.token-1";
const enc = new TextEncoder();

const kit = await jwtKit();

let E: Cloudflare.Env;
let rsa: CryptoKeyPair;
let n = 0;
let calls: { url: string; method: string; auth: string; body: string; headers: Record<string, string> }[];
let routes: (url: string, method: string) => Response | undefined;

const iso = (t: number) => new Date(t).toISOString();
const receipt = (over: Record<string, unknown> = {}) => JSON.stringify({ packageName: PKG, productId: "com.alazy.alazy.plan.monthly", purchaseToken, ...over });

// What purchases.subscriptionsv2.get answers.
const sub = (over: Record<string, unknown> = {}) => ({
  subscriptionState: "SUBSCRIPTION_STATE_ACTIVE",
  acknowledgementState: "ACKNOWLEDGEMENT_STATE_ACKNOWLEDGED",
  lineItems: [{ productId: "com.alazy.alazy.plan.monthly", expiryTime: iso(Date.now() + 20 * day) }],
  externalAccountIdentifiers: { obfuscatedExternalAccountId: TOKEN },
  ...over,
});

const GET = `https://androidpublisher.googleapis.com/androidpublisher/v3/applications/${PKG}/purchases/subscriptionsv2/tokens/${purchaseToken}`;
const ACK = `https://androidpublisher.googleapis.com/androidpublisher/v3/applications/${PKG}/purchases/subscriptions/com.alazy.alazy.plan.monthly/tokens/${purchaseToken}:acknowledge`;
const serves = (body: unknown, status = 200) => (url: string, method: string) => (url === GET && method === "GET" ? Response.json(body as object, { status }) : undefined);

beforeEach(async () => {
  rsa = (await crypto.subtle.generateKey({ name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" }, true, ["sign", "verify"])) as CryptoKeyPair;
  const pkcs8 = new Uint8Array(await crypto.subtle.exportKey("pkcs8", rsa.privateKey));
  E = {
    PLAY_PACKAGES: `${PKG},com.lazysend.lazysend`,
    // A new account name each time, since the access token is kept per account.
    GOOGLE_PLAY_SA_JSON: JSON.stringify({ client_email: `reader${++n}@lazy-relay.iam.gserviceaccount.com`, private_key: `-----BEGIN PRIVATE KEY-----\n${b64(pkcs8)}\n-----END PRIVATE KEY-----\n` }),
    PLAY_PUSH_AUDIENCE: AUDIENCE,
    PLAY_PUSH_SA: PUSH_SA,
  } as Cloudflare.Env;
  calls = [];
  routes = () => undefined;
  useServices({ keys: kit.keys });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = String(input instanceof Request ? input.url : input);
    const method = init?.method ?? "GET";
    const auth = String((init?.headers as Record<string, string> | undefined)?.Authorization ?? "");
    calls.push({ url, method, auth, body: String(init?.body ?? ""), headers: (init?.headers ?? {}) as Record<string, string> });
    if (url === "https://oauth2.googleapis.com/token") return Response.json({ access_token: "ya29.token", expires_in: 3599 });
    return routes(url, method) ?? new Response("unexpected", { status: 500 });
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

describe("a Google Play receipt", () => {
  it("is checked against Google's record, signed in as the service account", async () => {
    const t = Date.now() + 20 * day;
    routes = serves(sub({ lineItems: [{ productId: "com.alazy.alazy.plan.monthly", expiryTime: iso(t) }] }));
    expect(await verifyGoogle(E, receipt(), TOKEN)).toEqual({ until: t, purchase: purchaseToken, product: "alazy-monthly" });

    const [token, get] = calls;
    expect(token.method).toBe("POST");
    const form = new URLSearchParams(token.body);
    expect(form.get("grant_type")).toBe("urn:ietf:params:oauth:grant-type:jwt-bearer");
    const [h, c, s] = form.get("assertion")!.split(".");
    const dec = (x: string) => JSON.parse(new TextDecoder().decode(fromBase64(x)));
    expect(dec(h)).toEqual({ alg: "RS256", typ: "JWT" });
    expect(dec(c)).toMatchObject({ iss: JSON.parse(E.GOOGLE_PLAY_SA_JSON!).client_email, scope: "https://www.googleapis.com/auth/androidpublisher", aud: "https://oauth2.googleapis.com/token" });
    expect(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", rsa.publicKey, fromBase64(s) as Uint8Array<ArrayBuffer>, enc.encode(`${h}.${c}`))).toBe(true);
    expect(get.url).toBe(GET);
    expect(get.auth).toBe("Bearer ya29.token");
  });

  it("asks for the access token once while it lasts", async () => {
    routes = serves(sub());
    await verifyGoogle(E, receipt(), TOKEN);
    await verifyGoogle(E, receipt(), TOKEN);
    expect(calls.filter((x) => x.url.includes("oauth2")).length).toBe(1);
  });

  it("takes the account id in any case, and the yearly plan and the add-on", async () => {
    routes = serves(sub({ externalAccountIdentifiers: { obfuscatedExternalAccountId: TOKEN.toUpperCase() }, lineItems: [{ productId: "com.alazy.alazy.plan.yearly", expiryTime: iso(Date.now() + day) }] }));
    expect((await verifyGoogle(E, receipt(), TOKEN)).product).toBe("alazy-yearly");
    routes = serves(sub({ lineItems: [{ productId: "relay.addon", expiryTime: iso(Date.now() + day) }] }));
    expect((await verifyGoogle({ ...E, RELAY_PRODUCT_ID: "relay.addon" } as Cloudflare.Env, receipt(), TOKEN)).product).toBe("relay");
  });

  it("refuses another package, a receipt that is no purchase, and a token Google does not know", async () => {
    await reject(verifyGoogle(E, receipt({ packageName: "com.someone.else" }), TOKEN), /our apps/);
    await reject(verifyGoogle(E, "not json", TOKEN), /not a Google Play/);
    await reject(verifyGoogle(E, receipt({ purchaseToken: "" }), TOKEN), /not a Google Play/);
    await reject(verifyGoogle(E, JSON.stringify([1]), TOKEN), /not a Google Play/);
    expect(calls).toHaveLength(0);
    routes = serves({}, 404);
    await reject(verifyGoogle(E, receipt(), TOKEN), /no such/);
  });

  it("refuses a purchase made for another account, or for none", async () => {
    routes = serves(sub({ externalAccountIdentifiers: { obfuscatedExternalAccountId: "11111111-2222-3333-4444-555555555555" } }));
    await reject(verifyGoogle(E, receipt(), TOKEN), /another account/);
    routes = serves(sub({ externalAccountIdentifiers: {} }));
    await reject(verifyGoogle(E, receipt(), TOKEN), /another account/);
  });

  it("refuses a product we do not sell, whatever the app says it bought", async () => {
    routes = serves(sub({ lineItems: [{ productId: "com.alazy.alazy.coins", expiryTime: iso(Date.now() + day) }] }));
    await reject(verifyGoogle(E, receipt(), TOKEN), /not paid, or not a product/);
  });

  it.each(["SUBSCRIPTION_STATE_EXPIRED", "SUBSCRIPTION_STATE_ON_HOLD", "SUBSCRIPTION_STATE_PAUSED", "SUBSCRIPTION_STATE_PENDING", "SUBSCRIPTION_STATE_UNSPECIFIED"])("refuses a subscription in state %s", async (state) => {
    routes = serves(sub({ subscriptionState: state }));
    await reject(verifyGoogle(E, receipt(), TOKEN), /not paid/);
  });

  it("refuses a subscription whose time has run out, even if Google still calls it active", async () => {
    routes = serves(sub({ lineItems: [{ productId: "com.alazy.alazy.plan.monthly", expiryTime: iso(Date.now() - day) }] }));
    await reject(verifyGoogle(E, receipt(), TOKEN), /not paid/);
  });

  it("keeps a cancelled subscription to its end, and a subscription in grace to its expiry as given", async () => {
    const t = Date.now() + 5 * day;
    routes = serves(sub({ subscriptionState: "SUBSCRIPTION_STATE_CANCELED", lineItems: [{ productId: "com.alazy.alazy.plan.monthly", expiryTime: iso(t) }] }));
    expect((await verifyGoogle(E, receipt(), TOKEN)).until).toBe(t);
    const grace = Date.now() + 3 * day;
    routes = serves(sub({ subscriptionState: "SUBSCRIPTION_STATE_IN_GRACE_PERIOD", lineItems: [{ productId: "com.alazy.alazy.plan.monthly", expiryTime: iso(grace) }] }));
    expect((await verifyGoogle(E, receipt(), TOKEN)).until).toBe(grace);
    routes = serves(sub({ subscriptionState: "SUBSCRIPTION_STATE_IN_GRACE_PERIOD", lineItems: [{ productId: "com.alazy.alazy.plan.monthly", expiryTime: iso(Date.now() - day) }] }));
    await reject(verifyGoogle(E, receipt(), TOKEN), /not paid/);
  });

  it("takes a licence tester's purchase only while test purchases are switched on", async () => {
    routes = serves(sub({ testPurchase: {} }));
    await reject(verifyGoogle(E, receipt(), TOKEN), /test purchases/);
    expect((await verifyGoogle({ ...E, PLAY_TEST_PURCHASES: "1" } as Cloudflare.Env, receipt(), TOKEN)).purchase).toBe(purchaseToken);
  });

  it("says so when Google cannot be reached, signs in wrongly, or the service account is not set", async () => {
    routes = serves({}, 503);
    await expect(verifyGoogle(E, receipt(), TOKEN)).rejects.toThrow(/answered 503/);
    await expect(verifyGoogle({ ...E, GOOGLE_PLAY_SA_JSON: undefined } as Cloudflare.Env, receipt(), TOKEN)).rejects.toThrow(/not configured/);
    await expect(verifyGoogle({ ...E, GOOGLE_PLAY_SA_JSON: "{}" } as Cloudflare.Env, receipt(), TOKEN)).rejects.toThrow(/service account/);
    vi.mocked(fetch).mockImplementation(async () => new Response("no", { status: 401 }));
    await expect(verifyGoogle({ ...E, GOOGLE_PLAY_SA_JSON: JSON.stringify({ ...JSON.parse(E.GOOGLE_PLAY_SA_JSON!), client_email: "fresh@x.iam.gserviceaccount.com" }) } as Cloudflare.Env, receipt(), TOKEN)).rejects.toThrow(/token endpoint answered 401/);
  });
});

describe("acknowledging a purchase", () => {
  it("acknowledges one that is still pending, once", async () => {
    routes = (url, method) => (url === GET ? Response.json(sub({ acknowledgementState: "ACKNOWLEDGEMENT_STATE_PENDING" })) : url === ACK && method === "POST" ? new Response(null, { status: 204 }) : undefined);
    await acknowledgeGoogle(E, receipt());
    expect(calls.filter((c) => c.url === ACK)).toHaveLength(1);
    const ack = calls.find((c) => c.url === ACK)!;
    expect(ack.auth).toBe("Bearer ya29.token");
    expect(ack.headers["Content-Type"]).toBe("application/json");
    expect(ack.body).toBe("{}");
  });

  it("leaves one that is already acknowledged alone", async () => {
    routes = serves(sub());
    await acknowledgeGoogle(E, receipt());
    expect(calls.some((c) => c.method === "POST" && c.url !== "https://oauth2.googleapis.com/token")).toBe(false);
  });

  it("accepts a 400 only when the record then says acknowledged", async () => {
    let gets = 0;
    const pending = sub({ acknowledgementState: "ACKNOWLEDGEMENT_STATE_PENDING" });
    routes = (url, method) => (url === GET ? Response.json(++gets === 1 ? pending : sub()) : url === ACK && method === "POST" ? new Response("done", { status: 400 }) : undefined);
    await acknowledgeGoogle(E, receipt());
    expect(gets).toBe(2);
  });

  it("fails on a 400 for another reason, and on other answers", async () => {
    const pending = sub({ acknowledgementState: "ACKNOWLEDGEMENT_STATE_PENDING" });
    routes = (url, method) => (url === GET ? Response.json(pending) : url === ACK && method === "POST" ? new Response("bad request", { status: 400 }) : undefined);
    await expect(acknowledgeGoogle(E, receipt())).rejects.toThrow(/400 to an acknowledgement/);
    routes = (url, method) => (url === GET ? Response.json(pending) : url === ACK && method === "POST" ? new Response("no", { status: 503 }) : undefined);
    await expect(acknowledgeGoogle(E, receipt())).rejects.toThrow(/503 to an acknowledgement/);
  });
});

describe("Google Play real-time developer notifications", () => {
  const claims = (over: Record<string, unknown> = {}) => ({ iss: "https://accounts.google.com", aud: AUDIENCE, email: PUSH_SA, email_verified: true, exp: Math.floor(Date.now() / 1000) + 3600, ...over });
  const push = async (c = claims(), opts: { kid?: string; wrongKey?: boolean; alg?: string } = {}) => `Bearer ${await kit.sign(c, opts)}`;
  const message = (developer: Record<string, unknown>) => JSON.stringify({ message: { data: b64u(JSON.stringify(developer)), messageId: "1" }, subscription: "projects/p/subscriptions/s" });
  const renewal = (type = 2, extra: Record<string, unknown> = {}) => message({ version: "1.0", packageName: PKG, subscriptionNotification: { version: "1.0", notificationType: type, purchaseToken, subscriptionId: "com.alazy.alazy.plan.monthly" }, ...extra });

  it("re-fetches the purchase and reports its new time, whatever the message says", async () => {
    const t = Date.now() + 30 * day;
    routes = serves(sub({ lineItems: [{ productId: "com.alazy.alazy.plan.monthly", expiryTime: iso(t) }] }));
    expect(await googleNotification(E, renewal(2), await push())).toEqual({ purchase: purchaseToken, kind: "renewed", until: t, id: "1" });
    expect(calls.some((c) => c.url === GET)).toBe(true);
  });

  it("acknowledges a pending purchase when a renewal notice arrives, but not on the first purchase's notice", async () => {
    const pending = sub({ acknowledgementState: "ACKNOWLEDGEMENT_STATE_PENDING" });
    routes = (url, method) => (url === GET ? Response.json(pending) : url === ACK && method === "POST" ? new Response(null, { status: 204 }) : undefined);
    await googleNotification(E, renewal(4), await push());
    expect(calls.some((c) => c.url === ACK)).toBe(false);
    await googleNotification(E, renewal(2), await push());
    expect(calls.filter((c) => c.url === ACK)).toHaveLength(1);
  });

  it("gives no time to a purchase that is no longer paid", async () => {
    routes = serves(sub({ subscriptionState: "SUBSCRIPTION_STATE_ON_HOLD" }));
    expect(await googleNotification(E, renewal(5), await push())).toEqual({ purchase: purchaseToken, kind: "renewed", until: undefined, id: "1" });
  });

  const VOIDED = `https://androidpublisher.googleapis.com/androidpublisher/v3/applications/${PKG}/purchases/voidedpurchases?type=1&maxResults=1000`;
  const voidedList = (...tokens: string[]) => Response.json({ voidedPurchases: tokens.map((purchaseToken) => ({ purchaseToken })) });
  const voidedNotice = () => message({ packageName: PKG, voidedPurchaseNotification: { purchaseToken, orderId: "GPA.1", productType: 1, refundType: 1 } });

  it("reads a revoked subscription as revoked once Google's record shows it ended", async () => {
    routes = serves(sub({ subscriptionState: "SUBSCRIPTION_STATE_EXPIRED" }));
    expect(await googleNotification(E, renewal(12), await push())).toEqual({ purchase: purchaseToken, kind: "revoked", id: "1" });
  });

  it("does not revoke a subscription the record still shows as paid, whatever the push says", async () => {
    for (const state of ["SUBSCRIPTION_STATE_ACTIVE", "SUBSCRIPTION_STATE_IN_GRACE_PERIOD", "SUBSCRIPTION_STATE_CANCELED"]) {
      routes = (url, method) => (url === GET ? Response.json(sub({ subscriptionState: state })) : url === VOIDED && method === "GET" ? voidedList(purchaseToken) : undefined);
      const got = await googleNotification(E, renewal(12), await push());
      expect(got.kind).toBe("renewed");
      expect(got.until).toBeGreaterThan(Date.now());
      expect((await googleNotification(E, voidedNotice(), await push())).kind).toBe("renewed");
    }
  });

  it("reads a voided purchase as revoked only when the voided list names it and the record shows it ended", async () => {
    routes = (url, method) => (url === GET ? Response.json(sub({ subscriptionState: "SUBSCRIPTION_STATE_EXPIRED" })) : url === VOIDED && method === "GET" ? voidedList("other", purchaseToken) : undefined);
    expect(await googleNotification(E, voidedNotice(), await push())).toEqual({ purchase: purchaseToken, kind: "revoked", id: "1" });
    expect(calls.find((c) => c.url === VOIDED)!.auth).toBe("Bearer ya29.token");
    routes = (url, method) => (url === GET ? Response.json(sub({ subscriptionState: "SUBSCRIPTION_STATE_EXPIRED" })) : url === VOIDED && method === "GET" ? voidedList("other") : undefined);
    expect((await googleNotification(E, voidedNotice(), await push())).kind).toBe("renewed");
  });

  it("follows the voided list's pages", async () => {
    routes = (url) =>
      url === GET
        ? Response.json(sub({ subscriptionState: "SUBSCRIPTION_STATE_EXPIRED" }))
        : url === VOIDED
          ? Response.json({ voidedPurchases: [{ purchaseToken: "x" }], tokenPagination: { nextPageToken: "p2" } })
          : url === `${VOIDED}&token=p2`
            ? voidedList(purchaseToken)
            : undefined;
    expect((await googleNotification(E, voidedNotice(), await push())).kind).toBe("revoked");
  });

  it("leaves alone a one-time purchase, a test message, another package, a purchase of ours that Google does not know and a product we do not sell", async () => {
    routes = serves(sub());
    const quiet = { purchase: "", kind: "renewed" };
    const oneTime = message({ packageName: PKG, voidedPurchaseNotification: { purchaseToken, orderId: "GPA.1", productType: 2 } });
    expect(await googleNotification(E, oneTime, await push())).toEqual(quiet);
    expect(await googleNotification(E, message({ packageName: PKG, testNotification: { version: "1.0" } }), await push())).toEqual(quiet);
    expect(await googleNotification(E, renewal(2, { packageName: "com.someone.else" }), await push())).toEqual(quiet);
    expect(await googleNotification(E, "not json", await push())).toEqual(quiet);
    expect(await googleNotification(E, JSON.stringify({ message: { data: "!!" } }), await push())).toEqual(quiet);
    routes = serves({}, 404);
    expect(await googleNotification(E, renewal(12), await push())).toEqual(quiet);
    routes = serves(sub({ lineItems: [{ productId: "com.alazy.alazy.coins", expiryTime: iso(Date.now() + day) }] }));
    expect(await googleNotification(E, renewal(12), await push())).toEqual(quiet);
  });

  it("refuses a push without the token, with a forged one, or made for someone else", async () => {
    routes = serves(sub());
    const body = renewal(12);
    await reject(googleNotification(E, body, null), /no push token/);
    await reject(googleNotification(E, body, "Bearer nonsense"), /no push token/);
    await reject(googleNotification(E, body, "Basic abc"), /no push token/);
    await reject(googleNotification(E, body, await push(claims(), { wrongKey: true })), /signature/);
    await reject(googleNotification(E, body, await push(claims(), { kid: "unknown" })), /signing key/);
    await reject(googleNotification(E, body, await push(claims(), { alg: "none" })), /RS256/);
    await reject(googleNotification(E, body, await push(claims({ iss: "https://evil.example" }))), /issuer/);
    await reject(googleNotification(E, body, await push(claims({ aud: "https://other.example/hook" }))), /for this service/);
    await reject(googleNotification(E, body, await push(claims({ email: "someone@else.iam.gserviceaccount.com" }))), /our subscription/);
    await reject(googleNotification(E, body, await push(claims({ email_verified: false }))), /our subscription/);
    await reject(googleNotification(E, body, await push(claims({ exp: Math.floor(Date.now() / 1000) - 3600 }))), /expired/);
    // Nothing was fetched before the push token passed.
    expect(calls.some((c) => c.url === GET)).toBe(false);
  });

  it("says so when the push settings or the service account are not set", async () => {
    const auth = await push();
    await expect(googleNotification({ ...E, PLAY_PUSH_AUDIENCE: undefined } as Cloudflare.Env, renewal(), auth)).rejects.toThrow(/not configured/);
    await expect(googleNotification({ ...E, PLAY_PUSH_SA: undefined } as Cloudflare.Env, renewal(), auth)).rejects.toThrow(/not configured/);
    await expect(googleNotification({ ...E, GOOGLE_PLAY_SA_JSON: undefined } as Cloudflare.Env, renewal(), auth)).rejects.toThrow(/not configured/);
  });
});
