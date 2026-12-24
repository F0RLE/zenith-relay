import { describe, expect, test } from "bun:test";
import type { AccountSummary, CandidateRuntimeSnapshot } from "@/features/relay/api/types";
import { accountErrorContext, accountRecoveryKey } from "@/features/relay/components/accounts/accountErrorContext";
import {
  accountDisplayStatus,
  accountQuotaRefreshState,
  accountErrorTranslationKey,
  accountStatusPresentation,
  canDisplayAccountQuota,
  canLaunchCodexAccount,
  cardIndicatorTone,
  currentAccountErrorCode,
  isCodexOauthAccountEligible,
  operationalStatusTone,
  shouldOfferSiwcSignIn,
  transientCandidateTone,
} from "@/features/relay/accountStatus";

test("a direct-only Codex login stays selectable for reauthentication", () => {
  const direct = account({ oauthClientKind: "codex", gatewayBindingAvailable: false });
  expect(canLaunchCodexAccount(direct)).toBeTrue();
  expect(isCodexOauthAccountEligible(direct)).toBeTrue();
  expect(isCodexOauthAccountEligible({ ...direct, authState: { state: "degraded_access_only" } })).toBeTrue();
  expect(isCodexOauthAccountEligible({ ...direct, authState: { state: "requires_reauth" } })).toBeFalse();
});

test("local recovery blocks direct launch even with apparently usable credentials", () => {
  const pending = account({ recoveryRequired: true });
  expect(canLaunchCodexAccount(pending)).toBe(false);
  expect(isCodexOauthAccountEligible(pending)).toBe(false);
  expect(accountStatusPresentation(pending).tone).toBe("info");
});

test("a required sign-in replaces counters and the extra issue action, not error details", () => {
  const expired = account({ authState: { state: "requires_reauth", reason: "invalid_grant" } });
  expect(accountStatusPresentation(expired)).toMatchObject({
    quotaStatus: "requires_reauth", displayedErrorCode: "auth_invalid_grant", issueLabelKey: null,
  });
  const siwc = account({ oauthClientKind: "siwc", authState: { state: "active" },
    credentialDiagnostics: { status: "expired", hasRefreshToken: false, expiresAtMs: 1000, recovery: "sign_in" } });
  expect(accountStatusPresentation(siwc).quotaStatus).toBe("requires_reauth");
  expect(canDisplayAccountQuota(siwc)).toBe(false);
  expect(accountStatusPresentation({ ...siwc, recoveryRequired: true }).tone).toBe("info");
});

test("SIWC uses the pool rather than native credential injection and explains missing consent", () => {
  const siwc = account({ oauthClientKind: "siwc", lastErrorCode: "siwc_plan_use_disabled" });
  expect(canLaunchCodexAccount(siwc)).toBe(false);
  expect(isCodexOauthAccountEligible(siwc)).toBe(false);
  expect(currentAccountErrorCode(siwc)).toBe("siwc_plan_use_disabled");
  expect(accountErrorTranslationKey("siwc_plan_use_disabled")).toBe("accounts.errors.siwcPlanUseDisabled");
});

function account(overrides: Partial<AccountSummary> = {}): AccountSummary {
  return {
    id: "account",
    oauthClientKind: "codex",
    label: "Account",
    identityHint: "Account",
    enabled: true,
    inPool: true,
    draining: false,
    authState: { state: "active" },
    health: "healthy",
    operationalStatus: "rotation",
    models: [],
    allowedModels: [],
    excludedModels: [],
    priority: 1,
    weight: 1,
    apiEquivalent: { microUsd: 0, unpricedTokens: 0 },
    subscription: { planType: null, activeUntilMs: null, status: "active", updatedAtMs: null },
    quota: {},
    quotaRefreshStatus: "updated",
    secretAvailable: true,
    gatewayBindingAvailable: true,
    lastErrorCode: null,
    ...overrides,
  };
}

