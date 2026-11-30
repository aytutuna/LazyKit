import { fromBase64, toBase64Url } from "./appattest";
import { NotConfiguredError, ReceiptRejectedError } from "./errors";
import { productOf } from "./plan";
import { services, type Product, type StoreEvent } from "./services";

const API = "https://androidpublisher.googleapis.com/androidpublisher/v3/applications";
const TOKEN_URL = "https://oauth2.googleapis.com/token";
const SCOPE = "https://www.googleapis.com/auth/androidpublisher";
const FETCH_TIMEOUT_MS = 10_000;
const MAX_RECEIPT = 4096;
const LEEWAY_S = 60;

const text = new TextEncoder();
const list = (s?: string) => (s ?? "").split(",").map((x) => x.trim()).filter(Boolean);

interface ServiceAccount {
  client_email: string;
  private_key: string;
}

function serviceAccount(env: Cloudflare.Env): ServiceAccount {
  if (!env.GOOGLE_PLAY_SA_JSON) throw new NotConfiguredError("Google Play receipts are not configured");
  try {
    const sa = JSON.parse(env.GOOGLE_PLAY_SA_JSON);
    if (typeof sa.client_email === "string" && typeof sa.private_key === "string") return sa;
  } catch {}
  throw new NotConfiguredError("GOOGLE_PLAY_SA_JSON is not a service account key");
}

// One access token per isolate, until a minute before it ends.
let access: { email: string; token: string; until: number } | undefined;

async function accessToken(env: Cloudflare.Env): Promise<string> {
  const sa = serviceAccount(env);
  if (access && access.email === sa.client_email && access.until > Date.now() + 60_000) return access.token;
  const pem = sa.private_key.replace(/-----[A-Z ]+-----|\s/g, "");
  const key = await crypto.subtle.importKey("pkcs8", fromBase64(pem) as Uint8Array<ArrayBuffer>, { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }, false, ["sign"]);
  const now = Math.floor(Date.now() / 1000);
  const head = toBase64Url(text.encode(JSON.stringify({ alg: "RS256", typ: "JWT" })));
  const body = toBase64Url(text.encode(JSON.stringify({ iss: sa.client_email, scope: SCOPE, aud: TOKEN_URL, iat: now, exp: now + 3600 })));
  const sig = new Uint8Array(await crypto.subtle.sign("RSASSA-PKCS1-v1_5", key, text.encode(`${head}.${body}`)));
  const res = await fetch(TOKEN_URL, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer", assertion: `${head}.${body}.${toBase64Url(sig)}` }),
    signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
  });
  if (!res.ok) throw new Error(`Google's token endpoint answered ${res.status}`);
  const { access_token, expires_in } = (await res.json()) as { access_token?: string; expires_in?: number };
  if (!access_token) throw new Error("Google's token endpoint gave no token");
  access = { email: sa.client_email, token: access_token, until: Date.now() + (expires_in ?? 3600) * 1000 };
  return access_token;
}

async function call(env: Cloudflare.Env, path: string, init: RequestInit = {}): Promise<Response> {
  return fetch(`${API}/${path}`, { ...init, headers: { ...(init.headers as Record<string, string> | undefined), Authorization: `Bearer ${await accessToken(env)}` }, signal: AbortSignal.timeout(FETCH_TIMEOUT_MS) });
}

// The parts of purchases.subscriptionsv2 the check reads.
interface Subscription {
  subscriptionState?: string;
  acknowledgementState?: string;
  linkedPurchaseToken?: string;
  // Present on a purchase a licence tester made.
  testPurchase?: object;
  lineItems?: { productId?: string; expiryTime?: string }[];
  externalAccountIdentifiers?: { obfuscatedExternalAccountId?: string };
}

// Google's record of a purchase token; undefined when the token is not one of this package's (404, 400) or has been purged (410).
async function fetchSubscription(env: Cloudflare.Env, pkg: string, token: string): Promise<Subscription | undefined> {
  const res = await call(env, `${encodeURIComponent(pkg)}/purchases/subscriptionsv2/tokens/${encodeURIComponent(token)}`);
  if (res.status === 404 || res.status === 400 || res.status === 410) return undefined;
  if (!res.ok) throw new Error(`Android Publisher API answered ${res.status}`);
  return (await res.json()) as Subscription;
}

interface Receipt {
  packageName: string;
  productId: string;
  purchaseToken: string;
}

// The receipt is what the Play Billing Library gives the app for a purchase, as JSON.
function readReceipt(env: Cloudflare.Env, raw: string): Receipt {
  let r: Partial<Receipt> = {};
  try {
    if (raw.length <= MAX_RECEIPT) r = JSON.parse(raw);
  } catch {}
  if (typeof r.packageName !== "string" || typeof r.productId !== "string" || typeof r.purchaseToken !== "string" || !r.purchaseToken) {
    throw new ReceiptRejectedError("not a Google Play purchase");
  }
  if (!list(env.PLAY_PACKAGES).includes(r.packageName)) throw new ReceiptRejectedError("not one of our apps");
  return r as Receipt;
}

