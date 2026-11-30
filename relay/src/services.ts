import { APPLE_ROOT, fromBase64 } from "./appattest";
import type { IntegrityPayload } from "./integrity";
import type { KeySource, PublishedKey, Mailer } from "@sharedkit/kit/auth";
import type { Turnstile } from "./account/turnstile";
import { stripeApi } from "./stripe";
import { NotConfiguredError, ReceiptRejectedError, TokenGoneError } from "./errors";
import { APPLE_ROOT_G3 } from "./applecert";
import { storeVerifier } from "./stores";

export { NotConfiguredError, ReceiptRejectedError, TokenGoneError };

export type Store = "apple" | "google" | "microsoft";
export type Platform = "apns" | "fcm";

// What a receipt bought: the relay add-on or one of the Alazy plan's two billing periods.
export type Product = "relay" | "alazy-monthly" | "alazy-yearly";

// What a store's server notification says about a purchase already made.
export interface StoreEvent {
  purchase: string;
  kind: "revoked" | "renewed";
  // The new paid-until time of a renewal.
  until?: number;
  // The store's id for the notice, so one that is sent again is applied once.
  id?: string;
}

// The parts of a Stripe subscription the service reads.
export interface StripeSubscription {
  id?: string;
  status?: string;
  customer?: string | { id?: string };
  current_period_end?: number;
  latest_invoice?: string | { id?: string };
  metadata?: { account?: string };
  items?: { data?: { current_period_end?: number; price?: { id?: string } }[] };
}

export interface StripeApi {
  // A subscription as Stripe has it now.
  subscription(env: Cloudflare.Env, id: string): Promise<StripeSubscription | undefined>;
  // The Stripe customer of an account, made once.
  customer(env: Cloudflare.Env, account: string): Promise<string>;
  // A subscription Checkout Session for the customer, after expiring any still open; resolves to the page to send the buyer to.
  checkout(env: Cloudflare.Env, args: { account: string; customer: string; price: string }): Promise<{ url: string }>;
  // Stripe's billing portal, where a subscriber changes the card or stops paying.
  portal(env: Cloudflare.Env, customer: string): Promise<{ url: string }>;
  // Ends a subscription at once, giving back what it charged when `refund` is set. One that is already over is left alone.
  cancel(env: Cloudflare.Env, subscription: string, refund?: boolean): Promise<void>;
  // Cancels whatever still bills the customer, then deletes the customer.
  dropCustomer(env: Cloudflare.Env, customer: string): Promise<void>;
  // The subscription a charge paid for, found through its invoice, with the account it was made for (absent on one that is not ours).
  subscriptionOfCharge(env: Cloudflare.Env, charge: string): Promise<{ id: string; status: string; account?: string } | undefined>;
  // Whether every refund of the charge was made by this service (a duplicate given back).
  refundedByUs(env: Cloudflare.Env, charge: string): Promise<boolean>;
  // Whether an invoice has been paid.
  invoicePaid(env: Cloudflare.Env, invoice: string): Promise<boolean>;
}

export interface PurchaseVerifier {
  // Resolves to the time the purchase pays up to, in ms since the epoch, and
  // the store's own id for the purchase (Apple's original transaction id,
  // Google's purchase token, Microsoft's purchase id for the buyer, not the
  // add-on's product Store ID, which every buyer shares), which stays the same
  // across renewals. A real check also confirms that the purchase was made
  // for this account: Apple's appAccountToken or Google's obfuscatedAccountId
  // is set to the relay's account token at purchase time.
  // `product` is which product the receipt is for, from productOf over the store's own product id;
  // a receipt that does not say is the relay add-on.
  // A purchase that is expired, refunded, revoked or made for another account is a ReceiptRejectedError.
  verify(store: Store, receipt: string, accountToken: string, env: Cloudflare.Env): Promise<{ until: number; purchase: string; product?: Product }>;
  // Checks a store's signed server notification (Apple's, Google's) and says what it reports; `authorization`
  // is the request's Authorization header (Google's push carries its proof there).
  // Throws ReceiptRejectedError when the signature or the body is wrong, and NotConfiguredError when unset.
  // A notice that needs no action comes back as "renewed" without a time.
  notification?(store: Store, body: string, env: Cloudflare.Env, authorization?: string | null): Promise<StoreEvent>;
  // Called once the purchase is bound to the account and granted, for a store that wants each purchase
  // acknowledged (Google refunds an unacknowledged one after three days).
  acknowledge?(store: Store, receipt: string, env: Cloudflare.Env): Promise<void>;
}