test("saved model errors never borrow the current proxy or a quota timestamp", () => {
  const context = accountErrorContext(account({
    proxyMode: "account",
    proxyAvailable: true,
    lastErrorCode: "models_forbidden",
    quota: { error: { code: "quota_timeout", occurredAtMs: 123 } },
    refreshState: { models: "stale", quota: "fresh" },
  }), "models_forbidden");
  expect(context).toEqual({
    observed_at: null,
    error_scope: "models",
    failed_request_route: null,
    current_route: { proxy_mode: "account", configuration_valid: true },
    model_catalog_status: "stale",
  });
});

test("quota errors keep only their matching timestamp and no invented route evidence", () => {
  const value = account({ quota: { error: { code: "quota_timeout", occurredAtMs: 123 } } });
  expect(accountErrorContext(value, "quota_timeout").observed_at).toBe("1970-01-01T00:00:00.123Z");
  expect(accountErrorContext(value, "quota_timeout").failed_request_route).toBeNull();
  expect(accountErrorContext(value, "models_forbidden").observed_at).toBeNull();
  value.quota.error!.occurredAtMs = Number.NaN;
  expect(accountErrorContext(value, "quota_timeout").observed_at).toBeNull();
});

test("SIWC without its own counters does not expose a quota-polling state", () => {
  const siwc = account({ oauthClientKind: "siwc", quotaRefreshStatus: "pending" });
  expect(accountQuotaRefreshState(siwc)).toBe("not_available");
  expect(accountStatusPresentation(siwc).tone).toBe("ready");
  expect(accountQuotaRefreshState({ ...siwc, quotaRefreshStatus: "updated" })).toBe("not_available");
  expect(accountQuotaRefreshState({ ...siwc, quotaRefreshStatus: "refreshing" })).toBe("not_available");
  expect(accountQuotaRefreshState({ ...siwc, quotaRefreshStatus: "failed" })).toBe("not_available");
  expect(accountQuotaRefreshState({
    ...siwc, quotaRefreshStatus: "updated", quota: {
      ...siwc.quota,
      primary: { kind: "primary", availableBasisPoints: 7500, explicitlyFull: false, resetAtMs: 5000, windowMinutes: 300, observedAtMs: 1 },
    },
  })).toBe("updated");
  expect(accountQuotaRefreshState({ ...siwc, authState: { state: "requires_reauth", reason: "invalid_grant" } })).toBe("requires_reauth");
  expect(accountQuotaRefreshState({ ...siwc, oauthClientKind: "codex" })).toBe("pending");
});

test("SIWC reset timestamps and Fast counters do not hide missing base quota", () => {
  const reset = { kind: "primary" as const, availableBasisPoints: null, explicitlyFull: null, resetAtMs: 5000, windowMinutes: 300, observedAtMs: 1 };
  const siwc = account({
    oauthClientKind: "siwc", quotaRefreshStatus: "failed",
    quota: {
      primary: reset,
      supplemental: [{ id: "fast", label: "Fast", serviceTier: "fast", window: { ...reset, availableBasisPoints: 9000 } }],
      error: { code: "quota_timeout", occurredAtMs: 123 },
    },
  });
  expect(accountQuotaRefreshState(siwc)).toBe("not_available");
  expect(currentAccountErrorCode(siwc)).toBeNull();
  expect(accountQuotaRefreshState({ ...siwc, quotaRefreshStatus: "updated", quota: {
    ...siwc.quota, primary: { ...reset, availableBasisPoints: 0 },
  } })).toBe("updated");
});

test("SIWC ignores obsolete quota polling errors without hiding route failures", () => {
  const siwc = account({
    oauthClientKind: "siwc", health: "degraded", quotaRefreshStatus: "failed",
    quota: { error: { code: "quota_prepare", occurredAtMs: 123 } }, lastErrorCode: "quota_prepare",
  });
  expect(accountQuotaRefreshState(siwc)).toBe("not_available");
  expect(currentAccountErrorCode(siwc)).toBeNull();
  expect(accountStatusPresentation(siwc).tone).toBe("ready");
  expect(currentAccountErrorCode({ ...siwc, lastErrorCode: "models_transport" })).toBe("models_transport");
  expect(accountStatusPresentation({ ...siwc, lastErrorCode: "models_transport" }).tone).toBe("warning");
  expect(currentAccountErrorCode({ ...siwc, operationalStatus: "unavailable", lastErrorCode: "upstream_transport_connect" })).toBe("upstream_transport_connect");
  expect(accountStatusPresentation({ ...siwc, secretAvailable: false }).tone).toBe("error");
  expect(currentAccountErrorCode({ ...siwc, authState: { state: "requires_reauth", reason: "invalid_grant" } })).toBe("auth_invalid_grant");
  expect(accountQuotaRefreshState({ ...siwc, quota: { ...siwc.quota, limitReached: true } })).toBe("failed");
  expect(currentAccountErrorCode({ ...siwc, oauthClientKind: "codex" })).toBe("quota_prepare");
});

