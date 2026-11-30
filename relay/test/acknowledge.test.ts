import { afterEach, describe, expect, it } from "vitest";
import { ReceiptRejectedError, useServices } from "../src/services";
import { account, fakes, signUp, who } from "./helpers";

const PASSWORD = "correct horse battery";
const post = (path: string, body: unknown, token: string) => account(path, "POST", body, token);

let acknowledged: string[] = [];

function withAcknowledgement(refuse = false) {
  acknowledged = [];
  fakes({
    verifier: {
      verify: async (_store, receipt) => {
        if (refuse) throw new ReceiptRejectedError("refunded");
        return { purchase: receipt, product: "alazy-monthly", until: Date.now() + 86_400_000 };
      },
      acknowledge: async (store, receipt) => void acknowledged.push(`${store}:${receipt}`),
    },
  });
}

afterEach(() => useServices());

describe("acknowledging a store purchase", () => {
  it("happens after the purchase is bound to the account", async () => {
    withAcknowledgement();
    const token = await signUp(who.email, PASSWORD);
    expect((await post("plan/receipt", { store: "google", receipt: `ack-${Math.random()}` }, token)).status).toBe(200);
    expect(acknowledged).toHaveLength(1);
    expect(acknowledged[0]).toMatch(/^google:ack-/);
  });

  it("does not happen for a receipt that is refused, or one bound to another account", async () => {
    withAcknowledgement(true);
    const token = await signUp(who.email, PASSWORD);
    expect((await post("plan/receipt", { store: "google", receipt: "refused" }, token)).status).toBe(422);
    withAcknowledgement();
    const first = await signUp(who.email, PASSWORD);
    const second = await signUp(who.other, PASSWORD);
    const shared = `shared-${Math.random()}`;
    expect((await post("plan/receipt", { store: "google", receipt: shared }, first)).status).toBe(200);
    expect((await post("plan/receipt", { store: "google", receipt: shared }, second)).status).toBe(409);
    expect(acknowledged).toEqual([`google:${shared}`]);
  });
});
