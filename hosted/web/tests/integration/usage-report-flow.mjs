import { expect } from "@playwright/test";
import { readFileSync } from "node:fs";
import messages from "../../src/i18n/messages/en.json" with { type: "json" };
import { readFixture } from "../../../test-support/files.mjs";
import { join } from "node:path";
import { checkOwnerOverview } from "./owner-overview-flow.mjs";
import { checkOwnerUsage } from "./owner-usage-flow.mjs";
import { balanceLink, navigateCustomer } from "./customer-shell.mjs";
import { expectEmptyUsageCharts, openLatestRequestsInterval } from "./usage-chart.mjs";

// Subscribe before the first funded request. No mocked events, explicit
// refresh, or polling of the report API between admission and settlement.
export async function watchFirstUsage(session, origin, role) {
  const context = await session.context().browser().newContext({ storageState: await session.context().storageState() });
  const page = await context.newPage();
  const path = role === "owner" ? "admin" : "app";
  const stream = origin + "/api/hosted/v1/" + (role === "owner" ? "admin/" : "") + "usage/updates";
  const connected = page.waitForResponse(r => r.url() === stream && r.status() === 200);
  await page.goto(`${origin}/${path}/usage`);
  await connected;
  await expect(page.locator(".usage-metrics strong").first()).toHaveText("0");
  const cost = page.locator('.request-table tbody [data-column="cost"]');
  await page.evaluate(() => {
    const times = window.renderedUsage = {};
    const observer = new MutationObserver(() => {
      const value = document.querySelector('.request-table tbody [data-column="cost"]')?.textContent;
      if (value === "Held") times.held ??= Date.now();
      if (value === "$1.20") {
        times.posted ??= Date.now();
        observer.disconnect();
      }
    });
    observer.observe(document.body, { subtree: true, childList: true, characterData: true });
  });
  let cell;
  return {
    async held() {
      await expect(cost).toHaveText("Held", { timeout: 8000 });
      await expect(cost).toHaveAttribute("data-relay-tooltip", /\$2\.00/);
      cell = await cost.elementHandle();
    },
    async posted(id) {
      await expect(cost).toHaveText("$1.20", { timeout: 8000 });
      expect(await cell.evaluate(node => node.isConnected)).toBe(true);
      await expect(page.locator(".request-table .request-details-trigger")).toHaveAttribute("aria-label", new RegExp(`${id}$`));
      await expect(page.locator(".usage-metrics strong").first()).toHaveText("1");
      const times = await page.evaluate(() => window.renderedUsage);
      await context.close();
      return [times.held, times.posted];
    },
  };
}

async function checkOverviewModel(page, overviewUrl, summaryUrl, model) {
  await page.goto(overviewUrl + "&model=fixture-no-requests");
  const menu = page.getByRole("combobox", { name: "Statistics model", exact: true });
  const chart = page.locator(".overview-chart-stack");
  await expect(page.getByRole("button", { name: "Reset filters", exact: true })).toBeVisible();
  await expectEmptyUsageCharts(page);

  const next = summaryUrl + "?" + new URLSearchParams({ model });
  const delayed = Promise.withResolvers();
  await page.route(next, async route => { await delayed.promise; await route.continue(); }, { times: 1 });
  try {
    await menu.press("End");
    await expect(page.getByRole("option", { name: model, exact: true })).toHaveAttribute("data-active", "true");
    await menu.press("Enter");
    await expect(page.getByRole("status").filter({ hasText: "Loading usage…" })).toBeVisible();
    await expect(menu).toBeFocused();
    await expect(chart).toHaveAttribute("aria-hidden", "true");
    await expect(chart.locator(".overview-loading-plot")).toHaveCount(4);
    await expect(chart.locator(".overview-chart-summary")).toHaveCount(0);
    await menu.press("Home");
    await expect(page.getByRole("option", { name: model, exact: true })).toBeVisible();
    await menu.press("Escape");
  } finally { delayed.resolve(); }
  await expect(chart.getByRole("article")).toHaveCount(4);
  await expect(page).toHaveURL(overviewUrl + "&" + new URLSearchParams({ model }));
  await page.goto(overviewUrl);
}

