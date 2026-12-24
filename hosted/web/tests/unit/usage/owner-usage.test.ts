import { expect, test } from "bun:test";
import { hostedOwnerPages, hostedOwnerSections, ownerSectionPath } from "@shared/hosted/hostedOwnerWorkspace";
import { ownerAccountPages, ownerRuntimeMainPages, ownerWorkspaceMainPages } from "@/features/app/routes";
import { ownerLoginHref, ownerSignInDestination } from "@/api/owner/ownerNavigation";
import { defaultOwnerUsage, ownerRequestPath, ownerUsageHref,
  parseOwnerRequest, parseOwnerUsagePage, parseOwnerUsageView } from "@/api/owner/ownerUsage";

const request = "00000000-0000-4000-8000-000000000001", workspace = "00000000-0000-4000-8000-000000000002";
const key = "00000000-0000-4000-8000-000000000003", source = "00000000-0000-4000-8000-000000000004";
const from = 1709251200123, to = from + 3_600_000;

test("owner chart links preserve exact millisecond bounds, filters and safe request references", () => {
  const view = { errors: true, window: { from, to }, model: "example/a:fast", workspace, key, source, accounting: "pending" } as const;
  const href = new URL(ownerUsageHref(view, request), "http://localhost:1443");
  expect(ownerRequestPath(href.pathname)).toBe(request);
  expect(parseOwnerUsageView(href.search)).toMatchObject(view);
  expect(parseOwnerUsageView("")?.window).toEqual(defaultOwnerUsage.window);
  expect(parseOwnerUsageView("?hours=0")?.window).toEqual({ hours: 0 });
  for (const query of ["hours=00", "hours=48", "tab=customer", "hours=168&hours=24", `from_ms=${to}&to_ms=${from}`,
    `from_ms=${from}`, `from_ms=${from}&to_ms=${to}&hours=24`, "model=not+a+model", "source_id=secret", "report=customer"])
    expect(parseOwnerUsageView(query)).toBeNull();
  expect(ownerRequestPath("/admin/usage/requests/" + request + "/extra")).toBeNull();
  expect(ownerRequestPath("/app/usage/requests/" + request)).toBeNull();
});

test("embedded sections keep navigation order and distinct sign-in and reauthentication targets", () => {
  expect([...ownerWorkspaceMainPages, ...ownerAccountPages].map(page => page.id)).toEqual(hostedOwnerSections);
  expect(ownerRuntimeMainPages.map(page => page.id)).toEqual(
    ownerWorkspaceMainPages.filter(page => page.id !== "payment-methods").map(page => page.id));
  for (const page of hostedOwnerPages) {
    const pathname = ownerSectionPath(page.id);
    for (const reauth of [false, true]) {
      const url = new URL(ownerLoginHref({ pathname, search: "" }, reauth), "http://localhost:1443");
      expect(url.searchParams.get("return")).toBe(page.login || reauth ? pathname : null);
      expect(ownerSignInDestination(url.search, reauth)).toBe(page.login || reauth ? pathname : "/admin/overview");
    }
  }
  expect(ownerSignInDestination("?return=/admin/unlisted", true)).toBe("/admin/overview");
});

test("owner sign-in returns to canonical owner pages and bounded usage views", () => {
  const view = { errors: true, window: { from, to }, model: "example/a:fast", key, stage: "dispatch" } as const;
  const connections = "/admin/connections";
  for (const target of [ownerUsageHref(view), ownerUsageHref(view, request), "/admin/usage?hours=0", "/admin/operations/setup", "/admin/referrals", "/admin/models", "/admin/pools?tab=models", "/admin/profile",
    "/admin/overview?tab=workers", "/admin/pools?tab=workers",
    "/admin/service", "/admin/economics", connections, ...["accounts", "api", "proxies", "automations", "trash"].map(tab => `${connections}?tab=${tab}`)]) {
    const login = ownerLoginHref(new URL(target, "http://localhost:1443"));
    const search = login.slice("/admin/login".length);
    expect(ownerSignInDestination(search)).toBe(target);
    expect(ownerSignInDestination(search + "&return=/admin/usage")).toBe("/admin/overview");
  }
  expect(ownerLoginHref({ pathname: "/admin/usage", search: "?model=wrong%20model" })).toBe("/admin/login");
  for (const target of ["//other.example/admin/usage", "https://other.example/admin/usage", "/admin\\usage",
    "/admin/usage/requests/../usage", "/admin/usage#next", "/admin/usage?hours=48", "/admin/usage?unrelated=1", "/app/usage",
    "/admin/operations/setup?next=1", "/admin/operations/setup/../overview", "/admin/referrals?next=1", "/admin/models?next=1",
    "/admin/pools?tab=models&next=1", "/admin/pools?tab=models&tab=members", "/admin/profile?next=1", "/admin/profile/../overview",
    "/admin/overview?tab=workers&next=1", "/admin/overview?tab=workers&tab=members", "/admin/pools?tab=workers&next=1",
    `${connections}?tab=api&tab=trash`, `${connections}?tab=accounts&next=//other.example`, `${connections}?tab=unknown`])
    expect(ownerSignInDestination(new URLSearchParams({ return: target }).toString())).toBe("/admin/overview");
});