// What a subscription is worth now, and the product it is for; nothing when it is not paid.
function standing(env: Cloudflare.Env, s: Subscription, now = Date.now()): { until: number; product: Product } | undefined {
  const item = s.lineItems?.find((l) => l.productId && productOf(env, l.productId));
  const product = item?.productId && productOf(env, item.productId);
  const expiry = Date.parse(item?.expiryTime ?? "");
  if (!product || !Number.isFinite(expiry)) return undefined;
  // A cancelled subscription still runs to its end. In the grace period after a failed renewal the person stays
  // subscribed while Google retries; Google's documentation does not say whether expiryTime then holds the end of
  // the grace period, so it is taken as given and nothing is added to it.
  const paid = ["SUBSCRIPTION_STATE_ACTIVE", "SUBSCRIPTION_STATE_CANCELED", "SUBSCRIPTION_STATE_IN_GRACE_PERIOD"].includes(s.subscriptionState ?? "");
  return paid && expiry > now ? { until: expiry, product } : undefined;
}

export async function verifyGoogle(env: Cloudflare.Env, raw: string, accountToken: string): Promise<{ until: number; purchase: string; product: Product }> {
  serviceAccount(env);
  const r = readReceipt(env, raw);
  const s = await fetchSubscription(env, r.packageName, r.purchaseToken);
  if (!s) throw new ReceiptRejectedError("Google has no such purchase");
  const id = s.externalAccountIdentifiers?.obfuscatedExternalAccountId;
  if (!id || id.toLowerCase() !== accountToken.toLowerCase()) throw new ReceiptRejectedError("bought for another account");
  if (s.testPurchase && env.PLAY_TEST_PURCHASES !== "1") throw new ReceiptRejectedError("test purchases are not accepted");
  const paid = standing(env, s);
  if (!paid) throw new ReceiptRejectedError("subscription is not paid, or not a product we sell");
  return { ...paid, purchase: r.purchaseToken };
}

// Acknowledges a purchase that has been bound to its account; Google refunds one left alone for three days.
export async function acknowledgeGoogle(env: Cloudflare.Env, raw: string): Promise<void> {
  const r = readReceipt(env, raw);
  const s = await fetchSubscription(env, r.packageName, r.purchaseToken);
  if (s) await acknowledgePending(env, r.packageName, r.purchaseToken, s);
}

const ACKNOWLEDGED = "ACKNOWLEDGEMENT_STATE_ACKNOWLEDGED";

async function acknowledgePending(env: Cloudflare.Env, pkg: string, token: string, s: Subscription): Promise<void> {
  if (s.acknowledgementState !== "ACKNOWLEDGEMENT_STATE_PENDING") return;
  const productId = s.lineItems?.find((l) => l.productId && productOf(env, l.productId))?.productId;
  if (!productId) return;
  const res = await call(env, `${encodeURIComponent(pkg)}/purchases/subscriptions/${encodeURIComponent(productId)}/tokens/${encodeURIComponent(token)}:acknowledge`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: "{}",
  });
  if (res.ok) return;
  // A 400 is also what Google answers to a request it cannot read, so it counts as done only when the record says so.
  if (res.status === 400 && (await fetchSubscription(env, pkg, token))?.acknowledgementState === ACKNOWLEDGED) return;
  throw new Error(`Android Publisher API answered ${res.status} to an acknowledgement`);
}

// Whether purchases.voidedpurchases.list (subscriptions, the last 30 days) names the token.
async function isVoided(env: Cloudflare.Env, pkg: string, token: string): Promise<boolean> {
  let page = "";
  for (let i = 0; i < 5; i++) {
    const res = await call(env, `${encodeURIComponent(pkg)}/purchases/voidedpurchases?type=1&maxResults=1000${page && `&token=${encodeURIComponent(page)}`}`);
    if (!res.ok) throw new Error(`Android Publisher API answered ${res.status} to the voided purchases`);
    const body = (await res.json()) as { voidedPurchases?: { purchaseToken?: string }[]; tokenPagination?: { nextPageToken?: string } };
    if (body.voidedPurchases?.some((v) => v.purchaseToken === token)) return true;
    page = body.tokenPagination?.nextPageToken ?? "";
    if (!page) break;
  }
  return false;
}

const claimsOf = (s: string): Record<string, unknown> => {
  try {
    const v = JSON.parse(new TextDecoder().decode(fromBase64(s)));
    if (v && typeof v === "object" && !Array.isArray(v)) return v;
  } catch {}
  throw new ReceiptRejectedError("not a token");
};

