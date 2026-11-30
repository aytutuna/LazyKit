declare namespace Cloudflare {
  interface GlobalProps {
    mainModule: typeof import("./index");
  }
  interface Env {
    ROOMS: DurableObjectNamespace<import("./room").Room>;
    GROUPS: DurableObjectNamespace<import("./group").Group>;
    PURCHASES: DurableObjectNamespace<import("./purchase").Purchase>;
    QUOTAS: DurableObjectNamespace<import("./quota").Quota>;
    ACCOUNTS: DurableObjectNamespace<import("./account/account").Account>;
    IDENTITIES: DurableObjectNamespace<import("./account/identity").Identity>;
    BUDGET: DurableObjectNamespace<import("./account/account").Budget>;
    SPENT: DurableObjectNamespace<import("./account/account").Spent>;
    ADDRESSES: DurableObjectNamespace<import("./account/account").Address>;
    ENTITLEMENTS: DurableObjectNamespace<import("./account/entitlements").Entitlement>;
    // Optional service bindings to other apps' data, one per app, named APPDATA_<APP> (APPDATA_ALAZY).
    // Each exposes export(account) and erase(account) over RPC.
    APPDATA_ALAZY?: import("./account/api").BoundAppData;
    APPLE_APP_IDS?: string;
    APPLE_ATTEST_ENV?: string;
    PLAY_PACKAGES?: string;
    ACCOUNT_APPS?: string;
    APPLE_SIGNIN_IDS?: string;
    GOOGLE_CLIENT_IDS?: string;
    PASSWORD_STAGES?: string;
    ACCOUNT_KEY?: string;
    ID_KEY?: string;
    MAIL_DAILY_CAP?: string;
    TURNSTILE_SECRET?: string;
    TURNSTILE_HOSTNAMES?: string;
    RESEND_API_KEY?: string;
    MAIL_FROM?: string;
    DEV_MAIL_URL?: string;
    DEV_TURNSTILE?: string;
    // The store product ids of the Alazy plan, and the relay add-on's where one is set.
    ALAZY_MONTHLY_ID?: string;
    ALAZY_YEARLY_ID?: string;
    RELAY_PRODUCT_ID?: string;
    // The App Store Server API key (the shared In-App Purchase key, a .p8), its id and the issuer id; Worker secrets.
    // APPLE_IAP_SANDBOX=1 accepts sandbox purchases, for App Review and TestFlight.
    APPLE_IAP_KEY?: string;
    APPLE_IAP_KEY_ID?: string;
    APPLE_ISSUER_ID?: string;
    APPLE_IAP_SANDBOX?: string;
    // Google Play: the service account key (JSON, a Worker secret) that reads purchases, and what the Pub/Sub push
    // must carry: the audience of its OIDC token and the service account it pushes as.
    GOOGLE_PLAY_SA_JSON?: string;
    PLAY_PUSH_AUDIENCE?: string;
    PLAY_PUSH_SA?: string;
    // PLAY_TEST_PURCHASES=1 accepts purchases licence testers made, for App Review and internal testing.
    PLAY_TEST_PURCHASES?: string;
    // Stripe, test mode until Aytu says otherwise: the Lazy account's keys, the two prices and the page the buyer returns to.
    STRIPE_SECRET_KEY?: string;
    STRIPE_WEBHOOK_SECRET?: string;
    STRIPE_PRICE_MONTHLY?: string;
    STRIPE_PRICE_YEARLY?: string;
    // The Alazy billing portal configuration (bpc_...). The account's default one is Lazy Collect's, so none is not a fallback.
    STRIPE_PORTAL_CONFIG?: string;
    STRIPE_RETURN_URL?: string;
  }
}