const heldRow = {
  request_id: request, model: "example/a:fast", started_at_ms: from, workspace_id: workspace, key_id: key,
  source_id: source, execution: "completed", accounting: "pending", issues: ["settlement"], posted_micro_usd: null,
};
const list = { version: 1, from_ms: from, to_ms: to, as_of_ms: to + 1, errors: true, items: [heldRow], next_before: null };

test("completed request with unsettled money is one error row; its charge is not zero", () => {
  const view = { errors: true, window: { from, to }, key };
  expect(parseOwnerUsagePage(list, view).items[0]).toMatchObject({ posted: null, issues: ["settlement"], execution: "completed" });
  for (const row of [{ ...heldRow, issues: [] }, { ...heldRow, posted_micro_usd: "0" },
    { ...heldRow, started_at_ms: to }, { ...heldRow, key_id: workspace }, { ...heldRow, execution: "uncertain" }])
    expect(() => parseOwnerUsagePage({ ...list, items: [row] }, view)).toThrow();
  expect(() => parseOwnerUsagePage({ ...list, next_before: request }, view)).toThrow();
  expect(() => parseOwnerUsagePage({ ...list, items: [heldRow, heldRow] }, view)).toThrow();
});

test("owner rows preserve exact measured usage and distinguish unknown fields from zero", () => {
  const view = { errors: true, window: { from, to }, key };
  const read = (row: Record<string, unknown>) => parseOwnerUsagePage({ ...list, items: [{ ...heldRow, ...row }] }, view).items[0];
  expect(read({})).toMatchObject({ keyName: null, tokens: null, elapsed: null, firstToken: null });
  expect(read({ key_name: "Editor", source_name: "Source", total_tokens: "18446744073709551614",
    elapsed_ms: 850, first_token_ms: 0, generation_tokens_per_second: 54.5 }))
    .toMatchObject({ keyName: "Editor", sourceName: "Source", tokens: 18446744073709551614n, elapsed: 850, firstToken: 0, generation: 54.5 });
  for (const invalid of [{ key_name: "bad\nname" }, { first_token_ms: 1 }, { elapsed_ms: 10, first_token_ms: 11 },
    { source_id: null, source_name: "Unknown binding" }, { generation_tokens_per_second: 20 },
    { elapsed_ms: 80, generation_tokens_per_second: 1001 }, { total_tokens: "18446744073709551615" }, { elapsed_ms: 90001 }])
    expect(() => read(invalid)).toThrow();
});

test("owner totals cannot describe a different population from their first page", () => {
  const view = { errors: true, window: { from, to }, key };
  const totals = { requests: "1", completed: "1", finished: "1", token_samples: "0", total_tokens: null,
    partial_tokens: "0", unsettled: "1", spend_micro_usd: "0" };
  const choices = { models: ["example/a:fast"], sources: [{ id: source, name: "Source" }] };
  expect(parseOwnerUsagePage({ ...list, totals, choices }, view)).toMatchObject({
    totals: { requests: 1n, outcome: { completed: 1n, finished: 1n }, tokens: null, unsettled: 1n }, choices,
  });
  for (const invalid of [{ completed: "2" }, { requests: "2" }, { finished: "0" }, { token_samples: "1" }])
    expect(() => parseOwnerUsagePage({ ...list, totals: { ...totals, ...invalid } }, view)).toThrow();
  expect(() => parseOwnerUsagePage({ ...list, choices: { ...choices, sources: [...choices.sources, ...choices.sources] } }, view)).toThrow();
});

