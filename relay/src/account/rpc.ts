import { WorkerEntrypoint } from "cloudflare:workers";
import type { Checked } from "@sharedkit/kit/auth";
import { accountService } from "./api";
import { type Entitlements, entitlementOf } from "./entitlements";

const ID = /^[0-9a-f]{32}$/;
const SESSION = /^[A-Za-z0-9_-]{12}$/;

// What other Workers of the company reach through a service binding (entrypoint AccountRpc). Nothing
// here is served over HTTP: the Worker's fetch handler never routes to it.
export class AccountRpc extends WorkerEntrypoint<Cloudflare.Env> {
  // Who an Authorization header ("Bearer <account>.<secret>") belongs to, or nothing.
  async session(authorization: string | null): Promise<Checked | undefined> {
    if (authorization !== null && typeof authorization !== "string") return undefined;
    return accountService(this.env).session(authorization);
  }

  // Whether a session still stands, for connections that stay open.
  async alive(account: string, session: string): Promise<boolean> {
    if (!ID.test(account) || !SESSION.test(session)) return false;
    return accountService(this.env).alive(account, session);
  }

  // The time each plan the account holds runs until, in ms since the epoch; a plan it does not hold is absent.
  async entitlements(account: string): Promise<Entitlements> {
    if (!ID.test(account)) return {};
    return entitlementOf(this.env, account).get();
  }
}
