import { fromBase64, toBase64Url } from "./appattest";
import { parseCert, verifyCertSignature } from "./asn1";
import { NotConfiguredError, ReceiptRejectedError } from "./errors";
import { planOf, productOf } from "./plan";
import { services, type Product, type StoreEvent } from "./services";

// Marks only Apple's own signing certificates carry; any other certificate the root has signed is refused.
const INTERMEDIATE_MARK = "1.2.840.113635.100.6.2.1";
const LEAF_MARK = "1.2.840.113635.100.6.11.1";

const PRODUCTION = "https://api.storekit.itunes.apple.com";
const SANDBOX = "https://api.storekit-sandbox.itunes.apple.com";
const MAX_JWS = 16_384;
const FETCH_TIMEOUT_MS = 10_000;
const CLOCK_SLACK_MS = 5 * 60_000;

type Claims = Record<string, unknown>;

const text = new TextEncoder();
const same = (a: Uint8Array, b: Uint8Array) => a.length === b.length && a.every((v, i) => v === b[i]);

function part(s: string): Claims {
  try {
    const v = JSON.parse(new TextDecoder().decode(fromBase64(s)));
    if (v && typeof v === "object" && !Array.isArray(v)) return v;
  } catch {}
  throw new ReceiptRejectedError("not a signed transaction");
}

// The claims of a JWS Apple signed: ES256 by a leaf that chains through Apple's intermediate to the pinned root.
// The certificates must have been valid when Apple signed, as its own libraries check.
export async function verifyJws(jws: unknown, roots: Uint8Array[], now = Date.now()): Promise<Claims> {
  try {
    if (typeof jws !== "string" || jws.length > MAX_JWS) throw new ReceiptRejectedError("not a signed transaction");
    const parts = jws.split(".");
    if (parts.length !== 3) throw new ReceiptRejectedError("not a signed transaction");
    const header = part(parts[0]);
    const x5c = header.x5c;
    if (header.alg !== "ES256" || !Array.isArray(x5c) || x5c.length !== 3 || !x5c.every((c) => typeof c === "string")) {
      throw new ReceiptRejectedError("not signed the way Apple signs");
    }
    const ders = (x5c as string[]).map(fromBase64);
    const [leaf, intermediate, top] = ders.map(parseCert);
    if (!roots.some((r) => same(r, ders[2]))) throw new ReceiptRejectedError("not signed by Apple's root");
    if (!leaf.extensions.has(LEAF_MARK) || !intermediate.extensions.has(INTERMEDIATE_MARK) || !intermediate.ca) {
      throw new ReceiptRejectedError("not one of Apple's signing certificates");
    }
    if (!(await verifyCertSignature(leaf, intermediate.spki)) || !(await verifyCertSignature(intermediate, top.spki))) {
      throw new ReceiptRejectedError("certificate chain is wrong");
    }
    const key = await crypto.subtle.importKey("spki", leaf.spki as Uint8Array<ArrayBuffer>, { name: "ECDSA", namedCurve: "P-256" }, false, ["verify"]);
    const ok = await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, key, fromBase64(parts[2]) as Uint8Array<ArrayBuffer>, text.encode(`${parts[0]}.${parts[1]}`));
    if (!ok) throw new ReceiptRejectedError("bad signature");
    // Only a signed date is trusted, so it is read after the signature.
    const claims = part(parts[1]);
    const signed = typeof claims.signedDate === "number" ? claims.signedDate : now;
    if (signed > now + CLOCK_SLACK_MS) throw new ReceiptRejectedError("signed in the future");
    if (![leaf, intermediate, top].every((c) => c.notBefore <= signed && signed <= c.notAfter)) {
      throw new ReceiptRejectedError("certificate was not valid when signed");
    }
    return claims;
  } catch (e) {
    if (e instanceof ReceiptRejectedError) throw e;
    // Bad base64, a key that is not on the curve, a certificate that does not parse.
    throw new ReceiptRejectedError("unreadable signed transaction");
  }
}

const list = (s?: string) => (s ?? "").split(",").map((x) => x.trim()).filter(Boolean);

