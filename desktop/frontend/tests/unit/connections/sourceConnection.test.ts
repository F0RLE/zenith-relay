import { expect, test } from "bun:test";
import { createInstance } from "i18next";
import en from "@/i18n/locales/en.json" with { type: "json" };
import { sourceErrorDetails } from "@/features/relay/components/sources/sourceError";

const i18n = createInstance();
await i18n.init({ lng: "en", resources: { en: { translation: en } }, interpolation: { escapeValue: false } });

test("observed successful HTTP and validated WebSocket statuses are not source errors", () => {
  for (const status of [101, 200, 204, 307]) expect(sourceErrorDetails(status, i18n.t)).toBeNull();
});

test("connection diagnostics reuse the existing safe HTTP error reasons", () => {
  for (const status of [400, 401, 402, 403, 404, 429, 500]) {
    const details = sourceErrorDetails(status, i18n.t)!;
    expect(details).toEqual(sourceErrorDetails(`HTTP ${status}`, i18n.t));
    expect(details.error.status).toBe(status);
    expect(details.summary).not.toContain(`HTTP ${status}`);
  }
});

test("a payment refusal names billing instead of a request-rate limit", () => {
  for (const code of ["credit_balance_exhausted", "insufficient_balance", "upstream_insufficient_balance", " upstream_insufficient_balance "]) {
    expect(sourceErrorDetails(code, i18n.t)).toMatchObject({
      summary: "Insufficient provider balance", hint: en.usage.recovery.balance,
    });
  }
  for (const code of [402, "billing_error", "upstream_billing_error"]) {
    expect(sourceErrorDetails(code, i18n.t)).toMatchObject({
      summary: "Provider billing issue", hint: en.usage.recovery.balance,
    });
  }
});

test("catalog refusals use structured evidence, never the provider's message or an unknown code", () => {
  const privateText = "Messages: private conversation HTTP 401";
  for (const protocol of ["responses", "chat_completions", "messages", "gemini", "gemini_interactions"] as const) {
    const details = sourceErrorDetails(privateText, i18n.t, {
      code: "models_forbidden", status: 403, protocol, partial: true,
    })!;
    expect(details.error).toMatchObject({ code: "models_forbidden", status: 403 });
    expect(details.summary).toBe(`${details.error.route}: ${en.usage.errorCategories.models_forbidden}`);
    expect(details.hint).toBe(en.sources.recovery.access);
    expect(JSON.stringify(details)).not.toContain("private");
  }
  const mixed = sourceErrorDetails(privateText, i18n.t, {
    code: "rlk_fixture_private", status: null, protocol: null, partial: true,
  })!;
  expect(JSON.stringify(mixed)).not.toContain("private");
  expect(mixed.summary).toBe(en.errors.source_refresh_partial);
  expect(mixed.error.status).toBeUndefined();
  expect(sourceErrorDetails(privateText, i18n.t)?.error.status).toBeUndefined();
});

test("known provider limits take precedence over a bare HTTP 429", () => {
  for (const [code, hint] of [
    ["upstream_insufficient_balance", en.usage.recovery.balance],
    ["upstream_project_spend_limit", en.usage.recovery.spending],
    ["upstream_daily_quota", en.usage.recovery.quota],
    ["upstream_rate_limited", en.usage.recovery.limit],
    ["models_rate_limited", en.sources.recovery.limit],
  ] as const) {
    expect(sourceErrorDetails(code, i18n.t, { code, status: 429, protocol: null, partial: false })?.hint).toBe(hint);
  }
  expect(sourceErrorDetails(429, i18n.t)?.hint).toBe(en.sources.recovery.limit);
  expect(sourceErrorDetails(503, i18n.t)?.summary).toBe(en.sources.errors.unavailable);
  expect(sourceErrorDetails(529, i18n.t)?.summary).toBe(en.usage.errorCategories.upstream_overloaded);
});

test("invalid protocol and runtime configuration require a settings change, not waiting", () => {
  expect(sourceErrorDetails("source_protocol_invalid", i18n.t)?.hint).toBe(en.sources.recovery.address);
  expect(sourceErrorDetails("source_runtime_invalid", i18n.t)?.hint).toBe(en.sources.recovery.configuration);
});

test("known access program errors have a precise title and one action", () => {
  for (const code of ["upstream_access_program_invalid", "upstream_access_program_not_enabled"] as const) {
    expect(sourceErrorDetails(code, i18n.t)).toMatchObject({
      summary: en.usage.errorCategories[code], hint: en.usage.recovery.accessMode,
    });
  }
});

test("transport failure and timeout remain distinct without a made-up status", () => {
  for (const status of [408, 504]) expect(sourceErrorDetails(status, i18n.t)?.summary).toBe("API request timed out");
  expect(sourceErrorDetails("upstream_quota_exhausted", i18n.t)?.summary).toBe("Quota exhausted");
  expect(sourceErrorDetails(429, i18n.t)?.summary).toBe("Request limit reached");
  expect(sourceErrorDetails("unrecognized", i18n.t)?.hint).not.toContain("API address");
  expect(sourceErrorDetails("connect", i18n.t)?.summary).toBe("Could not connect to the API");
  expect(sourceErrorDetails("timeout", i18n.t)?.summary).toBe("API request timed out");
  expect(sourceErrorDetails("timeout", i18n.t)?.error.status).toBeUndefined();
});

test("spending and daily quotas use scoped titles and never recommend a new login", () => {
  for (const [code, title, hint] of [
    ["upstream_key_spend_limit", "API key budget reached", "spending"],
    ["api_key_spend_limit_exceeded", "API key budget reached", "spending"],
    ["enforced_spend_limit_reached", "Monthly budget reached", "spending"],
    ["upstream_daily_quota", "Daily quota exhausted", "quota"],
  ] as const) {
    expect(sourceErrorDetails(code, i18n.t)).toMatchObject({ summary: title, hint: en.usage.recovery[hint] });
  }
});