async function checkReceiptRefresh(page, url, diagnostic) {
  const stale = page.getByRole("dialog").getByRole("status").filter({ hasText: "Could not refresh the status. Showing the last data received." });
  const amount = page.getByTestId("request-charge-total");
  const refresh = page.getByRole("button", { name: "Check status", exact: true });
  await page.route(url, route => route.fulfill({
    status: 503, json: { error: { code: "customer_unavailable" } },
  }), { times: 1 });
  await refresh.click();
  await expect(stale).toBeVisible();
  await expect(amount).toContainText("$0.004000");
  await expect(refresh).toBeEnabled();
  await refresh.click();
  await expect(stale).toHaveCount(0);
  await expect(refresh).toBeEnabled();

  await page.route(url, async route => {
    const response = await route.fetch({ maxRedirects: 0 });
    const body = await response.json();
    await route.fulfill({ response, json: { ...body, data: {
      ...body.data, diagnostic: { ...diagnostic, diagnostic_version: 2 },
    } } });
  }, { times: 1 });
  await refresh.click();
  await expect(page.getByRole("heading", { name: "Request incomplete", exact: true })).toBeVisible();
  await expect(page.getByText("No further details are available.", { exact: true })).toBeVisible();
  await expect(amount).toContainText("$0.004000");
  await expect(stale).toHaveCount(0);
}