// The bundle ids of our apps, from "<team id>.<bundle id>".
const bundles = (env: Cloudflare.Env) => list(env.APPLE_APP_IDS).map((id) => id.slice(id.indexOf(".") + 1));

// Nothing is bound or renewed until the key for Apple's API is in place, so until then notices are not taken either.
function configured(env: Cloudflare.Env): void {
  if (bundles(env).length === 0 || !env.APPLE_IAP_KEY || !env.APPLE_IAP_KEY_ID || !env.APPLE_ISSUER_ID) throw new NotConfiguredError("apple purchases are not configured");
}

interface Transaction {
  bundleId: string;
  id: string;
  original: string;
  product?: Product;
  expires: number;
  revoked: boolean;
  token?: string;
  environment: "Production" | "Sandbox";
}

// What a signed transaction says, once it is known to be ours: one of our apps, an environment we accept.
function readTransaction(env: Cloudflare.Env, c: Claims): Transaction {
  const { bundleId, transactionId, originalTransactionId, productId, expiresDate, revocationDate, appAccountToken, environment } = c;
  if (typeof bundleId !== "string" || !bundles(env).includes(bundleId)) throw new ReceiptRejectedError("not one of our apps");
  const id = /^\d{1,20}$/;
  if (typeof originalTransactionId !== "string" || !id.test(originalTransactionId) || typeof transactionId !== "string" || !id.test(transactionId)) {
    throw new ReceiptRejectedError("no transaction id");
  }
  if (environment !== "Production" && environment !== "Sandbox") throw new ReceiptRejectedError("unknown environment");
  // Sandbox purchases are free, so the live Worker takes them only while App Review and TestFlight need it.
  if (environment === "Sandbox" && env.APPLE_IAP_SANDBOX !== "1") throw new ReceiptRejectedError("sandbox purchases are not accepted");
  return {
    bundleId,
    id: transactionId,
    original: originalTransactionId,
    product: typeof productId === "string" ? productOf(env, productId) : undefined,
    expires: typeof expiresDate === "number" ? expiresDate : 0,
    revoked: revocationDate !== undefined && revocationDate !== null,
    token: typeof appAccountToken === "string" ? appAccountToken.toLowerCase() : undefined,
    environment,
  };
}

