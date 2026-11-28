import { DurableObject } from "cloudflare:workers";

export type Plan = "relay" | "alazy";

// What an account has paid for, as the time each plan runs until in ms since the epoch. A plan
// that is absent, or has run out, is not held.
export interface Entitlements {
  relay?: number;
  alazy?: number;
}

const PLANS: Plan[] = ["relay", "alazy"];

// One per account, named by the account id. The account service owns it: the relay and other
// services read it, and only a verified purchase writes it.
export class Entitlement extends DurableObject<Cloudflare.Env> {
  async get(now = Date.now()): Promise<Entitlements> {
    const kept = await this.ctx.storage.get<Entitlements>("s");
    const held: Entitlements = {};
    for (const p of PLANS) if ((kept?.[p] ?? 0) > now) held[p] = kept![p];
    return held;
  }

  // A plan only ever runs longer: an older receipt arriving late changes nothing.
  async grant(plan: Plan, until: number): Promise<Entitlements> {
    const kept = (await this.ctx.storage.get<Entitlements>("s")) ?? {};
    if (until > (kept[plan] ?? 0)) kept[plan] = until;
    await this.ctx.storage.put("s", kept);
    await this.ctx.storage.setAlarm(Math.max(...PLANS.map((p) => kept[p] ?? 0)));
    return this.get();
  }

  export(): Promise<Entitlements> {
    return this.get();
  }

  async erase(): Promise<{ plans: Plan[] }> {
    const plans = Object.keys(await this.get()) as Plan[];
    await this.ctx.storage.deleteAll();
    return { plans };
  }

  // Nothing is kept once every plan has run out.
  async alarm(): Promise<void> {
    const left = await this.get();
    const next = Math.max(0, ...Object.values(left));
    if (next > Date.now()) await this.ctx.storage.setAlarm(next);
    else await this.ctx.storage.deleteAll();
  }
}

export const entitlementOf = (env: Cloudflare.Env, account: string) => env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(account));