// The OIDC token Pub/Sub puts on a push: Google's signature, our audience, and the service account the subscription
// was set up to push as.
async function checkPush(env: Cloudflare.Env, authorization: string | null | undefined, now = Date.now()): Promise<void> {
  if (!env.PLAY_PUSH_AUDIENCE || !env.PLAY_PUSH_SA) throw new NotConfiguredError("Google Play notices are not configured");
  const token = /^Bearer (\S{1,8192})$/.exec(authorization ?? "")?.[1];
  const pieces = token?.split(".");
  if (!pieces || pieces.length !== 3) throw new ReceiptRejectedError("no push token");
  const head = claimsOf(pieces[0]);
  if (head.alg !== "RS256" || typeof head.kid !== "string") throw new ReceiptRejectedError("push token is not signed with RS256");
  const jwk = await services().keys.get("google", head.kid);
  if (!jwk) throw new ReceiptRejectedError("unknown signing key");
  let ok = false;
  try {
    const key = await crypto.subtle.importKey("jwk", { kty: jwk.kty, n: jwk.n, e: jwk.e, alg: "RS256", ext: true }, { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }, false, ["verify"]);
    ok = await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key, fromBase64(pieces[2]) as Uint8Array<ArrayBuffer>, text.encode(`${pieces[0]}.${pieces[1]}`));
  } catch {}
  if (!ok) throw new ReceiptRejectedError("bad signature");
  const c = claimsOf(pieces[1]);
  const nowS = Math.floor(now / 1000);
  if (c.iss !== "https://accounts.google.com" && c.iss !== "accounts.google.com") throw new ReceiptRejectedError("wrong issuer");
  if (c.aud !== env.PLAY_PUSH_AUDIENCE) throw new ReceiptRejectedError("not made for this service");
  if (c.email !== env.PLAY_PUSH_SA || c.email_verified !== true) throw new ReceiptRejectedError("not sent by our subscription");
  if (typeof c.exp !== "number" || c.exp + LEEWAY_S < nowS) throw new ReceiptRejectedError("push token has expired");
}

interface Developer {
  packageName?: string;
  subscriptionNotification?: { notificationType?: number; purchaseToken?: string };
  voidedPurchaseNotification?: { purchaseToken?: string; productType?: number };
}

const SUBSCRIPTION_REVOKED = 12;
// RECOVERED, RENEWED, RESTARTED
const RENEWALS = new Set([1, 2, 7]);
const SUBSCRIPTION_PRODUCT = 1;

// A real-time developer notification, pushed by Pub/Sub. What it says is not taken as it stands: the purchase is
// fetched again, and only the revocation itself rests on Google's word, since the record then looks merely expired.
export async function googleNotification(env: Cloudflare.Env, body: string, authorization?: string | null): Promise<StoreEvent> {
  serviceAccount(env);
  await checkPush(env, authorization);
  const nothing: StoreEvent = { purchase: "", kind: "renewed" };
  let dev: Developer;
  let id: string | undefined;
  try {
    const message = (JSON.parse(body) as { message?: { data?: string; messageId?: string } }).message;
    id = typeof message?.messageId === "string" ? message.messageId : undefined;
    dev = typeof message?.data === "string" ? claimsOf(message.data) : {};
  } catch {
    return nothing;
  }
  const pkg = dev.packageName;
  const sub = dev.subscriptionNotification;
  const voided = dev.voidedPurchaseNotification;
  const token = sub?.purchaseToken ?? (voided?.productType === SUBSCRIPTION_PRODUCT ? voided.purchaseToken : undefined);
  // Test messages, one-time purchases and other packages are for no one here.
  if (!pkg || !list(env.PLAY_PACKAGES).includes(pkg) || typeof token !== "string" || !token) return nothing;
  const s = await fetchSubscription(env, pkg, token);
  if (!s) return nothing;
  const sold = s.lineItems?.some((l) => l.productId && productOf(env, l.productId));
  if (!sold) return nothing;
  // The push body is not signed by anyone, so a revocation is taken only when Google's own record agrees: the
  // subscription has ended, and for a voided purchase the voided list names the token. A refund of one period of a
  // subscription that goes on (a later paid period in the record) therefore does not end it.
  if (voided || sub?.notificationType === SUBSCRIPTION_REVOKED) {
    if (s.subscriptionState === "SUBSCRIPTION_STATE_EXPIRED" && (!voided || (await isVoided(env, pkg, token)))) return { purchase: token, kind: "revoked", id };
    return { purchase: token, kind: "renewed", until: standing(env, s)?.until, id };
  }
  // A renewal notice acknowledges a purchase whose first acknowledgement failed. The first purchase's own notice
  // does not: nothing here knows the account token belongs to a real account, and acknowledging a purchase that
  // never gets bound would stop Google refunding it. The app covers the first three days by posting its pending
  // purchases again on launch.
  if (sub?.notificationType !== undefined && RENEWALS.has(sub.notificationType) && standing(env, s)) await acknowledgePending(env, pkg, token, s);
  return { purchase: token, kind: "renewed", until: standing(env, s)?.until, id };
}