test("SIWC offers sign-in for a model authorization refusal, not for missing quota or other model errors", () => {
  const rejected = account({
    oauthClientKind: "siwc", authState: { state: "error" }, health: "unhealthy",
    routingBlockReason: "auth_error", lastErrorCode: "models_unauthorized",
  });
  expect(shouldOfferSiwcSignIn(rejected)).toBe(true);
  expect(accountQuotaRefreshState(rejected)).toBe("not_available");
  expect(shouldOfferSiwcSignIn({ ...rejected, lastErrorCode: "models_timeout" })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, lastErrorCode: "models_transport" })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, lastErrorCode: "models_forbidden" })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, authState: { state: "active" } })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, oauthClientKind: "codex" })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, routeInactive: true })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, recoveryRequired: true })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, secretAvailable: false })).toBe(false);
  expect(shouldOfferSiwcSignIn({ ...rejected, proxyAvailable: false })).toBe(false);
  expect(shouldOfferSiwcSignIn(account({ oauthClientKind: "siwc" }))).toBe(false);
});

describe("account status policy", () => {
  test("account errors keep the request recovery distinction outside the usage log", () => {
    for (const [category, action] of [
      ["account_auth", "signIn"], ["account_refresh", "refresh"], ["upstream_refresh_token_reused", "refresh"],
      ["account_token_persistence", "storage"], ["upstream_access_program_not_enabled", "accessMode"],
      ["models_secret_store", "storage"], ["models_invalid_client_version", "update"],
      ["models_profile_restore", "restore"], ["models_invalid_response", "catalog"],
      ["models_proxy_unavailable", "catalogConnection"],
    ] as const) {
      expect(accountErrorTranslationKey(category)).toBe(`usage.errorCategories.${category}`);
      expect(accountRecoveryKey(category)).toBe(`usage.recovery.${action}`);
    }
    expect(accountRecoveryKey("credential_refresh_retryable")).toBe("usage.recovery.refresh");
    expect(accountRecoveryKey("credential_persist_failed")).toBe("usage.recovery.storage");
    expect(accountErrorTranslationKey("models_unauthorized")).toBe("usage.errorCategories.models_unauthorized");
    expect(accountRecoveryKey("models_unauthorized")).toBe("usage.recovery.credentials");
    expect(accountRecoveryKey("quota_unauthorized")).toBe("usage.recovery.credentials");
    expect(accountRecoveryKey("quota_forbidden")).toBe("accounts.recovery.permissions");
    expect(accountRecoveryKey("models_forbidden")).toBe("accounts.recovery.permissions");
    expect(accountRecoveryKey("upstream_model_capacity")).toBe("usage.recovery.limit");
  });
  test("rotation recovery requires sign-in without mislabeling temporary storage outages", () => {
    const recovery = account({ authState: { state: "requires_reauth", reason: "token_rotation_recovery_required" } });
    expect(accountQuotaRefreshState(recovery)).toBe("requires_reauth");
    expect(currentAccountErrorCode(recovery)).toBe("auth_token_rotation_recovery_required");
    for (const code of ["auth_token_rotation_recovery_required", "account_rotation_recovery_required", "siwc_rotation_outcome_unknown", "siwc_rotation_checkpoint_invalid", "siwc_rotation_recovery_required"]) {
      expect(accountErrorTranslationKey(code)).toBe("accounts.errors.tokenRotationRecovery");
    }
    expect(accountErrorTranslationKey("siwc_rotation_store_unavailable")).toBe("accounts.errors.rotationStorageUnavailable");
    expect(accountErrorTranslationKey("account_credential_store_unavailable")).toBe("accounts.errors.rotationStorageUnavailable");
  });
  test("SIWC quota wait is a warning without inventing missing quota counters", () => {
    const waiting = account({ oauthClientKind: "siwc", operationalStatus: "quotaWait", quotaRefreshStatus: "pending" });
    expect(accountStatusPresentation(waiting).tone).toBe("warning");
    expect(currentAccountErrorCode(waiting)).toBeNull();
    expect(accountQuotaRefreshState(waiting)).toBe("not_available");
    expect(waiting.quota.primary).toBeUndefined();
  });

  test("only the selected SIWC route's quota wait can replace a linked estimate", () => {
    const siwc = account({ oauthClientKind: "siwc" });
    const wait = { available: false, quotaWait: true, nextRetryAtMs: 500 } as CandidateRuntimeSnapshot;
    expect(accountStatusPresentation(siwc, wait).siwcLimit).toEqual({ retryAtMs: 500 });
    expect(accountStatusPresentation(siwc, wait).statusLabelKey).toBe("pool.memberStatus.siwcQuotaWait");
    expect(accountStatusPresentation(siwc, { ...wait, nextRetryAtMs: null }).siwcLimit).toEqual({ retryAtMs: null });
    expect(accountStatusPresentation(siwc, { ...wait, linkedQuotaWait: true }).siwcLimit).toBeNull();
    expect(accountStatusPresentation(siwc, { ...wait, quotaWait: false }).siwcLimit).toBeNull();
    expect(accountStatusPresentation(siwc, { ...wait, available: true }).siwcLimit).toBeNull();
    expect(accountStatusPresentation({ ...siwc, enabled: false }, wait).siwcLimit).toBeNull();
    expect(accountStatusPresentation(account({ oauthClientKind: "codex" }), wait).siwcLimit).toBeNull();
    const capped = account({ ...siwc, quotaLimitControls: [{ window: "week", basisPoints: 5000 }] });
    expect(accountStatusPresentation(capped, { ...wait, nextRetryAtMs: null })).toMatchObject({
      siwcLimit: null, statusLabelKey: "pool.memberStatus.quotaWait",
    });
    expect(accountStatusPresentation(capped, wait).siwcLimit).toEqual({ retryAtMs: 500 });
  });

  test("a manual limit needs a wait and a fresh reading from its own slot and source", () => {
    const siwc = account({ oauthClientKind: "siwc", quotaLimitSourceAccountId: "reader", quotaLimitControls: [
      { window: "five_hours", slot: "primary", basisPoints: 5100, confirmedUntilMs: 500 },
      { window: "week", slot: "secondary", basisPoints: 6700, confirmedUntilMs: 400 },
    ] });
    const wait = { available: false, quotaWait: true, nextRetryAtMs: null } as CandidateRuntimeSnapshot;
    const window = { explicitlyFull: false, observedAtMs: 100, resetAtMs: 600 };
    const reader = account({ id: "reader", oauthClientKind: "excel_bps", quota: {
      primary: { ...window, kind: "primary", windowMinutes: 300, availableBasisPoints: 8000 },
      secondary: { ...window, kind: "secondary", windowMinutes: 10080, availableBasisPoints: 3301 },
    } });
    const label = (at: number, source = reader, candidate = wait) =>
      accountStatusPresentation(siwc, candidate, source, at).statusLabelKey;
    expect(label(200)).toBe("pool.memberStatus.quotaWait");
    reader.quota.secondary!.availableBasisPoints = 3300;
    expect(label(200)).toBe("pool.memberStatus.quotaLimitReached");
    expect(label(400)).toBe("pool.memberStatus.quotaWait");
    expect(label(200, { ...reader, id: "other" })).toBe("pool.memberStatus.quotaWait");
    expect(label(200, reader, { ...wait, available: true })).toBe("pool.memberStatus.rotation");
    expect(label(200, reader, { ...wait, nextRetryAtMs: 300 })).toBe("pool.memberStatus.siwcQuotaWait");
    expect(label(200, reader, { ...wait, linkedQuotaWait: true })).not.toBe("pool.memberStatus.quotaLimitReached");
    const own = account({ ...reader, quotaLimitControls: siwc.quotaLimitControls });
    expect(accountStatusPresentation(own, wait, null, 200).statusLabelKey).toBe("pool.memberStatus.quotaLimitReached");
    own.quota.limitReached = true;
    expect(accountStatusPresentation(own, wait, null, 200).statusLabelKey).toBe("pool.memberStatus.quotaWait");
  });

  test("only a fresh linked Excel zero identifies the shared quota window", () => {
    const siwc = account({ oauthClientKind: "siwc" });
    const wait = { available: false, quotaWait: true, linkedQuotaWait: true } as CandidateRuntimeSnapshot;
    const window = { availableBasisPoints: 0, explicitlyFull: false, observedAtMs: 100, resetAtMs: 500 };
    const reader = account({ oauthClientKind: "excel_bps", quota: {
      secondary: { ...window, kind: "secondary", windowMinutes: 10080 },
    } });
    const label = (at: number) => accountStatusPresentation(siwc, wait, reader, at).statusLabelKey;
    expect(label(100)).toBe("pool.memberStatus.sharedQuotaWeek");
    reader.quota.primary = { ...window, kind: "primary", windowMinutes: 300, resetAtMs: 400 };
    expect(label(200)).toBe("pool.memberStatus.sharedQuotaBoth");
    expect(label(400)).toBe("pool.memberStatus.sharedQuotaWeek");
    expect(label(500)).toBe("pool.memberStatus.quotaWait");
    reader.quota.secondary!.windowMinutes = 720;
    expect(label(400)).toBe("pool.memberStatus.sharedQuotaWait");
    reader.oauthClientKind = "codex";
    expect(label(200)).toBe("pool.memberStatus.quotaWait");
  });

  test("maps operational and transient scheduler state without treating cooldown as failure", () => {
    expect(operationalStatusTone("rotation")).toBe("ready");
    expect(operationalStatusTone("quotaWait")).toBe("warning");
    expect(operationalStatusTone("unavailable")).toBe("error");
    expect(transientCandidateTone({ halfOpen: true } as CandidateRuntimeSnapshot, 100, true)).toBe("info");
    expect(transientCandidateTone({ nextRetryAtMs: 101 } as CandidateRuntimeSnapshot, 100, true)).toBe("warning");
    expect(transientCandidateTone({ nextRetryAtMs: 101 } as CandidateRuntimeSnapshot, 100, false)).toBeNull();
  });

  test("both cards prioritize recovery over model waits without overriding a blocked member", () => {
    const probe = { halfOpen: true } as CandidateRuntimeSnapshot;
    expect(cardIndicatorTone("ready", undefined, 100, true)).toBe("warning");
    expect(cardIndicatorTone("ready", probe, 100, true)).toBe("info");
    for (const tone of ["error", "disabled", "warning"] as const) {
      expect(cardIndicatorTone(tone, probe, 100, true)).toBe(tone);
    }
  });

  test("a connection cooldown is temporary and never hides an account block", () => {
    const waiting = account({ operationalStatus: "unavailable", lastErrorCode: "upstream_transport_connect" });
    const candidate = { available: false, nextRetryAtMs: 200 } as CandidateRuntimeSnapshot;
    expect(accountStatusPresentation(waiting, candidate).tone).toBe("warning");
    expect(accountStatusPresentation({ ...waiting, proxyAvailable: false }, candidate).tone).toBe("error");
    expect(accountStatusPresentation({ ...waiting, authState: { state: "requires_reauth", reason: "invalid_grant" } }, candidate).tone).toBe("error");
    expect(accountStatusPresentation({ ...waiting, health: "blocked" }, candidate).tone).toBe("error");
    expect(accountStatusPresentation({ ...waiting, health: "unhealthy" }, candidate).tone).toBe("error");
    expect(accountStatusPresentation({ ...waiting, routingBlockReason: "account_unhealthy" }, candidate).tone).toBe("error");
    expect(accountStatusPresentation(account(), { ...candidate, available: true, nextRetryAtMs: null }).tone).toBe("ready");
  });

  test("full quota with a runtime rate limit waits to retry rather than for quota", () => {
    const waiting = account({
      operationalStatus: "unavailable",
      quota: {
        primary: { kind: "primary", availableBasisPoints: 10000, explicitlyFull: true, resetAtMs: 5000, windowMinutes: 300, observedAtMs: 100 },
        secondary: { kind: "secondary", availableBasisPoints: 10000, explicitlyFull: true, resetAtMs: 10000, windowMinutes: 10080, observedAtMs: 100 },
        limitReached: false,
        updatedAtMs: 100,
      },
    });
    const candidate = { available: false, quotaWait: false, nextRetryAtMs: 200 } as CandidateRuntimeSnapshot;
    expect(accountDisplayStatus(waiting, candidate)).toBe("cooldown");
    expect(accountStatusPresentation(waiting, candidate).tone).toBe("warning");
    expect(currentAccountErrorCode(waiting)).toBeNull();
    const recovered = { ...waiting, operationalStatus: "rotation" as const };
    expect(accountDisplayStatus(recovered, { ...candidate, available: true, nextRetryAtMs: null })).toBe("rotation");
  });

  test("proven runtime quota exhaustion takes precedence over a retry deadline", () => {
    const candidate = { available: false, quotaWait: true, nextRetryAtMs: 200 } as CandidateRuntimeSnapshot;
    const waiting = account({ operationalStatus: "quotaWait", routingBlockReason: "quota_exhausted" });
    expect(accountDisplayStatus(waiting, candidate)).toBe("quotaWait");
    expect(accountStatusPresentation(waiting, candidate).tone).toBe("warning");
  });

  test("a recovered route clears the old runtime quota wait, not an account block", () => {
    const waiting = account({ oauthClientKind: "siwc", operationalStatus: "quotaWait" });
    const ready = { available: true } as CandidateRuntimeSnapshot;
    expect(accountDisplayStatus(waiting, { ...ready, available: false, quotaWait: true })).toBe("quotaWait");
    expect(accountDisplayStatus(waiting, ready)).toBe("rotation");
    expect(accountStatusPresentation(waiting, ready).tone).toBe("ready");
    expect(accountDisplayStatus({ ...waiting, quota: { limitReached: true } }, ready)).toBe("quotaWait");
    expect(accountDisplayStatus({ ...waiting, routingBlockReason: "quota_exhausted" }, ready)).toBe("quotaWait");
    expect(accountDisplayStatus({ ...waiting, routeInactive: true }, ready)).toBe("quotaWait");
    expect(accountDisplayStatus({ ...waiting, authState: { state: "requires_reauth", reason: "invalid_grant" } }, ready)).toBe("unavailable");
  });

  test("keeps account eligibility and error precedence explicit", () => {
    expect(isCodexOauthAccountEligible(account({ operationalStatus: "quotaWait" }))).toBeTrue();
    expect(isCodexOauthAccountEligible(account({ inPool: false }))).toBeTrue();
    expect(isCodexOauthAccountEligible(account({ oauthClientKind: "excel_bps" }))).toBeFalse();
    expect(isCodexOauthAccountEligible(account({ draining: true }))).toBeFalse();
    expect(accountErrorTranslationKey("synthetic_retired_error")).toBe("accounts.errors.unknown");
    expect(currentAccountErrorCode(account({ operationalStatus: "quotaWait", routingBlockReason: "quota_exhausted" }))).toBeNull();
    expect(currentAccountErrorCode(account({ quotaRefreshStatus: "failed", quota: { error: { code: "quota_timeout" } } }))).toBe("quota_timeout");
    expect(currentAccountErrorCode(account({ authState: { state: "requires_reauth", reason: "expired" } }))).toBe("auth_expired");
    expect(currentAccountErrorCode(account({ authState: { state: "requires_reauth", reason: "expired" }, lastErrorCode: "models_prepare" }))).toBe("auth_expired");
    expect(currentAccountErrorCode(account({ operationalStatus: "unavailable", lastErrorCode: "provider_timeout" }))).toBe("provider_timeout");
    expect(currentAccountErrorCode(account({ operationalStatus: "unavailable", authState: { state: "active" }, health: "healthy" }))).toBeNull();
  });

  test("does not let a stale quota result hide a required sign-in", () => {
    expect(accountQuotaRefreshState(account({
      quotaRefreshStatus: "updated",
      authState: { state: "requires_reauth", reason: "expired_refresh_token" },
    }))).toBe("requires_reauth");
    expect(accountQuotaRefreshState(account({
      quotaRefreshStatus: "updated",
      authState: { state: "requires_reauth", reason: "reused_refresh_token" },
    }))).toBe("updated");
  });

  test("disables direct ChatGPT launch for terminal account states", () => {
    expect(canLaunchCodexAccount(account())).toBeTrue();
    expect(canLaunchCodexAccount(account({
      authState: { state: "requires_reauth", reason: "invalid_grant" },
      routingBlockReason: "reauth_required",
    }))).toBeFalse();
    expect(canLaunchCodexAccount(account({ enabled: false, routingBlockReason: "disabled" }))).toBeFalse();
    expect(canLaunchCodexAccount(account({ proxyAvailable: false, routingBlockReason: "proxy_unavailable" }))).toBeFalse();
    expect(canLaunchCodexAccount(account({ clientAuthStatus: "login_required" }))).toBeFalse();
    expect(canLaunchCodexAccount(account({ health: "unhealthy", routingBlockReason: "account_unhealthy" }))).toBeFalse();
    expect(canLaunchCodexAccount(account({ inPool: false, routingBlockReason: "not_in_pool" }))).toBeTrue();
  });

  test("does not surface an expired subscription as a generic account error", () => {
    expect(currentAccountErrorCode(account({
      operationalStatus: "unavailable",
      routingBlockReason: "subscription_expired",
      subscription: { planType: "plus", activeUntilMs: 1, status: "expired", updatedAtMs: 2 },
    }))).toBeNull();
  });

  test("keeps the account failure visible when quota monitoring also fails", () => {
    for (const lastErrorCode of ["workspace_disabled", "upstream_unauthorized", "checkpoint", "captcha"]) {
      const unavailable = account({
        operationalStatus: "unavailable",
        lastErrorCode,
        quotaRefreshStatus: "failed",
        quota: { error: { code: "quota_timeout" } },
      });
      expect(currentAccountErrorCode(unavailable)).toBe(lastErrorCode);
      expect(accountQuotaRefreshState(unavailable)).toBe("failed");
      expect(accountStatusPresentation(unavailable).tone).toBe("error");
    }
  });

  test("monitoring failures warn without presenting a routable account as broken", () => {
    for (const code of ["quota_timeout", "quota_transport"]) {
      const failed = account({ quotaRefreshStatus: "failed", quota: { error: { code } } });
      expect(currentAccountErrorCode(failed)).toBe(code);
      expect(accountStatusPresentation(failed).tone).toBe("warning");
      expect(canLaunchCodexAccount(failed)).toBeTrue();
      expect(accountStatusPresentation({ ...failed, operationalStatus: "unavailable", routingBlockReason: "proxy_unavailable" }).tone).toBe("error");
      expect(accountStatusPresentation({ ...failed, authState: { state: "requires_reauth", reason: "invalid_grant" } }).tone).toBe("error");
      expect(accountStatusPresentation({ ...failed, enabled: false, operationalStatus: "disabled" }).tone).toBe("disabled");
      expect(accountStatusPresentation({ ...failed, quotaRefreshStatus: "updated", quota: {} }).tone).toBe("ready");
    }
    for (const lastErrorCode of ["models_timeout", "models_transport", "models_http_status", "models_endpoint_not_found"]) {
      expect(accountStatusPresentation(account({ lastErrorCode }))).toMatchObject({
        tone: "warning", displayedErrorCode: lastErrorCode, issueLabelKey: null,
      });
      expect(accountStatusPresentation(account({ lastErrorCode, operationalStatus: "unavailable" })).tone).toBe("error");
    }
    expect(accountStatusPresentation(account({ lastErrorCode: "siwc_plan_use_disabled" })).tone).toBe("error");
  });

  test("quota refresh hides the previous error from the indicator, not required sign-in", () => {
    const refreshing = account({ quotaRefreshStatus: "refreshing", lastErrorCode: "models_timeout" });
    expect(accountStatusPresentation(refreshing)).toMatchObject({
      status: "rotation",
      tone: "disabled",
      quotaStatus: "refreshing",
      quotaStatusLabelKey: "accounts.quotaRefreshStatus.refreshing",
      errorCode: "models_timeout",
      displayedErrorCode: null,
    });
    expect(accountStatusPresentation({ ...refreshing, quotaRefreshStatus: "updated" })).toMatchObject({
      tone: "warning", quotaStatusLabelKey: null, displayedErrorCode: "models_timeout",
    });
    expect(accountStatusPresentation({
      ...refreshing, authState: { state: "requires_reauth", reason: "invalid_grant" },
    })).toMatchObject({
      status: "unavailable", tone: "error", quotaStatus: "requires_reauth", displayedErrorCode: "auth_invalid_grant",
    });
  });

  test("maps safe error codes to stable translation keys", () => {
    expect(accountErrorTranslationKey("HTTP 429 rate-limit")).toBe("accounts.errors.rateLimited");
    expect(accountErrorTranslationKey("INVALID_GRANT")).toBe("accounts.errors.invalidGrant");
    expect(accountErrorTranslationKey("quota_exhausted")).toBe("accounts.errors.quotaExhausted");
    expect(accountErrorTranslationKey("unknown_provider_problem")).toBe("accounts.errors.unknown");
    expect(accountErrorTranslationKey("upstream_forbidden")).toBe("usage.errorCategories.upstream_forbidden");
    expect(accountErrorTranslationKey("models_forbidden")).toBe("usage.errorCategories.models_forbidden");
    expect(accountErrorTranslationKey("models_endpoint_not_found")).toBe("accounts.errors.modelsEndpointNotFound");
    expect(accountErrorTranslationKey("models_http_status")).toBe("accounts.importFailureReasons.modelsHttpStatus");
    expect(accountErrorTranslationKey("models_prepare")).toBe("usage.errorCategories.models_prepare");
    expect(accountErrorTranslationKey("models_transport")).toBe("accounts.errors.modelsConnection");
    expect(accountErrorTranslationKey("quota_timeout")).toBe("accounts.errors.quotaTimeout");
    expect(accountErrorTranslationKey("quota_transport")).toBe("accounts.errors.quotaConnection");
    expect(accountErrorTranslationKey("proxy_unavailable")).toBe("accounts.errors.connection");
    expect(accountErrorTranslationKey("quota_forbidden")).toBe("accounts.errors.quotaForbidden");
    expect(accountErrorTranslationKey("quota_unauthorized")).toBe("accounts.errors.quotaUnauthorized");
    expect(accountErrorTranslationKey("subscription_forbidden")).toBe("accounts.errors.blocked");
    expect(accountErrorTranslationKey("checkpoint")).toBe("accounts.errors.verificationRequired");
    expect(accountErrorTranslationKey("deactivated_workspace")).toBe("accounts.errors.blocked");
    expect(accountErrorTranslationKey("account_blocked")).toBe("accounts.errors.blocked");
  });

  test("uses the same surface color outside the pool as on the account card", () => {
    expect(accountStatusPresentation(account({ inPool: false, operationalStatus: "rotation" })).tone).toBe("ready");
    expect(accountStatusPresentation(account({ inPool: false, operationalStatus: "quotaWait" })).tone).toBe("warning");
    expect(accountStatusPresentation(account({ inPool: false, operationalStatus: "disabled" })).tone).toBe("disabled");
    expect(accountStatusPresentation(account({ inPool: false, operationalStatus: "unavailable", lastErrorCode: "provider_timeout" })).tone).toBe("error");
    expect(accountStatusPresentation(account({
      inPool: false,
      operationalStatus: "rotation",
      quotaRefreshStatus: "failed",
      quota: { error: { code: "quota_timeout" } },
    })).tone).toBe("warning");
    expect(accountStatusPresentation(account({ inPool: false, recoveryRequired: true })).tone).toBe("info");
  });
});