export interface PushSender {
  send(platform: Platform, token: string, message: { room: string }): Promise<void>;
}

export interface IntegrityDecoder {
  // Has Google decode a Play Integrity token; needs a service account the relay does not hold yet.
  decode(token: string): Promise<IntegrityPayload>;
}

export interface Services {
  verifier: PurchaseVerifier;
  push: PushSender;
  integrity: IntegrityDecoder;
  stripe: StripeApi;
  // The roots App Attest chains must lead to; only tests use another.
  appleRoots: Uint8Array[];
  // The roots the App Store's signed transactions must chain to; only tests use another.
  appleStoreRoots: Uint8Array[];
  keys: KeySource;
  // Left unset, the account service sends through Resend with its own environment.
  mailer?: Mailer;
  // Left unset, Cloudflare Turnstile is asked with the Worker's own secret.
  turnstile?: Turnstile;
}

// The stores' receipt checks and the APNs and FCM clients need keys that are
// not set up yet; until they are, every call says so.
const notConfigured: Services = {
  verifier: storeVerifier,
  push: {
    async send(platform) {
      throw new NotConfiguredError(`${platform} is not configured`);
    },
  },
  integrity: {
    async decode() {
      throw new NotConfiguredError("Play Integrity is not configured");
    },
  },
  stripe: {
    subscription: (env, id) => stripeApi.subscription(env, id),
    customer: (env, account) => stripeApi.customer(env, account),
    checkout: (env, args) => stripeApi.checkout(env, args),
    portal: (env, customer) => stripeApi.portal(env, customer),
    cancel: (env, sub, refund) => stripeApi.cancel(env, sub, refund),
    dropCustomer: (env, customer) => stripeApi.dropCustomer(env, customer),
    subscriptionOfCharge: (env, charge) => stripeApi.subscriptionOfCharge(env, charge),
    refundedByUs: (env, charge) => stripeApi.refundedByUs(env, charge),
    invoicePaid: (env, invoice) => stripeApi.invoicePaid(env, invoice),
  },
  appleRoots: [fromBase64(APPLE_ROOT)],
  appleStoreRoots: [fromBase64(APPLE_ROOT_G3)],
  keys: publishedKeys(),
};

let current = notConfigured;

export const services = (): Services => current;

export function useServices(s?: Partial<Services>): void {
  current = { ...notConfigured, ...s };
}

const KEY_URLS = { apple: "https://appleid.apple.com/auth/keys", google: "https://www.googleapis.com/oauth2/v3/certs" };
const KEYS_KEEP_MS = 3_600_000;
const KEYS_RETRY_MS = 300_000;
const KEYS_FAILED_MS = 30_000;

// Providers rotate keys now and then, so an unknown id triggers one fetch, at most every few minutes.
function publishedKeys(): KeySource {
  const cache = new Map<string, { keys: PublishedKey[]; at: number }>();
  const failed = new Map<string, number>();
  return {
    async get(provider, kid) {
      const now = Date.now();
      const kept = cache.get(provider);
      const find = (keys: PublishedKey[]) => keys.find((k) => k.kid === kid);
      if (kept && now - kept.at < KEYS_KEEP_MS && find(kept.keys)) return find(kept.keys);
      if (kept && now - kept.at < KEYS_RETRY_MS) return undefined;
      // A provider that is down is not asked again for a little while.
      if (now - (failed.get(provider) ?? 0) < KEYS_FAILED_MS) throw new Error(`${provider} keys are unavailable`);
      try {
        const res = await fetch(KEY_URLS[provider]);
        if (!res.ok) throw new Error(`${provider} keys answered ${res.status}`);
        const keys = ((await res.json()) as { keys: PublishedKey[] }).keys;
        cache.set(provider, { keys, at: now });
        return find(keys);
      } catch (e) {
        failed.set(provider, now);
        throw e;
      }
    },
  };
}
