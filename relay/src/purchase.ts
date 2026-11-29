import { DurableObject } from "cloudflare:workers";
import type { Store } from "./services";

type Kept = { account?: string; until: number; revoked?: boolean };

// A refund that arrives before the purchase was ever bound is remembered this long.
const UNBOUND_REVOKE_MS = 60 * 86_400_000;

// The store's purchase id is hashed before it names an object, so the relay
// never keeps it in the clear.
export async function purchaseKey(store: Store | "stripe", purchase: string): Promise<string> {
  return sha256(`lazy relay purchase v1\0${store}\0${purchase}`);
}

// What a purchase remembers of the account it paid for.
export const accountHash = (account: string) => sha256(`lazy relay purchase account v1\0${account}`);

async function sha256(text: string): Promise<string> {
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
  return Array.from(hash, (b) => b.toString(16).padStart(2, "0")).join("");
}

// One per store purchase: remembers, as a hash, which account it paid for, so a
// receipt that is shared or copied cannot lift the cap of a second account. It
// deletes itself when the paid period ends, so nothing links a purchase to an
// account after that, even if the account is deleted sooner. It also holds the
// purchase's paid-until time as renewals extend it and whether it was refunded,
// which the account's entitlements read, together with the account hash so a
// purchase that lapsed and was bound again never pays for its first account.
//
// What is not kept here is kept elsewhere: a Stripe customer id stays in the
// account's entitlements in the clear, so the customer can be deleted at Stripe
// when the account goes. Store purchases have no such record.
export class Purchase extends DurableObject<Cloudflare.Env> {
  async bind(account: string, until: number): Promise<boolean> {
    const mine = await accountHash(account);
    const kept = await this.ctx.storage.get<Kept>("bound");
    if (kept && kept.until > Date.now() && (kept.revoked || kept.account !== mine)) return false;
    const end = Math.max(until, kept?.until ?? 0);
    await this.ctx.storage.put("bound", { account: mine, until: end });
    await this.ctx.storage.setAlarm(end);
    return true;
  }

  // A store's renewal notice: only a purchase already bound to an account can run longer. A notice
  // that comes after the purchase deleted itself finds nothing to extend, and the app's next receipt
  // binds it again.
  async renew(until: number): Promise<void> {
    const kept = await this.ctx.storage.get<Kept>("bound");
    if (!kept?.account || kept.revoked || until <= kept.until) return;
    await this.ctx.storage.put("bound", { ...kept, until });
    await this.ctx.storage.setAlarm(until);
  }

  // A refund or revocation ends the purchase's time, and a later receipt for it binds nowhere.
  async revoke(): Promise<void> {
    const kept = (await this.ctx.storage.get<Kept>("bound")) ?? { until: Date.now() + UNBOUND_REVOKE_MS };
    await this.ctx.storage.put("bound", { ...kept, revoked: true });
    await this.ctx.storage.setAlarm(kept.until);
  }

  // A failed renewal shortens the time to its grace, whatever longer time was bound before.
  async cap(until: number): Promise<void> {
    const kept = await this.ctx.storage.get<Kept>("bound");
    if (!kept || kept.until <= until) return;
    await this.ctx.storage.put("bound", { ...kept, until });
    await this.ctx.storage.setAlarm(Math.max(until, Date.now()));
  }

  async state(): Promise<{ until: number; revoked: boolean; account?: string } | undefined> {
    const kept = await this.ctx.storage.get<Kept>("bound");
    return kept && kept.until > Date.now() ? { until: kept.until, revoked: Boolean(kept.revoked), account: kept.account } : undefined;
  }

  async alarm(): Promise<void> {
    const kept = await this.ctx.storage.get<{ until: number }>("bound");
    if (kept && kept.until > Date.now()) await this.ctx.storage.setAlarm(kept.until);
    else await this.ctx.storage.deleteAll();
  }
}
