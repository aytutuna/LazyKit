import { appleNotification, verifyApple } from "./apple";
import { NotConfiguredError } from "./errors";
import { acknowledgeGoogle, googleNotification, verifyGoogle } from "./google";
import type { PurchaseVerifier } from "./services";

// TODO: the relay add-on on Windows. It would go through the Microsoft Store collections API
// (collections.mp.microsoft.com, with an Entra service identity and the buyer's Store ID key), but a Microsoft
// purchase carries no account id to compare with the account token, so one purchase could pay for any account
// until that is settled. Until then Microsoft receipts answer 501.
export const storeVerifier: PurchaseVerifier = {
  async verify(store, receipt, accountToken, env) {
    if (store === "apple") return verifyApple(env, receipt, accountToken);
    if (store === "google") return verifyGoogle(env, receipt, accountToken);
    throw new NotConfiguredError("microsoft receipts are not configured");
  },
  async notification(store, body, env, authorization) {
    if (store === "apple") return appleNotification(env, body);
    if (store === "google") return googleNotification(env, body, authorization);
    throw new NotConfiguredError(`${store} notices are not configured`);
  },
  async acknowledge(store, receipt, env) {
    if (store === "google") await acknowledgeGoogle(env, receipt);
  },
};
