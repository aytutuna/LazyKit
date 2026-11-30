import { DurableObject } from "cloudflare:workers";
import { NotConfiguredError, ReceiptRejectedError, services, type Store } from "./services";
import { planOf } from "./plan";
import { purchaseKey } from "./purchase";
import { weekOf } from "./week";
import { type Entitlements, entitlementOf } from "./account/entitlements";

export const WEEKLY_CAP = 5_000_000_000;
export const MAX_GROUPS = 16;
const KEEP_WEEKS = 8;

export interface QuotaStatus {
  week: string;
  used: number;
  cap: number;
  paidUntil: number;
  paid: boolean;
  capped: boolean;
  // What the stores must carry as the buyer's account id (Apple's appAccountToken, Google's obfuscatedAccountId).
  accountToken: string;
}

// What the relay keeps for one Lazy account: this week's bytes across all its groups and which
// groups are its own. Named by the account id. What the account has paid for lives with the
// account service (Entitlement): the relay add-on and the Alazy plan both lift the cap.
export class Quota extends DurableObject<Cloudflare.Env> {
  private usage: Record<string, number> = {};
  private groups: string[] = [];
  private token = "";

  constructor(ctx: DurableObjectState, env: Cloudflare.Env) {
    super(ctx, env);
    ctx.blockConcurrencyWhile(async () => {
      const kept = await ctx.storage.get(["usage", "paidUntil", "groups", "token"]);
      this.usage = (kept.get("usage") as Record<string, number> | undefined) ?? {};
      // Paid time used to be kept here; it moves to the account's entitlements the first time the object wakes.
      const legacy = (kept.get("paidUntil") as number | undefined) ?? 0;
      if (kept.has("paidUntil")) {
        if (legacy > Date.now()) await entitlementOf(env, this.account).grant("relay", legacy);
        await ctx.storage.delete("paidUntil");
      }
      this.groups = (kept.get("groups") as string[] | undefined) ?? [];
      this.token = (kept.get("token") as string | undefined) ?? "";
    });
  }

  // Named by the account id; an object reached any other way would share one entitlement record with every account.
  private get account(): string {
    const name = this.ctx.id.name;
    if (!name || !/^[0-9a-f]{32}$/.test(name)) throw new Error("a quota is named by its account id");
    return name;
  }

  private paid(now = Date.now()) {
    return entitlementOf(this.env, this.account).get(now);
  }

  // Adds forwarded bytes to the week they were sent in. Returns false once the account is over its cap.
  async record(bytes: number, now = Date.now()): Promise<boolean> {
    // Read before anything is counted: a failed read must not leave bytes added that the room will send again.
    const held = await this.paid(now);
    const week = weekOf(now);
    this.usage[week] = (this.usage[week] ?? 0) + bytes;
    const oldest = weekOf(now - KEEP_WEEKS * 7 * 86_400_000);
    for (const w of Object.keys(this.usage)) if (w < oldest) delete this.usage[w];
    await this.ctx.storage.put("usage", this.usage);
    return !this.view(now, held).capped;
  }

  private view(now: number, held: Entitlements) {
    const used = this.usage[weekOf(now)] ?? 0;
    const paidUntil = Math.max(held.relay ?? 0, held.alazy ?? 0);
    const paid = paidUntil > now;
    return { used, paidUntil, paid, capped: !paid && used >= WEEKLY_CAP };
  }

  async status(now = Date.now()): Promise<QuotaStatus> {
    if (!this.token) {
      this.token = crypto.randomUUID();
      await this.ctx.storage.put("token", this.token);
    }
    const v = this.view(now, await this.paid(now));
    return { week: weekOf(now), used: v.used, cap: WEEKLY_CAP, paidUntil: v.paidUntil, paid: v.paid, capped: v.capped, accountToken: this.token };
  }

  async addGroup(group: string): Promise<boolean> {
    if (this.groups.includes(group)) return true;
    if (this.groups.length >= MAX_GROUPS) return false;
    this.groups.push(group);
    await this.ctx.storage.put("groups", this.groups);
    return true;
  }

  async removeGroup(group: string): Promise<void> {
    this.groups = this.groups.filter((g) => g !== group);
    await this.ctx.storage.put("groups", this.groups);
  }

  // Rejections come back as values: an error thrown inside a Durable Object is reported as
  // uncaught as well as reaching the caller. A purchase pays for one account only, and a refunded
  // one pays for none. The receipt says what it bought: the relay add-on or the Alazy plan.
  async buy(store: Store, receipt: string): Promise<"ok" | "not-configured" | "rejected" | "bound"> {
    try {
      await this.status();
      const { until, purchase, product } = await services().verifier.verify(store, receipt, this.token, this.env);
      const key = await purchaseKey(store, purchase);
      const owner = this.env.PURCHASES.get(this.env.PURCHASES.idFromName(key));
      if ((await owner.state())?.revoked) return "rejected";
      if (!(await owner.bind(this.account, until))) return "bound";
      // An account that is being deleted takes no new plan.
      if (!(await entitlementOf(this.env, this.account).grant(planOf(product ?? "relay"), until, { key }))) return "rejected";
      await services().verifier.acknowledge?.(store, receipt, this.env);
      return "ok";
    } catch (e) {
      if (e instanceof NotConfiguredError) return "not-configured";
      if (e instanceof ReceiptRejectedError) return "rejected";
      throw e;
    }
  }

  async export() {
    const groups = [];
    for (const g of this.groups) groups.push(await this.env.GROUPS.get(this.env.GROUPS.idFromName(g)).export(g));
    return { usage: this.usage, paidUntil: (await this.paid()).relay ?? 0, accountToken: this.token || undefined, groups };
  }

  // The purchase record stays elsewhere, as a hash, until its paid time ends.
  async erase(): Promise<{ groups: number; pushTokens: number; usageWeeks: number; purchaseKeptUntil?: number }> {
    let pushTokens = 0;
    for (const g of this.groups) pushTokens += await this.env.GROUPS.get(this.env.GROUPS.idFromName(g)).erase();
    const gone = { groups: this.groups.length, pushTokens, usageWeeks: Object.keys(this.usage).length, purchaseKeptUntil: (await this.paid()).relay };
    await this.ctx.storage.deleteAll();
    this.usage = {};
    this.groups = [];
    this.token = "";
    return gone;
  }
}
