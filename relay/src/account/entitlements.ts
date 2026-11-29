import { DurableObject } from "cloudflare:workers";
import { accountHash } from "../purchase";
import { services } from "../services";

export type Plan = "relay" | "alazy";

// What an account has paid for, as the time each plan runs until in ms since the epoch. A plan
// that is absent, or has run out, is not held.
export interface Entitlements {
  relay?: number;
  alazy?: number;
}

const PLANS: Plan[] = ["relay", "alazy"];

// A grant tied to one purchase, named by the purchase's hash. The purchase object is the authority
// on renewals and refunds, so the time here is only a floor. `sub` is a Stripe subscription that
// must be cancelled when the account goes.
interface Tied {
  plan: Plan;
  until: number;
  sub?: string;
}

// One per account, named by the account id. The account service owns it: the relay and other
// services read it, and only a verified purchase writes it.
export class Entitlement extends DurableObject<Cloudflare.Env> {
  private get account(): string {
    const name = this.ctx.id.name;
    if (!name) throw new Error("an entitlement is named by its account id");
    return name;
  }

  async get(now = Date.now()): Promise<Entitlements> {
    const kept = await this.ctx.storage.get<Entitlements>("s");
    const held: Entitlements = {};
    for (const p of PLANS) if ((kept?.[p] ?? 0) > now) held[p] = kept![p];
    const tied = (await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {};
    const mine = await accountHash(this.account);
    let pruned = false;
    for (const [key, g] of Object.entries(tied)) {
      const state = await this.env.PURCHASES.get(this.env.PURCHASES.idFromName(key)).state();
      // A purchase that lapsed and was bound again belongs to whoever bound it last.
      const theirs = state && (state.revoked || state.account !== mine);
      const until = theirs ? 0 : Math.max(g.until, state?.until ?? 0);
      if (until <= now) {
        delete tied[key];
        pruned = true;
      } else if (until > (held[g.plan] ?? 0)) held[g.plan] = until;
    }
    if (pruned) await this.ctx.storage.put("k", tied);
    return held;
  }

  // A plan only ever runs longer: an older receipt arriving late changes nothing. With a purchase
  // key the grant follows that purchase: its renewals extend it and its refund ends it.
  async grant(plan: Plan, until: number, tie?: { key: string; sub?: string }): Promise<Entitlements> {
    if (tie) {
      const tied = (await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {};
      for (const [k, g] of Object.entries(tied)) if (g.until <= Date.now()) delete tied[k];
      const was = tied[tie.key];
      tied[tie.key] = { plan, until: Math.max(until, was?.until ?? 0), sub: tie.sub ?? was?.sub };
      await this.ctx.storage.put("k", tied);
    } else {
      const kept = (await this.ctx.storage.get<Entitlements>("s")) ?? {};
      if (until > (kept[plan] ?? 0)) kept[plan] = until;
      await this.ctx.storage.put("s", kept);
    }
    await this.ctx.storage.setAlarm(await this.latest());
    return this.get();
  }

  private async latest(): Promise<number> {
    const kept = (await this.ctx.storage.get<Entitlements>("s")) ?? {};
    const tied = Object.values((await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {});
    return Math.max(...PLANS.map((p) => kept[p] ?? 0), ...tied.map((g) => g.until));
  }

  export(): Promise<Entitlements> {
    return this.get();
  }

  // A Stripe subscription would go on billing an account that no longer exists, so it is cancelled
  // first; a failure there rejects and leaves everything for the retry.
  async erase(): Promise<{ plans: Plan[]; subscriptionsCancelled?: number }> {
    const plans = Object.keys(await this.get()) as Plan[];
    const subs = Object.values((await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {}).flatMap((g) => (g.sub ? [g.sub] : []));
    for (const sub of subs) await services().stripe.cancel(this.env, sub);
    await this.ctx.storage.deleteAll();
    return subs.length ? { plans, subscriptionsCancelled: subs.length } : { plans };
  }

  // Nothing is kept once every plan has run out.
  async alarm(): Promise<void> {
    const next = Math.max(0, ...Object.values(await this.get()));
    if (next > Date.now()) await this.ctx.storage.setAlarm(next);
    else await this.ctx.storage.deleteAll();
  }
}

export const entitlementOf = (env: Cloudflare.Env, account: string) => env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(account));