export async function checkUsageReport({ a, b, owner, origin, api, support, wait, issue, exchange }) {
  const client = a.context().request, foreign = b.context().request;
  const read = async path => {
    const r = await client.get(api + path);
    expect(r.status()).toBe(200);
    expect(r.headers()["cache-control"]).toBe("no-store");
    return (await r.json()).data;
  };
  const csv = async path => {
    const r = await client.get(api + path);
    expect(r.status()).toBe(200);
    expect(r.headers()["content-type"]).toBe("text/csv; charset=utf-8");
    expect(r.headers()["content-disposition"]).toBe('attachment; filename="relay-usage.csv"');
    expect(r.headers()["cache-control"]).toBe("no-store");
    return r.text();
  };
  function csvRows(text) {
    // Fixture identifiers and machine values have no CSV delimiters.
    const [header, ...rows] = text.trimEnd().split("\r\n").map(line => line.split(","));
    return rows.map(row => Object.fromEntries(header.map((column, i) => [column, row[i]])));
  }
  async function refreshReport() {
    const response = a.waitForResponse(r => r.url() === api + "usage/reports" && r.request().method() === "POST"
      && r.request().postDataJSON()?.refresh === true);
    await a.getByRole("button", { name: "Refresh usage", exact: true }).click();
    const r = await response;
    expect(r.status()).toBe(200);
    return (await r.json()).data.report_id;
  }
  const endpoint = "usage/requests", overview = "usage/reports/";
  const wallet = balanceLink(a);
  const spend = a.getByRole("article", { name: "API charges", exact: true }).locator(".overview-chart-summary");
  const chartData = a.getByRole("table", { name: "Chart data" });

  await wait("usage-before-credit");
  const checkOwnerCorrection = await checkOwnerOverview({ owner, customer: a, origin, api });
  const correctedId = readFixture(exchange, "usage-before-credit");
  const checkOwnerRequestCorrection = await checkOwnerUsage({ owner, customer: a, origin, api, requestId: correctedId });
  await a.goto(origin + "/app/overview");
  const old = await refreshReport();
  const snapshot = await read(overview + old);
  expect(snapshot.totals.spend_micro_usd).toBe("1204000");
  await expect(spend).toHaveText("$1.204000");
  await expect(wallet).toHaveAccessibleName("Balance: 8.796000 USD");
  await expect(chartData.getByRole("row")).toHaveCount(25);
  expect(snapshot.from_ms + 86400000).toBe(snapshot.as_of_ms);
  expect(BigInt(snapshot.totals.activity.input_tokens) + BigInt(snapshot.totals.activity.output_tokens))
    .toBe(BigInt(snapshot.totals.total_tokens));
  const denied = await foreign.get(api + overview + old);
  expect(denied.status()).toBe(404);
  expect((await denied.json()).error.code).toBe("report_not_found");
  expect((await foreign.get(api + endpoint + "?report=" + old)).status()).toBe(404);
  expect((await foreign.get(api + overview + old + "/csv")).status()).toBe(404);
  const livePath = endpoint + "?id=" + correctedId;
  const privateReceipt = await foreign.get(api + livePath);
  expect(privateReceipt.status()).toBe(200);
  expect((await privateReceipt.json()).data).toEqual({ items: [], diagnostic: null, next_before: null });
  expect((await client.get(api + endpoint)).status()).toBe(400);
  expect((await client.get(api + overview + old + "/csv?before=foreign")).status()).toBe(400);
  expect((await client.get(api + overview + old + "/csv?execution=unknown")).status()).toBe(400);
  expect((await fetch(api + overview + old)).status).toBe(401);
  expect((await fetch(api + overview + old + "/csv")).status).toBe(401);
  expect((await client.post(api + "usage/reports", { data: { hours: 24 } })).status()).toBe(403);

  const overviewUrl = origin + "/app/overview?" + new URLSearchParams({ hours: "24", report: old });
  await checkOverviewModel(a, overviewUrl, api + overview + old, snapshot.models.at(-1));

  for (const width of [320, 1120]) {
    await a.setViewportSize({ width, height: 780 });
    const refresh = await a.getByRole("button", { name: "Refresh usage", exact: true }).boundingBox();
    const periods = await a.getByRole("group", { name: "Statistics period", exact: true }).boundingBox();
    expect(refresh.x).toBeGreaterThanOrEqual(periods.x + periods.width);
    expect(refresh.y + refresh.height / 2).toBeCloseTo(periods.y + periods.height / 2, 0);
    const contained = await a.locator(".overview-chart-stack").evaluate(el => {
      return document.documentElement.scrollWidth <= innerWidth
        && [...el.querySelectorAll("article")].every(card => card.getBoundingClientRect().right <= innerWidth);
    });
    expect(contained).toBe(true);
    if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
      await a.screenshot({ path: join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE, `overview-${width}.png`), fullPage: true });
  }
  await openLatestRequestsInterval(a);
  await expect(a).toHaveURL(new RegExp("/app/usage\\?.*report=" + old + ".*bucket=23"));
  const bucket = 23;
  const path = endpoint + "?report=" + old + "&bucket=" + bucket;
  const original = await read(path);
  expect(original.totals).toEqual(snapshot.buckets[bucket]);
  expect(original.to_ms).toBe(snapshot.as_of_ms);
  expect(original.from_ms + 3600000).toBe(original.to_ms);
  const pending = original.items.find(row => row.request_id === correctedId);
  expect(pending.credit).toBeNull();
  expect(pending.elapsed_ms).toBeNull();
  expect(pending.generation_tokens_per_second).toBeNull();
  expect(original.diagnostic).toBeUndefined();
  const charged = a.locator(".usage-overview .usage-metric")
    .filter({ has: a.getByText("Charged", { exact: true }) }).locator("strong");
  await expect(charged).toHaveText("$1.204000");
  const exact = new URLSearchParams({ search: correctedId.slice(0, 12).toUpperCase(),
    accounting: pending.accounting, protocol: pending.protocol, transport: "http" });
  const matching = await read(`${path}&limit=8&${exact}`);
  expect(matching.items.map(item => item.request_id)).toEqual([correctedId]);
  expect(matching.totals.requests).toBe(1);
  expect(csvRows(await csv(`${overview}${old}/csv?bucket=${bucket}&${exact}`)).map(row => row.request_id)).toEqual([correctedId]);
  const keyName = snapshot.keys.find(key => key.id === pending.key_id).name;
  const outcomeName = { reserved: "Held", dispatched: "Running", completed: "Completed", incomplete: "Incomplete",
    failed: "Error", uncertain: "Outcome unknown" }[pending.execution];
  const select = async (name, option) => {
    await a.getByRole("combobox", { name, exact: true }).click();
    await a.getByRole("option", { name: option, exact: true }).click();
  };
  await select("Model", pending.model);
  await select("API key", keyName);
  await select("Execution", outcomeName);
  const filter = new URLSearchParams({ bucket: String(bucket), model: pending.model, key_id: pending.key_id, execution: pending.execution });
  const version = overview + old + "/csv?" + filter;
  const pinnedFile = await csv(version);
  const selected = await read(endpoint + "?" + new URLSearchParams({ report: old, ...Object.fromEntries(filter) }));
  const rows = csvRows(pinnedFile);
  expect(rows.map(r => r.request_id)).toEqual(selected.items.map(r => r.request_id));
  expect(rows.every(r => r.execution === pending.execution && r.currency === "USD"
    && r.model === pending.model && r.key_prefix === "rlk_" + pending.key_id.replaceAll("-", "").slice(0, 12))).toBe(true);
  expect(rows.reduce((v, r) => v + BigInt(r.net_charge_micro_usd || "0"), 0n)).toBe(BigInt(selected.totals.spend_micro_usd));
  expect(rows[0].report_from_utc).toBe(new Date(original.from_ms).toISOString());
  expect(rows[0].report_to_utc).toBe(new Date(original.to_ms).toISOString());
  expect(rows.find(r => r.request_id === correctedId).total_tokens).toBe("");
  const selectedUrl = a.url();
  const exportUsage = a.getByRole("button", { name: messages["report.export"], exact: true });
  const downloadCsv = a.getByRole("menuitem", { name: messages["report.downloadCsv"], exact: true });
  await exportUsage.click();
  await expect(downloadCsv).toBeEnabled();
  const [downloaded] = await Promise.all([a.waitForEvent("download"), downloadCsv.click()]);
  expect(downloaded.suggestedFilename()).toBe("relay-usage.csv");
  expect(readFileSync(await downloaded.path(), "utf8")).toBe(pinnedFile);

  for (const [width, colorScheme] of [[320, "dark"], [1120, "light"]]) {
    await a.setViewportSize({ width, height: 780 });
    await a.emulateMedia({ colorScheme });
    await a.reload();
    const compactFilters = a.getByRole("button", { name: "Additional filters", exact: true });
    if (width <= 639) await compactFilters.click();
    await expect(a.getByRole("combobox", { name: "Execution", exact: true })).toHaveText(outcomeName);
    if (width <= 639) await a.keyboard.press("Escape");
    await exportUsage.click();
    await expect(downloadCsv).toBeEnabled();
    await a.keyboard.press("Escape");
    const button = a.getByRole("button", { name: `More details: ${correctedId}`, exact: true });
    const row = a.locator(".request-table tbody tr").filter({ has: button });
    await expect(row.locator("time")).toHaveAttribute("datetime", new Date(pending.started_at_ms).toISOString());
    await expect(row.locator('[data-column="tokens"]')).toContainText("—");
    await expect(row.locator('[data-column="cost"]')).toBeVisible();
    await button.press("Enter");
    const dialog = a.getByRole("dialog", { name: "Request details", exact: true });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("link")).toHaveCount(0);
    await a.keyboard.press("Escape");
    await expect(button).toBeFocused();
    expect(await a.locator(".usage-page").evaluate(el =>
      document.documentElement.scrollWidth <= innerWidth &&
      [...el.querySelectorAll("button, input, .request-table tbody td")].every(control => control.getBoundingClientRect().right <= innerWidth)
    )).toBe(true);
    if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
      await a.screenshot({ path: join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE, `usage-${width}-${colorScheme}.png`), fullPage: true });
  }
  await navigateCustomer(a, "Overview");
  await expect(spend).toHaveText("$1.204000");
  await a.goBack();
  await expect(a).toHaveURL(selectedUrl);
  await expect(a.getByRole("combobox", { name: "API key", exact: true })).toHaveText(keyName);
  await a.getByRole("button", { name: "Additional filters", exact: true }).click();
  await a.getByRole("button", { name: "Reset filters", exact: true }).click();
  await expect(a.getByRole("button", { name: "Additional filters", exact: true })).toBeFocused();
  await expect(charged).toHaveText("$1.204000");
  const unfilteredUrl = a.url();

  await a.getByRole("button", { name: `More details: ${correctedId}`, exact: true }).click();
  const requestDialog = a.getByRole("dialog", { name: "Request details", exact: true });
  const publicConfig = api + "public/config";
  expect(support).toMatch(/^https:\/\//);
  const withoutSupport = async route => {
    const response = await route.fetch({ maxRedirects: 0 });
    const body = await response.json();
    const { support: omitted, ...policy_links } = body.data.policy_links ?? {};
    await route.fulfill({ response, json: { ...body, data: { ...body.data, policy_links } } });
  };
  await a.route(publicConfig, withoutSupport);
  await expect(requestDialog).toBeVisible();
  await expect(requestDialog.getByRole("link")).toHaveCount(0);
  await a.goto(origin + "/app/usage?hours=24&id=" + correctedId);
  await expect(a).toHaveURL(origin + "/app/usage?hours=24&id=" + correctedId);
  const direct = await read(livePath);
  expect(direct.items[0].charge_micro_usd).toBe("4000");
  expect(direct.diagnostic).toEqual({ diagnostic_version: 1, coverage: "partial",
    code: "relay_request_incomplete", summary: "interrupted", next_action: "contact_support" });
  const explanation = a.locator(".receipt-diagnostic");
  await expect(explanation.getByText("The response was interrupted.", { exact: true })).toBeVisible();
  const details = requestDialog.locator(".request-technical-details");
  const supportLink = details.getByRole("link", { name: "Contact support", exact: true });
  await expect(explanation.getByRole("button")).toHaveCount(1);
  await expect(explanation.getByText(direct.diagnostic.code, { exact: true })).toHaveCount(0);
  for (const [width, theme] of [[320, "dark"], [1120, "light"]]) {
    await a.setViewportSize({ width, height: 780 });
    await a.evaluate(theme => localStorage.setItem("relay-hosted-theme", theme), theme);
    await a.reload();
    await expect(a.locator('.hosted-app[data-workspace="customer"]')).toHaveAttribute("data-theme", theme);
    await expect(explanation).toBeVisible();
    await expect(requestDialog).toHaveCSS("background-color", theme === "dark" ? "rgb(27, 27, 27)" : "rgb(255, 254, 250)");
    if (width === 320) {
      await details.locator(":scope > summary").click();
      await expect(details.getByRole("button", { name: "Copy support summary", exact: true })).toBeVisible();
      expect(await requestDialog.locator(".request-id code").evaluate(node =>
        node.getBoundingClientRect().right <= node.closest("dialog").getBoundingClientRect().right)).toBe(true);
    }
    expect(await explanation.evaluate(el =>
      document.documentElement.scrollWidth <= innerWidth && [...el.querySelectorAll("a,button,code")].every(node =>
        node.getBoundingClientRect().right <= innerWidth))).toBe(true);
    if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
      await a.screenshot({ path: join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE, `customer-diagnostic-${width}-${theme}.png`), fullPage: true });
  }
  await a.evaluate(() => Object.defineProperty(navigator, "clipboard", {
    configurable: true, value: { writeText: async text => { window.fixtureSupportSummary = text; } },
  }));
  await details.locator(":scope > summary").click();
  await details.getByRole("button", { name: "Copy support summary", exact: true }).click();
  await expect(supportLink).toHaveCount(0);
  await expect.poll(() => a.evaluate(() => JSON.parse(window.fixtureSupportSummary ?? "null"))).toEqual({
    api_version: 1, diagnostic_version: 1, started_at: new Date(direct.items[0].started_at_ms).toISOString(),
    request_id: correctedId, code: direct.diagnostic.code, coverage: direct.diagnostic.coverage,
    execution: direct.items[0].execution, accounting: direct.items[0].accounting,
  });
  await checkReceiptRefresh(a, api + livePath, direct.diagnostic);
  await a.unroute(publicConfig, withoutSupport);
  await a.reload();
  await details.locator(":scope > summary").click();
  await expect(supportLink).toHaveAttribute("href", support);
  await a.goto(unfilteredUrl);
  await expect(charged).toHaveText("$1.204000");
  issue("usage-pinned");
  await wait("usage-credit-posted");
  await checkOwnerCorrection();
  await checkOwnerRequestCorrection();
  expect(await read(path)).toEqual(original);
  expect(await csv(version)).toBe(pinnedFile);
  await a.reload();
  await expect(charged).toHaveText("$1.204000");
  await navigateCustomer(a, "Overview");
  await expect(spend).toHaveText("$1.204000");
  await expect(wallet).toHaveAccessibleName("Balance: 8.799400 USD");
  const current = await refreshReport();
  expect(current).not.toBe(old);
  await expect(spend).toHaveText("$1.200600");
  const recent = await read(endpoint + "?report=" + current);
  expect(recent.totals.spend_micro_usd).toBe("1200600");
  const corrected = recent.items.find(v => v.request_id === correctedId);
  expect(corrected.charge_micro_usd).toBe("4000");
  expect(corrected.total_tokens).toBe("20");
  expect(corrected.usage_quality).toBe("final");
  expect(corrected.credit.amount_micro_usd).toBe("3400");
  const live = await read(livePath);
  expect(live.diagnostic).toEqual(direct.diagnostic);
  expect(live.items[0].credit.amount_micro_usd).toBe("3400");
  const refreshed = csvRows(await csv(overview + current + "/csv?key_id=" + pending.key_id));
  const credit = refreshed.find(r => r.request_id === correctedId);
  expect(credit.net_charge_micro_usd).toBe("600");
  expect(credit.posted_credit_micro_usd).toBe("3400");
  expect(credit.total_tokens).toBe("20");
  issue("usage-checked", current);
  return { current, corrected };
}
