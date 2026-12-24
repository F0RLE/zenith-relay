import { expect } from "@playwright/test";
import { join } from "node:path";
import { fixtureOrigin } from "../../../test-support/files.mjs";
import { openLatestRequestsInterval } from "./usage-chart.mjs";

export async function checkOwnerUsage({ owner, customer, origin, api, requestId }) {
  origin = fixtureOrigin(origin);
  if (api !== origin + "/api/hosted/v1/" || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(requestId))
    throw new Error("Invalid owner usage fixture target");
  const base = api + "admin/usage/", detail = base + "requests/" + requestId;
  const customerHttp = customer.context().request;
  const context = await owner.context().browser().newContext({ storageState: await owner.context().storageState() });
  const page = await context.newPage();
  const http = page.context().request;
  const read = async url => {
    const r = await http.get(url);
    expect(r.status()).toBe(200);
    expect(r.headers()["cache-control"]).toBe("no-store");
    return (await r.json()).data;
  };
  for (const url of [base + "requests", base + "errors", detail]) {
    expect((await customerHttp.get(url)).status()).toBe(401);
    const anonymousContext = await owner.context().browser().newContext();
    try { expect((await anonymousContext.request.get(url, { maxRedirects: 0 })).status()).toBe(401); }
    finally { await anonymousContext.close(); }
  }
  const target = `/admin/usage/requests/${requestId}?hours=24&tab=errors`;
  const anonymous = await customerHttp.get(origin + target, { maxRedirects: 0 });
  expect(anonymous.status()).toBe(303);
  expect(anonymous.headers().location).toBe("/admin/login?" + new URLSearchParams({ return: target }));
  expect((await http.post(detail, { data: {} })).status()).toBe(405);
  for (const query of ["hours=48", "from_ms=1", "hours=24&hours=168", "accounting=closed", "tab=errors", "model=space%20name",
    "stage=unknown&stage=dispatch", "origin=other", "severity=severe", "category=preview", "code=unbounded%20text"])
    expect((await http.get(base + "requests?" + query)).status()).toBe(400);
  const defaultList = await read(base + "requests");
  expect(defaultList.to_ms - defaultList.from_ms).toBe(168 * 3600000);
  const allTime = await read(base + "requests?hours=0");
  expect(allTime.to_ms).toBe(allTime.as_of_ms);
  expect(BigInt(allTime.totals.requests)).toBeGreaterThanOrEqual(BigInt(defaultList.totals.requests));
  const exact = await read(detail);
  expect(exact.receipt.request_id).toBe(requestId);
  expect(exact.receipt.charge_micro_usd).toBe("4000");
  expect(exact.receipt.credit).toBeNull();
  expect(exact.attempt.source_id).toMatch(/^[0-9a-f-]{36}$/);
  expect(exact.timeline.map(x => x.event)).toContain("dispatch_permitted");
  expect(exact.timeline.map(x => x.event)).toContain("hold_closed");
  expect(exact.diagnostic_coverage).toBe("partial");
  expect(exact.diagnostics).toHaveLength(1);
  expect(exact.diagnostics[0]).toMatchObject({ request_id: requestId, attempt_id: exact.attempt.id,
    stage: "upstream_read", code: "upstream_transport_body", origin: null, category: "transport", severity: "error" });
  const wire = JSON.stringify(exact);
  for (const forbidden of ["input_tag", "send_tag", "base_url", "proxy", "authorization", "prompt", "api_secret", "response_body"])
    expect(wire).not.toContain(forbidden);

  // Opening the live stream can replace the first overview before selection.
  // The chosen interval must match one whole revision actually returned here.
  const overviews = [];
  const observeChart = r => {
    if (r.url() === api + "admin/overview/usage?hours=24" && r.ok()) overviews.push(r.json());
  };
  page.on("response", observeChart);
  await page.goto(origin + "/admin/overview");
  await openLatestRequestsInterval(page);
  page.off("response", observeChart);
  const intervals = (await Promise.all(overviews)).map(({ data: chart }) =>
    `${origin}/admin/usage?from_ms=${chart.as_of_ms - 3600000}&to_ms=${chart.as_of_ms}`);
  expect(intervals).toContain(page.url());
  const listUrl = page.url();
  const requestLink = page.getByRole("link", { name: `Request details ${requestId}`, exact: true });
  await expect(requestLink).toHaveCount(1);
  await requestLink.focus();
  await requestLink.press("Enter");
  await expect(page).toHaveURL(listUrl);
  const dialog = page.getByRole("dialog");
  const net = dialog.getByTestId("request-charge-total");
  const technical = dialog.locator(".request-technical-details");
  const disclosure = technical.locator(":scope > summary");
  await expect(net).toHaveText("$0.004000");
  await expect(dialog.locator(".request-notice h3")).toHaveText("Reading the upstream response was interrupted");
  const usageWarning = exact.receipt.usage_quality === "partial" ? "Token counts are incomplete" : "Final usage not confirmed";
  await expect(dialog.getByText(usageWarning, { exact: true })).toBeVisible();
  await expect(technical).not.toHaveAttribute("open");
  await disclosure.click();
  const diagnostics = technical.locator(".request-diagnostics");
  await expect(technical.getByRole("heading", { name: "Diagnostics", exact: true })).toBeVisible();
  await expect(dialog.getByText("Reading the upstream response was interrupted", { exact: true })).toHaveCount(1);
  await expect(diagnostics.locator("code")).toHaveAccessibleDescription("Reading the upstream response was interrupted");
  await expect(diagnostics.getByText("upstream_transport_body", { exact: true })).toBeVisible();
  await expect(technical).not.toContainText(exact.attempt.source_id);
  await expect(technical).not.toContainText(exact.attempt.id);
  const refresh = page.getByRole("button", { name: "Refresh request", exact: true });
  const stale = dialog.getByRole("status").filter({ hasText: "Could not refresh the status. Showing the last data received." });
  await page.route(detail, route => route.fulfill({ status: 503, json: { error: { code: "admin_unavailable" } } }), { times: 1 });
  await refresh.click();
  await expect(stale).toBeVisible();
  await expect(net).toHaveText("$0.004000");
  await expect(diagnostics.getByText("upstream_transport_body", { exact: true })).toBeVisible();
  await refresh.click();
  await expect(stale).toHaveCount(0);
  await expect(refresh).toBeEnabled();
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(page).toHaveURL(listUrl);
  await expect(requestLink).toBeFocused();
  await page.getByRole("combobox", { name: "Issues", exact: true }).click();
  await page.getByRole("option", { name: "Only requests with issues", exact: true }).click();
  await expect(page).toHaveURL(listUrl + "&tab=errors");
  const errorsUrl = new URL(page.url());
  errorsUrl.searchParams.delete("tab");
  const errors = await read(base + "errors" + errorsUrl.search);
  const cases = errors.items.filter(x => x.request_id === requestId);
  expect(cases).toHaveLength(1);
  expect(cases[0].diagnostic).toEqual(exact.diagnostics[0]);
  expect(errors.items.every(x => x.issues.length > 0)).toBe(true);
  expect(errors.items.length).toBeLessThan(defaultList.items.length);
  await expect(page.locator(".request-table")).not.toContainText("Reading the upstream response was interrupted");
  for (const [field, value] of Object.entries({
    model: exact.receipt.model, stage: "upstream_read", category: "transport", severity: "error", code: "upstream_transport_body",
  })) errorsUrl.searchParams.set(field, value);
  const selected = await read(base + "errors" + errorsUrl.search);
  expect(selected.items.map(item => item.request_id)).toEqual([requestId]);
  errorsUrl.searchParams.set("tab", "errors");
  const filteredUrl = errorsUrl.href;
  await page.goto(filteredUrl);
  await expect(page.locator(".request-table tbody tr")).toHaveCount(1);
  await expect(requestLink).toBeVisible();
  await expect(page.getByRole("button", { name: "Additional filters", exact: true })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Reset filters", exact: true })).toBeVisible();
  const lookup = page.getByRole("searchbox", { name: "Request ID", exact: true });
  await lookup.fill("not-an-id");
  await lookup.press("Enter");
  await expect(page.getByRole("alert")).toHaveText("Enter the full request ID.");
  await lookup.fill("11111111-1111-4111-8111-111111111111");
  await lookup.press("Enter");
  await expect(page.getByText("Request not found in retained history.")).toBeVisible();
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await lookup.fill(requestId.toUpperCase());
  await lookup.press("Enter");
  await expect(net).toHaveText("$0.004000");
  await page.keyboard.press("Escape");

  const detailUrl = new URL(await requestLink.getAttribute("href"), origin).href;
  const checkContained = (target = page.locator(".owner-usage")) => target.evaluate(el =>
    document.documentElement.scrollWidth <= innerWidth && [...el.querySelectorAll("button,input,select,a,code,time")].every(node => {
      const box = node.getBoundingClientRect();
      return box.width === 0 || (box.left >= 0 && box.right <= innerWidth);
    }));
  for (const [width, theme, locale, label, listLabel] of [
    [320, "dark", "ru", "Сведения о запросе", "Использование"], [320, "light", "zh-CN", "请求详情", "用量"],
    [1120, "light", "en", "Request details", "Usage"],
  ]) {
    await page.setViewportSize({ width, height: 810 });
    await page.emulateMedia({ colorScheme: theme === "light" ? "dark" : "light" });
    await page.evaluate(([theme, locale]) => {
      localStorage.setItem("relay-hosted-theme", theme);
      localStorage.setItem("relay-hosted-locale", locale);
    }, [theme, locale]);
    await page.goto(detailUrl);
    await expect(dialog.getByRole("heading", { name: label, exact: true })).toBeVisible();
    await expect(net).toBeVisible();
    await expect(technical).not.toHaveAttribute("open");
    await disclosure.click();
    await expect(diagnostics.getByText("upstream_transport_body", { exact: true })).toBeVisible();
    await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
    await expect(page.locator('.relay-sidebar a[href="/admin/usage"]')).toHaveAttribute("aria-current", "location");
    expect(await net.evaluate(el => el.getBoundingClientRect().height <= parseFloat(getComputedStyle(el).lineHeight) + 0.5)).toBe(true);
    expect(await checkContained(dialog)).toBe(true);
    if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
      await page.screenshot({ path: join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE, `owner-request-${width}-${locale}-${theme}.png`), fullPage: true });
    await page.goto(filteredUrl);
    await expect(page.getByRole("heading", { name: listLabel, exact: true })).toBeVisible();
    await expect(page.locator(".request-table .request-details-trigger")).toHaveCount(1);
    const controlHeight = width <= 639 ? 44 : 40;
    const lookupSize = await page.locator(".owner-request-lookup").evaluate(el => {
      const field = el.querySelector("input").getBoundingClientRect(), button = el.querySelector("button").getBoundingClientRect();
      return { field: field.height, button: button.height, top: field.top - button.top };
    });
    expect(lookupSize).toEqual({ field: controlHeight, button: controlHeight, top: 0 });
    expect(await page.locator(".owner-usage-heading-controls").evaluate(el => {
      const buttons = [...el.querySelectorAll("button")].map(button => button.getBoundingClientRect());
      return buttons.every(box => box.height >= 44 && Math.abs(box.top - buttons[0].top) < 1);
    })).toBe(true);
    expect(await checkContained()).toBe(true);
    if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
      await page.screenshot({ path: join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE, `owner-errors-${width}-${locale}-${theme}.png`), fullPage: true });
  }
  await page.getByRole("button", { name: "Reset filters", exact: true }).press("Enter");
  await expect(page).toHaveURL(listUrl);
  await page.goto(detailUrl);
  return async () => {
    try {
      await page.getByRole("button", { name: "Refresh request", exact: true }).click();
      await expect(net).toHaveText("$0.000600");
      await disclosure.click();
      await expect(technical.locator(".request-accounting dd")).toHaveText(["$0.004000", "+$0.003400"]);
      const current = await read(detail);
      expect(current.receipt.credit.amount_micro_usd).toBe("3400");
      expect(current.receipt.total_tokens).toBe("20");
      expect(current.receipt.usage_quality).toBe("final");
      expect(current.diagnostics).toEqual(exact.diagnostics);
      expect(current.timeline.map(e => e.event)).toContain("late_usage");
      expect(current.timeline.map(e => e.event)).toContain("credit_posted");
      expect((await read(base + "requests" + new URL(listUrl).search)).items.find(x => x.request_id === requestId))
        .toMatchObject({ posted_micro_usd: "600", total_tokens: "20" });
    } finally { await context.close(); }
  };
}