test("owner detail keeps purchased valuation separate and fails closed on fabricated attempt stages", () => {
  const evidence = {
    version: 1, as_of_ms: to, workspace_id: workspace, protocol: "messages", streaming: true, issues: ["settlement"],
    receipt: { ...heldRow, started_at_s: Math.floor(from / 1000), tariff_revision: "2", currency: "USD",
      precision: 6, input_tokens: "0", output_tokens: null, cached_tokens: null, total_tokens: null,
      hold_micro_usd: "9223372036854775807", charge_micro_usd: null, credit: null, basis: null, wallet_receipt_id: null,
      usage_quality: "partial" },
    attempt: { id: key, source_id: source, purchase_revision: "1", valued_micro_usd: "9007199254740993", terminal: "completed" },
    timeline: [{ event: "reserved", at_ms: from }, { event: "dispatch_permitted", at_ms: from + 5 },
      { event: "terminal_observed", at_ms: from + 10 }],
  };
  const detail = parseOwnerRequest(evidence, request);
  expect(detail.protocol).toBe("messages");
  expect(() => parseOwnerRequest({ ...evidence, protocol: "invalid" }, request)).toThrow();
  expect(detail.attempt?.value).toBe(9007199254740993n);
  const backup = { policy_revision: "2", observations: [workspace, key] };
  expect(parseOwnerRequest({ ...evidence, attempt: { ...evidence.attempt, backup } }, request).attempt?.backup)
    .toEqual({ revision: 2n, observations: [workspace, key] });
  for (const malformed of [{ ...backup, policy_revision: "0" }, { ...backup, observations: [] },
    { ...backup, observations: [key, key] }]) {
    expect(() => parseOwnerRequest({ ...evidence, attempt: { ...evidence.attempt, backup: malformed } }, request)).toThrow();
  }
  expect(detail.receipt.charge).toBeNull();
  expect(detail.receipt.hold).toBe(9223372036854775807n);
  const measured = { ...evidence, key_name: "Editor", first_token_ms: 50, receipt: {
    ...evidence.receipt, input_tokens: "70", cached_tokens: "10", output_tokens: "30", total_tokens: "100",
    elapsed_ms: 850, generation_tokens_per_second: 60, usage_quality: "partial",
    cache_write_usage: { input_tokens: "70", cached_tokens: "10", write_tokens: "20" },
  } };
  expect(parseOwnerRequest(measured, request)).toMatchObject({ keyName: "Editor", firstToken: 50, cacheWrite: 20n });
  expect(parseOwnerRequest({ ...measured, receipt: { ...measured.receipt, cache_write_usage: {
    ...measured.receipt.cache_write_usage, input_tokens: "71",
  } } }, request).cacheWrite).toBeNull();
  expect(() => parseOwnerRequest({ ...measured, first_token_ms: 851 }, request)).toThrow();
  const event = {
    diagnostic_version: 1, event_id: source, request_id: request, correlation_id: request, attempt_id: key,
    component: "hosted_executor", stage: "settlement", category: "accounting", severity: "warning", origin: "relay",
    code: "hosted_settlement_deferred", summary_key: "diagnostics.settlementDeferred", sequence: "1",
    cause_status: "unknown", occurred_at_ms: from, observed_at_ms: from + 1, expires_at_ms: to,
    evidence: { http_status: null },
  };
  const withEvents = { ...evidence, diagnostics: [event], diagnostic_coverage: "partial" };
  expect(parseOwnerRequest(withEvents, request).diagnostics[0]?.code).toBe(event.code);
  for (const invalid of [
    { ...withEvents, diagnostics: [{ ...event, attempt_id: workspace }] },
    { ...withEvents, diagnostics: [{ ...event, request_id: workspace }] },
    { ...withEvents, diagnostics: [event, event] },
    { ...withEvents, diagnostic_coverage: "unavailable" },
  ]) {
    expect(parseOwnerRequest(invalid, request)).toMatchObject({
      diagnostics: [], coverage: "unavailable", timeline: detail.timeline, receipt: detail.receipt,
    });
  }
  expect(() => parseOwnerRequest({ ...evidence, attempt: null }, request)).toThrow();
  expect(() => parseOwnerRequest({ ...evidence, timeline: [...evidence.timeline,
    { event: "credit_posted", at_ms: from + 20 }] }, request)).toThrow();
  expect(() => parseOwnerRequest(evidence, workspace)).toThrow();
});
