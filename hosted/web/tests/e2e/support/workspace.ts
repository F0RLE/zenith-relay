import type { Page } from "@playwright/test";
import { parseOwnerUsageView } from "@/api/owner/ownerUsage";
import { ownerOverviewFixture, ownerRequestFixture, ownerUsageFixture } from "../../fixtures/ownerReports";
import { statusSnapshot } from "../../fixtures/modelStatus";
import { publicPrices } from "./landing";
import { envelope, receipt, setupHostedUsage } from "./usage";

export async function useEmbeddedOwner(page: Page) {
  await page.addInitScript(() => {
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, locale: "ru" } });
  });
}

export async function setupOwnerUsage(page: Page) {
  const path = "/api/hosted/v1/admin/usage";
  await page.route(url => [path + "/requests", path + "/errors"].includes(url.pathname), route => {
    const url = new URL(route.request().url());
    const before = url.searchParams.get("before") ?? undefined;
    url.searchParams.delete("before");
    const view = parseOwnerUsageView(url.search)!;
    view.errors = url.pathname.endsWith("/errors");
    return route.fulfill({ json: envelope(ownerUsageFixture(view, view.window, before)) });
  });
  await page.route(`**${path}/requests/*`, route => route.fulfill({
    json: envelope(ownerRequestFixture(new URL(route.request().url()).pathname.split("/").at(-1)!)),
  }));
}

// Only HTTP responses are synthetic. Navigation, dialogs and client state use the normal entry.
export async function workspace(page: Page) {
  await setupHostedUsage(page, [receipt]);
  await setupOwnerUsage(page);
  const reply = (path: string, data: object) =>
    page.route("**/api/hosted/v1/" + path, route => route.fulfill({ json: envelope(data) }));
  await reply("keys", { keys: [], next_before: null });
  await reply("keys/models", { items: [receipt.model] });
  await reply("models", { items: [{ model: receipt.model, publisher: null, revision: "1", protocol: "responses",
    rates: { input: "1", cached: "0", output: "2" } }] });
  await reply("models/status?hours=24", statusSnapshot(24, [receipt.model]));
  await reply("models/status?hours=168", statusSnapshot(168, [receipt.model]));
  await reply("payments", { items: [], next_before: null });
  await reply("payments/methods", { items: [] });
  await reply("account/login-methods", { linked: ["google"], recent_login: true, pending: null });
  await reply("account/totp", { enabled: false });
  await reply("account/referrals", {
    code: null, reward_bps: 0, invited: 0, funded: 0, earned_micro_usd: "0", pending_micro_usd: "0",
    available_micro_usd: "0", reserved_micro_usd: "0", offset_due_micro_usd: "0", volume_micro_usd: "0",
    next_threshold_micro_usd: null, next_release_at_s: null, next_payout_at_s: 1_796_205_120,
    can_redeem: false, promo: null, welcome: null, payout_methods: [], payouts: [],
  });
  const session_window = { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 };
  await reply("auth/admin/activity", { session_window });
  await reply("admin/overview", {
    service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: ["api_key"], local_account_workspace: true,
    session_window,
  });
  await reply("admin/notifications", { items: [] });
  await reply("admin/inbox", { items: [] });
  await reply("admin/referrals?*", { count: 0, payouts: [] });
  await reply("admin/profile", {
    display_name: null, fallback_name: null, configured_methods: [], linked: [], linking_open: false, two_factor: false,
  });
  await reply("admin/profile/sessions", { sessions: [] });
  await reply("admin/totp", { available: true, enabled: false });
  await reply("admin/pools/model-rules", { items: [] });
  await reply("admin/pools/model-publications", { items: [], earliest_effective_at_s: 1_800_000_000 });
  await reply("admin/pools/activity", { strategy: "automatic", member_order: [], items: [] });
  await reply("admin/local-accounts", { items: [], trashed: [], sign_in_methods: ["codex", "siwc", "excel_bps"] });
  await reply("admin/connections?view=api", { items: [], next_after: null });
  await reply("admin/proxies", { items: [] });
  for (const hours of [24, 168, 720, 0] as const) {
    await reply("admin/overview/usage?hours=" + hours, ownerOverviewFixture({ hours }));
  }
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices(
    Array.from({ length: 4 }, (_, i) => ({
      model: `fixture-${i}`, revision: "1", effective_at_s: 1_780_000_000,
      rates: { input: "1.000000000000", output: "2.000000000000" }, official: null,
    })),
  ) }));
}
