import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

// Stands in for another app's Worker bound as APPDATA_ALAZY: it keeps what it was asked and fails on demand.
const fakeAppData = `
import { WorkerEntrypoint } from "cloudflare:workers";
const calls = [];
let failing = false;
export class AppData extends WorkerEntrypoint {
  async export(account) { calls.push(["export", account]); if (failing) throw new Error("export failed"); return { notes: 3, account }; }
  async erase(account) { calls.push(["erase", account]); if (failing) throw new Error("erase failed"); return { erased: account }; }
  async calls() { return calls.splice(0); }
  async fail(on) { failing = on; }
}
export default { fetch: () => new Response("no") };
`;

export default defineConfig({
  plugins: [cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc" },
      miniflare: {
        compatibilityFlags: ["web_socket_manual_reply_to_close"],
        bindings: { ACCOUNT_KEY: "test-account-key", ID_KEY: "test-id-key", PASSWORD_STAGES: "1", STRIPE_WEBHOOK_SECRET: "whsec_test", STRIPE_PRICE_MONTHLY: "price_test_monthly", STRIPE_PRICE_YEARLY: "price_test_yearly", STRIPE_PORTAL_CONFIG: "bpc_test", GOOGLE_CLIENT_IDS: "test-google-client" },
        workers: [{ name: "fake-appdata", modules: true, script: fakeAppData, compatibilityDate: "2026-11-01" }],
        serviceBindings: { APPDATA_ALAZY: { name: "fake-appdata", entrypoint: "AppData" } },
      },
    })],
  define: { __BIG__: JSON.stringify(Boolean(process.env.RELAY_1GB)) },
  test: { testTimeout: 20_000 },
});