// The App Store Server API's bearer token: ES256 over the shared In-App Purchase key, five minutes long.
async function apiToken(env: Cloudflare.Env, bundleId: string): Promise<string> {
  const pem = env.APPLE_IAP_KEY!.replace(/-----[A-Z ]+-----|\s/g, "");
  const key = await crypto.subtle.importKey("pkcs8", fromBase64(pem) as Uint8Array<ArrayBuffer>, { name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
  const now = Math.floor(Date.now() / 1000);
  const head = toBase64Url(text.encode(JSON.stringify({ alg: "ES256", kid: env.APPLE_IAP_KEY_ID, typ: "JWT" })));
  const body = toBase64Url(text.encode(JSON.stringify({ iss: env.APPLE_ISSUER_ID, iat: now, exp: now + 300, aud: "appstoreconnect-v1", bid: bundleId })));
  const sig = new Uint8Array(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, text.encode(`${head}.${body}`)));
  return `${head}.${body}.${toBase64Url(sig)}`;
}

interface Status {
  status?: number;
  originalTransactionId?: string;
  signedTransactionInfo?: string;
  signedRenewalInfo?: string;
}

// Where a subscription stands now, as Apple answers for one of its transactions; undefined when Apple has no such transaction.
async function subscriptionStatus(env: Cloudflare.Env, tx: Transaction): Promise<Status | undefined> {
  const base = tx.environment === "Sandbox" ? SANDBOX : PRODUCTION;
  const res = await fetch(`${base}/inApps/v1/subscriptions/${encodeURIComponent(tx.id)}`, {
    headers: { Authorization: `Bearer ${await apiToken(env, tx.bundleId)}` },
    signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
  });
  if (res.status === 404) return undefined;
  if (!res.ok) throw new Error(`App Store Server API answered ${res.status}`);
  const body = (await res.json()) as { data?: { lastTransactions?: Status[] }[] };
  return (body.data ?? []).flatMap((g) => g.lastTransactions ?? []).find((t) => t.originalTransactionId === tx.original);
}

// The receipt is the signed transaction the app got from StoreKit. It proves what was bought and for whom; whether the
// subscription is still paid, refunded or revoked is asked of Apple, since a transaction signed earlier says nothing of that.
export async function verifyApple(env: Cloudflare.Env, receipt: string, accountToken: string): Promise<{ until: number; purchase: string; product: Product }> {
  configured(env);
  const roots = services().appleStoreRoots;
  const tx = readTransaction(env, await verifyJws(receipt, roots));
  if (!tx.product) throw new ReceiptRejectedError("not a product we sell");
  if (tx.token !== accountToken.toLowerCase()) throw new ReceiptRejectedError("bought for another account");

  const last = await subscriptionStatus(env, tx);
  if (!last) throw new ReceiptRejectedError("Apple has no such subscription");
  const now = readTransaction(env, await verifyJws(last.signedTransactionInfo, roots));
  if (now.environment !== tx.environment || now.product !== tx.product || now.token !== tx.token) throw new ReceiptRejectedError("Apple's record differs");
  if (now.revoked || last.status === 5) throw new ReceiptRejectedError("refunded or revoked");
  // 1 active, 2 expired, 3 in billing retry, 4 in the billing grace period, 5 revoked
  if (last.status !== 1 && last.status !== 4) throw new ReceiptRejectedError("subscription is not paid");
  let until = now.expires;
  if (last.status === 4 && last.signedRenewalInfo) {
    const renewal = await verifyJws(last.signedRenewalInfo, roots);
    if (typeof renewal.gracePeriodExpiresDate === "number") until = Math.max(until, renewal.gracePeriodExpiresDate);
  }
  if (until <= Date.now()) throw new ReceiptRejectedError("subscription has ended");
  return { until, purchase: tx.original, product: tx.product };
}

// Notification types that end a purchase's time at once. EXPIRED is not among them: the paid time was already
// recorded, and Apple reuses the original transaction id when the person subscribes again.
const ENDED = new Set(["REFUND", "REVOKE"]);

// App Store Server Notifications V2: the signed payload says which transaction changed and how. A renewal carries
// the new expiry; renewing only ever extends a purchase already bound to an account, so every other type reports
// the transaction's expiry too, which changes nothing. A refund or revocation is checked with Apple's status API as
// a receipt is: it ends the purchase unless the subscription's latest transaction is unrevoked, paid and still
// running. That is what a refund of one earlier period leaves, and then the purchase keeps the later period.
export async function appleNotification(env: Cloudflare.Env, body: string): Promise<StoreEvent> {
  configured(env);
  let signed: unknown;
  try {
    signed = JSON.parse(body)?.signedPayload;
  } catch {
    throw new ReceiptRejectedError("not a notification");
  }
  const roots = services().appleStoreRoots;
  const payload = await verifyJws(signed, roots);
  const data = payload.data as Claims | undefined;
  const type = payload.notificationType;
  if (typeof type !== "string" || !data) throw new ReceiptRejectedError("not a notification");
  const tx = readTransaction(env, await verifyJws(data.signedTransactionInfo, roots));
  // A product we do not sell is not ours to act on, and Apple should not send it again.
  if (!tx.product) return { purchase: tx.original, kind: "renewed" };
  const id = typeof payload.notificationUUID === "string" ? payload.notificationUUID : undefined;
  if (ENDED.has(type) || tx.revoked) {
    const last = await subscriptionStatus(env, tx);
    if (last) {
      const now = readTransaction(env, await verifyJws(last.signedTransactionInfo, roots));
      if (now.product && tx.product && planOf(now.product) === planOf(tx.product) && !now.revoked && (last.status === 1 || last.status === 4) && now.expires > Date.now()) {
        return { purchase: tx.original, kind: "renewed", until: now.expires, id };
      }
    }
    return { purchase: tx.original, kind: "revoked", id };
  }
  return { purchase: tx.original, kind: "renewed", until: tx.expires > 0 ? tx.expires : undefined, id };
}
