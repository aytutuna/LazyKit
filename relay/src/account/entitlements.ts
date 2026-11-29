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

// How long a failed renewal keeps the plan while the card is fixed, counted from the first failure,
// since Stripe has already moved the period end a month ahead by then.
export const PAST_DUE_GRACE = 7 * 86_400_000;

// How long a deleted account refuses new grants, so a payment event that crosses the deletion
// cannot start a plan on an account that is going.
const CLOSED_MS = 3_600_000;

// A grant tied to one purchase, named by the purchase's hash. The purchase object is the authority
// on renewals and refunds, so the time here is only a floor.
interface Tied {
  plan: Plan;
  until: number;
}

// One per account, named by the account id. The account service owns it: the relay and other
// services read it, and only a verified purchase writes it. Besides the plans it keeps, for an
// account that started a Stripe checkout, the raw Stripe customer id, in the clear, until the
// account is deleted: deleting the account deletes the customer at Stripe, which needs the id.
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
    for (const g of await this.live(now)) if (g.until > (held[g.plan] ?? 0)) held[g.plan] = g.until;
    return held;
  }

  // The tied grants that still run, with the time each runs until. Dead ones are dropped here.
  private async live(now: number): Promise<{ key: string; plan: Plan; until: number }[]> {
    const tied = (await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {};
    const mine = await accountHash(this.account);
    const out = [];
    let pruned = false;
    for (const [key, g] of Object.entries(tied)) {
      const state = await this.env.PURCHASES.get(this.env.PURCHASES.idFromName(key)).state();
      // A purchase that lapsed and was bound again belongs to whoever bound it last.
      const theirs = state && (state.revoked || state.account !== mine);
      const until = theirs ? 0 : Math.max(g.until, state?.until ?? 0);
      if (until <= now) {
        delete tied[key];
        pruned = true;
      } else out.push({ key, plan: g.plan, until });
    }
    if (pruned) await this.ctx.storage.put("k", tied);
    return out;
  }

  private async closed(): Promise<boolean> {
    return ((await this.ctx.storage.get<number>("closed")) ?? 0) > Date.now();
  }

  // A plan only ever runs longer: an older receipt arriving late changes nothing. With a purchase
  // key the grant follows that purchase: its renewals extend it and its refund ends it. Nothing is
  // granted to an account that has just been deleted, which answers undefined.
  async grant(plan: Plan, until: number, tie?: { key: string }): Promise<Entitlements | undefined> {
    if (await this.closed()) return undefined;
    if (tie) {
      const tied = (await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {};
      for (const [k, g] of Object.entries(tied)) if (g.until <= Date.now()) delete tied[k];
      tied[tie.key] = { plan, until: Math.max(until, tied[tie.key]?.until ?? 0) };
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

  // Sets one purchase's time exactly, shorter or longer: what a failed renewal is given, counted from the failure.
  async grace(plan: Plan, key: string, until: number): Promise<boolean> {
    if (await this.closed()) return false;
    const tied = (await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {};
    tied[key] = { plan, until };
    await this.ctx.storage.put("k", tied);
    await this.ctx.storage.setAlarm(Math.max(until, Date.now() + 1));
    return true;
  }

  // A tie the account holds now, whatever the plan, for telling a renewal from a second purchase.
  async tied(key: string): Promise<boolean> {
    return (await this.live(Date.now())).some((g) => g.key === key);
  }

  // Whether another purchase than this one already pays for the plan.
  async holdsOther(plan: Plan, key: string): Promise<boolean> {
    return (await this.live(Date.now())).some((g) => g.plan === plan && g.key !== key);
  }

  // The time a purchase first failed to renew, kept from the first call on so every retry counts
  // from the same moment.
  async failedSince(key: string, at: number): Promise<number> {
    const late = (await this.ctx.storage.get<Record<string, number>>("late")) ?? {};
    if (late[key] === undefined) {
      late[key] = at;
      await this.ctx.storage.put("late", late);
    }
    return late[key];
  }

  // A payment that is back after a failure starts counting from scratch.
  async recovered(key: string): Promise<void> {
    const late = (await this.ctx.storage.get<Record<string, number>>("late")) ?? {};
    if (late[key] === undefined) return;
    delete late[key];
    await this.ctx.storage.put("late", late);
  }

  // Ends one purchase's time at once without forbidding a later payment for it.
  async end(key: string): Promise<void> {
    const tied = (await this.ctx.storage.get<Record<string, Tied>>("k")) ?? {};
    delete tied[key];
    await this.ctx.storage.put("k", tied);
    await this.recovered(key);
  }

  async customer(): Promise<string | undefined> {
    return this.ctx.storage.get<string>("stripe");
  }

  // False for an account that has just been deleted.
  async setCustomer(customer: string): Promise<boolean> {
    if (await this.closed()) return false;
    await this.ctx.storage.put("stripe", customer);
    return true;
  }

  export(): Promise<Entitlements> {
    return this.get();
  }

  // The Stripe customer goes first, with whatever still bills it, so nothing goes on charging an
  // account that no longer exists. If Stripe cannot be reached, or its key is not set while a
  // customer is on record, the call rejects and the deletion stays unfinished for a retry: a
  // missing key is a fault to repair, not a reason to leave a customer billing for good.
  async erase(): Promise<{ plans: Plan[]; stripeCustomerDeleted?: true }> {
    const plans = Object.keys(await this.get()) as Plan[];
    const customer = await this.customer();
    if (customer) await services().stripe.dropCustomer(this.env, customer);
    await this.ctx.storage.deleteAll();
    await this.ctx.storage.put("closed", Date.now() + CLOSED_MS);
    await this.ctx.storage.setAlarm(Date.now() + CLOSED_MS);
    return customer ? { plans, stripeCustomerDeleted: true } : { plans };
  }

  // Nothing is kept once every plan has run out, apart from the Stripe customer while the account lives.
  async alarm(): Promise<void> {
    const closed = (await this.ctx.storage.get<number>("closed")) ?? 0;
    if (closed) {
      if (closed > Date.now()) await this.ctx.storage.setAlarm(closed);
      else await this.ctx.storage.deleteAll();
      return;
    }
    const next = Math.max(0, ...Object.values(await this.get()));
    if (next > Date.now()) await this.ctx.storage.setAlarm(next);
    else await this.ctx.storage.delete(["s", "k", "late"]);
  }
}

export const entitlementOf = (env: Cloudflare.Env, account: string) => env.ENTITLEMENTS.get(env.ENTITLEMENTS.idFromName(account));
