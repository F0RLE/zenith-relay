import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { OwnerAccountBody } from "@/features/owner/accounts/OwnerAccountBody";
import { ownerAccountTotals, ownerAccountValue, ownerQuotaWindows, ownerRemainingTime } from "@/features/owner/accounts/accountPresentation";
import { accountFixture } from "../../fixtures/accounts";
import type { LocalAccount, LocalQuotaReader } from "@/api/accounts/localAccounts";
import { localAccountQuota } from "@/features/owner/accounts/localAccountQuota";
import { accountRecovery, localAccountStatus } from "@/features/owner/accounts/localAccountStatus";
import { localAccountPoolStatus, localAccountValueInput } from "@/features/owner/pool/members/poolMemberPresentation";
import { buildAccountValueProjection, formatAccountPayback, formatAccountValueMicroUsd, formatRemainingApiEquivalent } from "@shared/accounts/accountEconomics";
import { LocaleProvider } from "@/i18n/LocaleProvider";

const now = Date.parse("2026-10-20T14:32:00Z");
const body = (account = accountFixture(now, "normal"), nowMs = now) => renderToStaticMarkup(<LocaleProvider><OwnerAccountBody account={account} nowMs={nowMs} /></LocaleProvider>);

describe("Hosted account presentation reuses Desktop contracts", () => {
  test("only a rejected primary login or required sign-in replaces quota on the card and in totals", () => {
    const account: LocalAccount = {
      id: "fixture", label: "Fixture", note: "", revision: "1", state: "connected", method: "codex", health: "unhealthy",
      enabled: true, exportable: false, in_pool: true, pool_eligible: false, models_ready: true, pool_status: "error",
      quota: { primary: null, secondary: null, updatedAtMs: now, limitReached: false, error: null, directBalanceMicroUsd: 5_000_000 },
      plan: null, expires_at_ms: now + 60_000, subscription_until_ms: null, proxy_endpoint: null,
      last_error_code: "upstream_unauthorized",
    };
    const quota = localAccountQuota(account, now, false);
    expect(quota.status).toBe("requires_reauth");
    expect(localAccountStatus(account, quota, now).detail?.code).toBe("upstream_unauthorized");
    expect(ownerAccountTotals([{ id: account.id, account: localAccountValueInput(account, now) }], now).remainingCount).toBe(0);
    for (const change of [
      { token_renewing: true }, { health: "degraded" }, { state: "identity_only" },
      { last_error_code: "models_unauthorized" }, { last_error_code: "quota_unauthorized" },
      { last_error_code: "upstream_forbidden" }, { last_error_code: "quota_timeout" },
      { last_error_code: "upstream_daily_quota" }, { last_error_code: "reused_refresh_token" },
    ] as const) {
      expect(localAccountQuota({ ...account, ...change }, now, false).status).not.toBe("requires_reauth");
    }
    expect(localAccountQuota({ ...account, state: "sign_in_required", health: "unknown" }, now, true).status).toBe("requires_reauth");
  });

  test("an obsolete SIWC poll cannot hide the current reader, route failure or required sign-in", () => {
    const error = { code: "quota_prepare", occurredAtMs: now };
    const account: LocalAccount = {
      id: "siwc", label: "Fixture", note: "", revision: "1", state: "connected", method: "siwc", health: "degraded",
      enabled: true, exportable: false, in_pool: true, pool_eligible: true, models_ready: true,
      quota: { primary: null, secondary: null, updatedAtMs: now, limitReached: false, error, directBalanceMicroUsd: null },
      last_error_code: error.code, plan: null, expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
    };
    const quota = () => localAccountQuota(account, now, false);
    const status = () => localAccountStatus(account, quota(), now);
    expect(quota()).toMatchObject({ status: "not_available", quota: { error: null } });
    expect(localAccountQuota(account, now, true).status).toBe("not_available");
    expect(status().health.tone).toBe("ready");
    expect(status().detail).toBeUndefined();
    expect(account.quota.error).toBe(error);
    account.health = "blocked";
    expect(status().health.tone).toBe("error");
    account.health = "degraded";
    account.quota.limitReached = true;
    expect(quota().status).toBe("failed");
    account.quota.limitReached = false;
    account.linked_quota_readers = [{
      method: "excel_bps", display_eligible: true, access_only_expires_at_ms: null, subscription_until_ms: null,
      quota: { ...account.quota, error: { code: "quota_forbidden", occurredAtMs: now - 100 } },
    }];
    expect(quota().status).toBe("failed");
    expect(status().detail).toMatchObject({ code: "quota_forbidden", method: "excel_bps", observedAtMs: now - 100 });
    account.last_error_code = "models_transport";
    expect(status().detail).toMatchObject({ code: "models_transport", method: "siwc", observedAtMs: null });
    account.state = "sign_in_required";
    expect(quota().status).toBe("requires_reauth");
    expect(status().detail?.code).toBe("auth_requires_reauth");
  });

  test("pool signals outrank quota estimates and a linked Codex zero never defers SIWC", () => {
    const empty = { primary: null, secondary: null, updatedAtMs: now, limitReached: false, error: null, directBalanceMicroUsd: null };
    const reader: LocalQuotaReader = {
      method: "codex", display_eligible: true, access_only_expires_at_ms: null, subscription_until_ms: null,
      quota: { ...empty, primary: { kind: "primary", availableBasisPoints: 0, observedAtMs: now,
        explicitlyFull: false, resetAtMs: now + 100, windowMinutes: 300 } },
    };
    const account: LocalAccount = {
      id: "siwc", label: "Fixture", note: "", revision: "1", state: "connected", method: "siwc", health: "healthy",
      enabled: true, exportable: false, in_pool: true, pool_eligible: true, models_ready: true,
      quota: empty, linked_quota_readers: [reader], plan: null, expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
    };
    const status = () => localAccountStatus(account, localAccountQuota(account, now, false), now);
    expect(localAccountPoolStatus(account, now)).toBe("rotation");
    account.pool_status = "waiting";
    expect(status().health).toMatchObject({ label: "pool.rotation.waiting", tone: "warning" });
    account.siwc_retry_at_ms = now + 100;
    expect(status().health.label).toBe("localAccounts.siwcQuotaWait");
    account.siwc_retry_at_ms = now;
    expect(status().health.label).toBe("pool.rotation.waiting");
    delete account.siwc_retry_at_ms;
    account.pool_status = "error";
    expect(status().health.tone).toBe("error");
    reader.method = "excel_bps";
    account.pool_status = "waiting";
    expect(status().health.label).toBe("localAccounts.sharedQuotaFiveHours");
    account.pool_status = "rotation";
    expect(status().health.tone).toBe("ready");
    delete account.pool_status;
    expect(localAccountPoolStatus(account, now)).toBe("waiting");
    expect(localAccountPoolStatus(account, now + 100)).toBe("rotation");
    account.last_error_code = "upstream_daily_quota";
    expect(localAccountPoolStatus(account, now + 100)).toBe("waiting");
    account.last_error_code = "upstream_insufficient_balance";
    expect(localAccountPoolStatus(account, now + 100)).not.toBe("waiting");
  });

  test("an unknown failure does not prove the account is blocked or the quota exhausted", () => {
    const account: LocalAccount = {
      id: "fixture", label: "Fixture", note: "", revision: "1", state: "connected", method: "codex", health: "healthy",
      enabled: true, exportable: false, in_pool: true, pool_eligible: true, models_ready: true,
      quota: { primary: null, secondary: null, updatedAtMs: null, limitReached: false, error: null, directBalanceMicroUsd: null },
      plan: null, expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
      last_error_code: "rlk_fixture_private",
    };
    const status = () => localAccountStatus(account, localAccountQuota(account, now, false), now);
    expect(status()).toMatchObject({
      health: { tone: "warning", label: "localAccounts.statusUnknown" }, detail: { code: "account_status_unknown" },
    });
    expect(JSON.stringify(status())).not.toContain("private");
    account.last_error_code = "quota_timeout";
    expect(status().health.label).toBe("account.couldNotRefreshQuotas");
    expect(accountRecovery(status().detail!.label)).toBe("localAccounts.quotaUnknown");
    for (const [code, label, hint] of [
      ["models_unauthorized", "modelsUnauthorized", "checkConnection"],
      ["models_forbidden", "modelsForbidden", "checkPermissions"],
      ["quota_unauthorized", "quotaUnauthorized", "checkConnection"],
      ["quota_forbidden", "quotaForbidden", "checkPermissions"],
      ["upstream_project_spend_limit", "spendLimit", "checkBilling"],
      ["upstream_insufficient_balance", "providerBalance", "checkBilling"],
      ["upstream_billing_error", "providerBilling", "checkPayment"],
      ["billing_error", "providerBilling", "checkPayment"],
      ["upstream_daily_quota", "quotaReached", "checkQuota"],
      ["upstream_model_capacity", "modelBusy", "waitForProvider"],
    ] as const) {
      account.last_error_code = code;
      expect(status().health.label).toBe(`localAccounts.${label}`);
      expect(accountRecovery(status().detail!.label)).toBe(`localAccounts.${hint}`);
    }
    account.state = "sign_in_required";
    expect(status().detail).toMatchObject({ label: "localAccounts.signInRequired", code: "auth_requires_reauth" });
    expect(accountRecovery(status().detail!.label)).toBe("localAccounts.repeatSignIn");
    account.last_error_code = "future_error";
    account.state = "identity_only";
    expect(status().health.label).toBe("localAccounts.identityOnly");
  });
  test("a confirmed cap pins only an authorized reader with base counters, until the exact deadline", () => {
    const empty = { primary: null, secondary: null, updatedAtMs: null, limitReached: false, error: null, directBalanceMicroUsd: null };
    const reader = (method: LocalQuotaReader["method"]): LocalQuotaReader => ({
      method, display_eligible: true, access_only_expires_at_ms: null, subscription_until_ms: null,
      quota: { ...empty, updatedAtMs: now, primary: { kind: "primary", observedAtMs: now, availableBasisPoints: 4000,
        explicitlyFull: false, resetAtMs: now + 60_000, windowMinutes: 300 } },
    });
    const codex = reader("codex"), excel = reader("excel_bps");
    const account: LocalAccount = {
      id: "siwc", label: "Account", note: "", revision: "1", state: "connected", method: "siwc", health: "healthy",
      enabled: true, exportable: false, in_pool: true, pool_eligible: true, models_ready: true,
      quota: empty, plan: null, expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
      linked_quota_readers: [excel, codex], quota_limit_source: { id: "reader", method: "codex" },
      quota_limit_controls: [{ window: "five_hours", slot: "primary", basisPoints: 7000, confirmedUntilMs: now + 500 }],
    };
    expect(localAccountQuota(account, now, false).source).toBe(codex);
    expect(localAccountQuota(account, now + 500, false).source).toBe(excel);
    codex.access_only_expires_at_ms = now;
    expect(localAccountQuota(account, now, false).source).toBe(excel);
    codex.access_only_expires_at_ms = null;
    codex.quota = empty;
    expect(localAccountQuota(account, now, false).source).toBe(excel);
    excel.display_eligible = false;
    expect(localAccountQuota(account, now, false).source).toBeUndefined();
  });

  test("a blocked sign-in hides remaining value, not lifetime spend or payback", () => {
    const account = accountFixture(now, "normal");
    const before = ownerAccountTotals([{ id: "a", account }], now);
    account.quotaStatus = "requires_reauth";
    account.quota.directBalanceMicroUsd = 5_000_000;
    expect(ownerAccountTotals([{ id: "a", account }], now)).toMatchObject({
      remainingCount: 0, remainingTotalCount: 1, remaining: "—", used: before.used, payback: before.payback,
    });
  });

  test("totals keep unknowns distinct from observed zero and mark partial coverage", () => {
    expect(ownerAccountTotals([{ id: "missing" }], now)).toMatchObject({ used: "—", remaining: "—", payback: "—", usageCount: 0 });
    expect(ownerAccountTotals([], now)).toMatchObject({ used: "—", remaining: "—", payback: "—", accountCount: 0 });
    const account = accountFixture(now, "normal");
    account.apiEquivalent!.microUsd = 0;
    account.quota.directBalanceMicroUsd = 0;
    const total = ownerAccountTotals([{ id: "known", account }, { id: "missing" }], now);
    expect(total.used).toBe(formatAccountValueMicroUsd(0, "en", true));
    expect(total.remaining).toBe(formatRemainingApiEquivalent({ microUsd: 0, approximate: true }, "en"));
    expect(total.payback).toBe(formatAccountPayback(0, "en", true));
  });

  test("total payback uses matched purchase costs, never an average or unmatched usage", () => {
    const normal = accountFixture(now, "normal"), low = accountFixture(now, "low");
    const total = ownerAccountTotals([{ id: "a", account: normal }, { id: "b", account: low }], now);
    expect(total.used).toBe(formatAccountValueMicroUsd(100000000, "en"));
    expect(total.payback).toBe(formatAccountPayback(2, "en", true));
    expect(total.purchaseCount).toBe(1);
    low.purchaseCostMicroUsd = 30000000;
    expect(ownerAccountTotals([{ id: "a", account: normal }, { id: "b", account: low }], now).payback).toBe(formatAccountPayback(100 / 35, "en", false));
  });

  test("payback includes confirmed costs when some usage is unknown", () => {
    const known = accountFixture(now, "normal");
    const total = ownerAccountTotals([
      { id: "known", account: known },
      { id: "known", account: known },
      { id: "free", account: { ...known, purchaseCostMicroUsd: 0 } },
      { id: "unpriced", account: { ...known, purchaseCostMicroUsd: 25_000_000, apiEquivalent: { microUsd: 0, unpricedTokens: 50 } } },
      { id: "missing", account: { ...known, purchaseCostMicroUsd: 10_000_000, apiEquivalent: null } },
      { id: "invalid-cost", account: { ...known, purchaseCostMicroUsd: 0.5 } },
    ], now);
    expect(total).toMatchObject({
      usageCount: 3, purchaseCount: 4, accountCount: 5,
      used: formatAccountValueMicroUsd(30_000_000, "en", true),
      payback: formatAccountPayback(0.5, "en", true),
    });
    const unknown = { ...known, apiEquivalent: { microUsd: 0, unpricedTokens: 50 } };
    expect(ownerAccountTotals([{ id: "unpriced", account: unknown }], now))
      .toMatchObject({ used: "—", payback: "—", usageCount: 0, purchaseCount: 1 });
    expect(ownerAccountValue(unknown, now)).toMatchObject({ used: "—", payback: "—" });
  });

  test("remaining totals deduplicate shared ledgers and do not renew expired estimates", () => {
    const first = accountFixture(now, "normal"), second = accountFixture(now, "low");
    second.quotaWindowUsage!.ledgerKey = first.quotaWindowUsage!.ledgerKey;
    first.quotaWindowUsage!.observedAtMs -= 2;
    second.quotaWindowUsage!.observedAtMs -= 1;
    const accounts = [{ id: "a", account: first }, { id: "b", account: second }];
    const total = ownerAccountTotals(accounts, now);
    expect(total.remainingCount).toBe(1);
    expect(total.remainingTotalCount).toBe(1);
    expect(total.remaining).toBe(ownerAccountValue(second, now).remaining);
    expect(ownerAccountTotals(accounts, now + 7 * 86400000).remaining).toBe("—");
    first.quota.directBalanceMicroUsd = 0;
    expect(ownerAccountTotals(accounts, now).remaining).toBe(formatAccountValueMicroUsd(0, "en"));
  });

  test("uses the exact Desktop estimates, approximation and payback", () => {
    for (const variant of ["normal", "low"] as const) {
      const account = accountFixture(now, variant);
      const desktop = buildAccountValueProjection(account.apiEquivalent!, account.quota, account.quotaWindowUsage, account.purchaseCostMicroUsd, now);
      expect(ownerAccountValue(account, now)).toEqual({
        used: formatAccountValueMicroUsd(account.apiEquivalent!.microUsd, "en", desktop.approximate),
        remaining: formatRemainingApiEquivalent(desktop.remainingApiEquivalent, "en"),
        payback: formatAccountPayback(desktop.payback, "en", desktop.approximate),
        paid: desktop.payback != null && desktop.payback >= 1, direct: false,
      });
    }
  });

  test("missing usage is unknown, not zero; an explicit balance remains independent", () => {
    expect(ownerAccountValue(undefined, now)).toEqual({ used: "—", remaining: "—", payback: "—", paid: false, direct: false });
    const account = accountFixture(now, "normal");
    account.apiEquivalent = null;
    account.quota.directBalanceMicroUsd = 0;
    expect(ownerAccountValue(account, now)).toEqual({ used: "—", remaining: formatAccountValueMicroUsd(0, "en"), payback: "—", paid: false, direct: true });
    account.quota.directBalanceMicroUsd = 1230000;
    expect(ownerAccountValue(account, now).remaining).toBe(formatAccountValueMicroUsd(1230000, "en"));
  });

  test("zero or missing purchase cost has no payback; partial pricing stays approximate", () => {
    const account = accountFixture(now, "normal");
    for (const cost of [0, null]) {
      account.purchaseCostMicroUsd = cost;
      expect(ownerAccountValue(account, now).payback).toBe("—");
      expect(ownerAccountValue(account, now).paid).toBe(false);
    }
    account.purchaseCostMicroUsd = 5000000;
    account.apiEquivalent!.unpricedTokens = 42;
    expect(ownerAccountValue(account, now).used.startsWith("≈")).toBe(true);
    expect(ownerAccountValue(account, now).payback.startsWith("≈")).toBe(true);
  });

  test("expired calibration and windows do not infer new balances or quota resets", () => {
    const account = accountFixture(now, "normal");
    const later = now + 7 * 86400000;
    expect(ownerAccountValue(account, later).remaining).toBe("—");
    const html = body(account, later);
    expect(html).toContain("Awaiting refresh");
    expect(html).toContain('aria-valuenow="75"');
    expect(html).not.toContain('aria-valuenow="100"');
    account.quotaWindowUsage = null;
    expect(ownerAccountValue(account, now).remaining).toBe("—");
  });

  test("quota meters distinguish observed zero from invalid telemetry", () => {
    const account = accountFixture(now, "normal");
    account.quota.primary!.availableBasisPoints = 0;
    account.quota.secondary!.availableBasisPoints = 10_001;
    account.quota.secondary!.resetAtMs = 0;
    const html = body(account);
    expect(html).toContain('data-level="critical"');
    expect(html).toContain('aria-valuenow="0"');
    expect(html).toContain('data-level="unknown"');
    expect(html).toContain('aria-valuetext="Unknown"');
    expect(html).not.toContain("Awaiting refresh");
    expect(body(accountFixture(now, "low"))).toContain('data-level="low"');
  });

  test("supplemental windows keep order and exclude Desktop Fast quotas", () => {
    const account = accountFixture(now, "normal");
    account.quota.supplemental = [
      { id: "fast", label: "Fast", window: account.quota.primary! },
      { id: "ultrafast", label: "UltraFast", window: account.quota.primary! },
      { id: "other", label: "Images", window: account.quota.primary! },
    ];
    expect(ownerQuotaWindows(account).map(item => item.id)).toEqual(["primary", "secondary", "other"]);
    expect(ownerQuotaWindows(account).map(item => item.label)).toEqual(["5 hours", "Week", "Images · 5 hours"]);
    account.quotaStatus = "requires_reauth";
    expect(ownerQuotaWindows(account)).toEqual([]);
    expect(body(account)).toContain("Authorization error");
    expect(body(account)).not.toContain('role="meter"');
  });

  test("empty telemetry keeps failure/refresh states explicit and does not fabricate dates", () => {
    const account = accountFixture(now, "normal");
    account.quota = {};
    account.subscriptionUntilMs = null;
    for (const status of ["failed", "refreshing", "pending", "not_available"] as const) {
      account.quotaStatus = status;
      expect(body(account)).toContain(`data-state="${status}"`);
    }
    expect(body(account)).not.toContain('class="owner-account-token"');
    expect(body(account)).not.toContain('class="owner-account-subscription"');
    account.tokenExpiresAtMs = null;
    expect(body(account)).toContain('class="owner-account-token"');
    account.tokenExpiresAtMs = now - 1;
    expect(body(account)).toContain("Awaiting refresh");
    account.quotaStatus = "requires_reauth";
    expect(body(account)).not.toContain('class="owner-account-token"');
    expect(ownerRemainingTime(NaN, now)).toBe("—");
  });

  test("provider credits, expiry and economics are distinct sections in Desktop order", () => {
    const account = accountFixture(now, "normal");
    account.quota.availableCreditsMicroUnits = 1500000;
    account.tokenExpiresAtMs = now + 3600000;
    const html = body(account);
    const sections = ["owner-account-quota", "owner-provider-credits", "owner-account-token", "owner-account-subscription", "owner-account-values"].map(name => html.indexOf(`class="${name}"`));
    expect(sections.every(index => index >= 0)).toBe(true);
    expect(sections).toEqual([...sections].sort((a, b) => a - b));
    expect(html).toContain("1.5");
    account.quota.providerCreditsUnlimited = true;
    expect(body(account)).toContain("∞");
    expect(renderToStaticMarkup(<LocaleProvider><OwnerAccountBody account={account} nowMs={now} valuesVisible={false} /></LocaleProvider>)).not.toContain('class="owner-account-values"');
  });
});
