import { expect, test } from "@playwright/test";
import { overviewPalette } from "@shared/test-fixtures/overviewPalette";
import { checkUsageSummary, dateFormats, trackDateFormatting } from "@shared/test-fixtures/usageSummary";
import { expectRequestGlyph, openReceiptDetails } from "@shared/test-fixtures/requestReceipt";
import { defaultOwnerUsage, ownerUsageHref, parseOwnerUsageView } from "@/api/owner/ownerUsage";
import { ownerEconomicsFixture, ownerOverviewFixture, ownerRequestFixture, ownerUsageFixture } from "../../fixtures/ownerReports";
import { hold } from "../support/hold";
import { chooseHostedLocale } from "../support/hostedLocale";
import { envelope } from "../support/usage";
import { usageStream } from "../support/usage-stream";
import { setupOwnerUsage } from "../support/workspace";

const api = "/api/hosted/v1";
const requests = `${api}/admin/usage/requests`;

test.beforeEach(async ({ page, context }) => {
  await context.route(`**${api}/public/config`, route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route(`**${api}/admin/overview`, route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: ["api_key"],
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await setupOwnerUsage(page);
});

test("owner profit keeps subscription entry and resumes a lost acknowledgement", async ({ page }, testInfo) => {
  await usageStream(page, "owner");
  await page.route(`**${api}/admin/overview/usage?hours=24`, route =>
    route.fulfill({ json: envelope(ownerOverviewFixture({ hours: 24 })) }));
  const path = `${api}/admin/overview/economics`;
  const commands: Record<string, unknown>[] = [];
  const sample = ownerEconomicsFixture("2024-02");
  await page.route(url => url.pathname === path, route => {
    const request = route.request();
    if (request.method() === "POST") {
      expect(request.headers()["x-relay-csrf"]).toBe("a".repeat(64));
      commands.push(request.postDataJSON());
      return route.fulfill({ status: commands.length === 1 ? 503 : 204 });
    }
    const month = new URL(request.url()).searchParams.get("month")!;
    const report = ownerEconomicsFixture(month);
    if (commands.length && month === sample.month) {
      report.subscriptions = report.expenses[0]!.amount = "40000000";
      report.subscription_entries = report.expenses[0]!.entries = "2";
      report.accounted_margin = String(BigInt(report.accounted_margin) - 20_000_000n);
    }
    return route.fulfill({ json: envelope(report) });
  });
  await page.goto("/admin/economics");
  await expect(page).toHaveURL(/\/admin\/overview$/);
  await expect(page.locator('a[href="/admin/economics"]')).toHaveCount(0);
  const open = page.getByRole("button", { name: "Учесть подписку" });
  await open.click();
  const workspace = page.getByRole("dialog", { name: "Учесть подписку" });
  await workspace.getByRole("combobox", { name: /Выбрать год/ }).click();
  await page.getByRole("option", { name: "2024", exact: true }).click();
  await workspace.getByLabel("Месяц (UTC)").click();
  await page.getByRole("option", { name: /февраль/i }).click();
  await expect(workspace.locator(".economics-expenses > div").last()).toContainText("20,00");
  await workspace.getByRole("combobox", { name: "Аккаунт" }).click();
  await page.getByRole("option", { name: new RegExp(sample.accounts[0]!.label) }).click();
  await expect(workspace.getByLabel("Оплачено (USD)")).toHaveValue("20");
  expect(await workspace.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await workspace.locator(".economics-editor").scrollIntoViewIfNeeded();
  await page.mouse.move(0, 0);
  await page.screenshot({ path: testInfo.outputPath("economics-expense.png"), animations: "disabled" });
  await workspace.getByRole("button", { name: "Сохранить" }).click();
  await expect(workspace.getByRole("alert")).toContainText("не задвоится");
  await page.reload();
  await expect(workspace.getByLabel("Месяц (UTC)")).toHaveText(/февраль/i);
  await expect(workspace.getByLabel("Оплачено (USD)")).toBeDisabled();
  await workspace.getByRole("button", { name: "Повторить" }).click();
  await expect(workspace).toHaveCount(0);
  expect(commands).toHaveLength(2);
  expect(commands[0]).toEqual({ month: sample.month, amount_micro_usd: "20000000",
    account_id: sample.accounts[0]!.id, operation_id: expect.any(String) });
  expect(commands[1]).toEqual(commands[0]);
  expect(await page.evaluate(() => sessionStorage.getItem("relay:owner:subscription-expense"))).toBeNull();
  await open.click();
  await workspace.getByRole("combobox", { name: /Выбрать год/ }).click();
  await page.getByRole("option", { name: "2024", exact: true }).click();
  await workspace.getByLabel("Месяц (UTC)").click();
  await page.getByRole("option", { name: /февраль/i }).click();
  await expect(workspace.locator(".economics-expenses > div").last()).toContainText("40,00");
  await page.keyboard.press("Escape");
  await expect(open).toBeFocused();
});

test("owner profit shows three switchable lines, signed axes and exact tooltip amounts", async ({ page }, testInfo) => {
  await usageStream(page, "owner");
  await page.route(url => url.pathname === `${api}/admin/overview/usage`, route => {
    const hours = Number(new URL(route.request().url()).searchParams.get("hours")) as 24 | 168;
    const data = ownerOverviewFixture({ hours });
    const sales = [25, 33, 41, 29, 26, 32, 24, 36, 42, 40, 53, 48, 39, 34, 37, 51, 56, 45, 46, 54, 43, 41, 56, 62];
    const costs = [15, 18, 24, 20, 19, 24, 28, 27, 23, 21, 26, 27, 24, 22, 21, 32, 34, 28, 24, 26, 24, 29, 30, 32];
    data.finance = data.buckets.map((_, i) => ({ revenue: String(sales[i]! * 1e6), expense: String(costs[i]! * 1e6) }));
    if (hours === 168) {
      data.finance[0] = { revenue: "-5000001", expense: "0" };
      data.finance[1] = { revenue: "1000000", expense: "3500000" };
      data.finance[2] = null;
      data.finance[3] = { revenue: "1000000", expense: null };
    }
    return route.fulfill({ json: envelope(data) });
  });
  await page.goto("/admin/overview");
  const chart = page.getByRole("article", { name: "Прибыль" });
  const plot = chart.locator(".overview-chart-canvas");
  await expect(chart.locator(".overview-chart-line")).toHaveCount(3);
  await expect(chart.locator(".overview-chart-legend button")).toHaveText(["Выручка", "Расходы", "Маржа"]);
  await expect(chart.locator(".overview-chart-summary")).toHaveText("+$395,00");
  await chart.scrollIntoViewIfNeeded();
  await page.evaluate(() => document.fonts.ready);
  const actions = chart.locator(".overview-chart-heading button");
  await expect(actions).toHaveCount(2);
  expect(await actions.evaluateAll(buttons => new Set(buttons.map(b => b.getBoundingClientRect().top)).size)).toBe(1);
  await page.mouse.move(0, 0);
  await chart.screenshot({ path: testInfo.outputPath("profit.png"), animations: "disabled" });
  await page.screenshot({ path: testInfo.outputPath("overview.png"), fullPage: true, animations: "disabled" });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await plot.focus();
  await plot.press("Home");
  const tooltip = chart.getByRole("tooltip");
  await expect(tooltip.locator("dd")).toHaveText(["$25,00", "$15,00", "40%", "+$10,00"]);
  await plot.press("ArrowRight");
  await expect(tooltip.locator("dd").last()).toHaveText("+$15,00");
  await plot.press("Escape");
  await expect(tooltip).toHaveCount(0);
  const margin = chart.getByRole("button", { name: "Маржа" });
  await margin.click();
  await expect(chart.locator(".overview-chart-line")).toHaveCount(2);
  await expect(chart.locator(".overview-chart-rate-axis")).toHaveCount(0);
  await margin.click();
  await page.getByRole("button", { name: "7 дней", exact: true }).click();
  await expect(chart.locator(".overview-chart-summary")).toHaveText("—");
  await expect(chart).toContainText("Не все расходы подтверждены");
  await expect(chart.locator(".overview-chart-points li")).toHaveCount(7);
  const negative = chart.locator('.overview-chart-dot.is-margin[data-value="-250"]');
  expect(await negative.evaluate(el => parseFloat((el as HTMLElement).style.top))).toBeGreaterThan(50);
  expect(await negative.evaluate(el => parseFloat((el as HTMLElement).style.top))).toBeLessThanOrEqual(100);
  await plot.focus();
  await plot.press("Home");
  await expect(tooltip.locator("dd")).toHaveText(["−$5,000001", "$0,00", "—", "−$5,000001"]);
  await plot.press("ArrowRight");
  await expect(tooltip.locator("dd")).toHaveText(["$1,00", "$3,50", "-250%", "−$2,50"]);
  await plot.press("ArrowRight");
  await expect(tooltip.locator("dd")).toHaveText(["—", "—", "—", "—"]);
  await plot.press("ArrowRight");
  await expect(tooltip.locator("dd")).toHaveText(["$1,00", "—", "—", "—"]);
});

test("owner profit keeps the last confirmed amount on a temporary refresh failure", async ({ page }) => {
  await usageStream(page, "owner");
  const endpoint = `**${api}/admin/overview/usage?hours=24`;
  const data = ownerOverviewFixture({ hours: 24 });
  data.finance.fill(null);
  data.finance[23] = { revenue: "10000000", expense: "3000000" };
  await page.route(endpoint, route => route.fulfill({ json: envelope(data) }));
  await page.goto("/admin/overview");
  const report = page.locator(".owner-overview");
  const total = report.getByRole("article", { name: "Прибыль" }).locator(".overview-chart-summary");
  await expect(total).toHaveText("+$7,00");
  await page.route(endpoint, route => route.fulfill({ status: 503, json: { error: { code: "admin_unavailable" } } }), { times: 1 });
  await report.getByRole("button", { name: "Обновить использование" }).click();
  const failure = page.locator(".global-feedback.error");
  await expect(failure).toHaveText("Данные не обновились");
  await expect(report.getByRole("alert")).toHaveCount(0);
  await expect(total).toHaveText("+$7,00");
  data.finance[23] = { revenue: "10000000", expense: "12000000" };
  await failure.getByRole("button").click();
  await page.getByRole("dialog").getByRole("button", { name: "Повторить" }).click();
  await expect(failure).toHaveCount(0);
  await expect(total).toHaveText("−$2,00");
});

test("owner profit keeps the empty chart, then follows the exact model without shared subscriptions", async ({ page }) => {
  await usageStream(page, "owner");
  const model = ownerOverviewFixture({ hours: 24 }).models[0]!;
  await page.route(url => url.pathname === `${api}/admin/overview/usage`, route => {
    const selected = new URL(route.request().url()).searchParams.get("model");
    const data = ownerOverviewFixture(selected ? { hours: 24, model: selected } : { hours: 24 });
    data.finance.fill(null);
    if (selected === model) data.finance[23] = { revenue: "1200000", expense: "1200000" };
    return route.fulfill({ json: envelope(data) });
  });
  await page.goto("/admin/overview");
  const chart = page.getByRole("article", { name: "Прибыль" });
  await expect(chart.locator(".overview-chart-empty")).toHaveText("Нет измерений");
  await expect(chart.locator(".overview-chart-summary")).toHaveText("—");
  await expect(chart.getByRole("button", { name: "Учесть подписку" })).toBeVisible();
  await page.getByRole("combobox", { name: "Модель статистики" }).click();
  await page.getByRole("option", { name: model, exact: true }).click();
  await expect(chart.locator(".overview-chart-summary")).toHaveText("$0,00");
  await expect(chart.locator(".overview-chart-empty")).toHaveCount(0);
  await expect(chart.getByRole("button", { name: "Учесть подписку" })).toHaveCount(0);
  await expect(chart.getByRole("button", { name: "Расходы" })).toHaveAttribute("data-relay-tooltip", /без общих подписок/);
});

test("owner workspace keeps only primary usage filters and uses server totals", async ({ page }, testInfo) => {
  await page.goto("/admin/usage");
  const summary = page.getByRole("region", { name: "Сводка использования" });
  const count = summary.locator(".usage-metrics > .usage-metric strong").first();
  const toolbar = page.locator(".owner-usage-toolbar");
  const rows = page.locator(".request-table tbody tr");
  await expect(toolbar.getByRole("combobox")).toHaveText(["Все запросы", "Все статусы", "Все модели", "Все источники"]);
  const search = toolbar.getByRole("searchbox", { name: "ID запроса" });
  const submit = toolbar.getByRole("button", { name: "Найти запрос" });
  const reset = toolbar.getByRole("button", { name: "Сбросить фильтры" });
  await expect(toolbar.getByRole("button", { name: "Дополнительные фильтры" })).toHaveCount(0);
  await expect(reset).toHaveCount(0);
  const [searchBox, submitBox, firstSelect] = await Promise.all([
    search.boundingBox(), submit.boundingBox(), toolbar.getByRole("combobox").first().boundingBox(),
  ]);
  expect(searchBox!.height).toBe(firstSelect!.height);
  expect(submitBox).toMatchObject({ y: searchBox!.y, height: searchBox!.height, width: searchBox!.height });
  await expect(rows).toHaveCount(8);
  await expect(count).toHaveText("30");
  await expect(summary.locator(".usage-secondary-metrics strong")).toHaveText([/ток\/с/, /ток\/с/]);
  await checkUsageSummary(summary, expect);

  const period = page.getByRole("combobox", { name: "Период, UTC" });
  await period.click();
  await page.getByRole("option", { name: "Всё время" }).click();
  await expect(page).toHaveURL(/\/admin\/usage\?hours=0$/);
  await expect(count).toHaveText("36");
  await expect(period).toBeFocused();
  await page.evaluate(() => document.fonts.ready);
  await expect(rows.first().locator('[data-column="key"]')).toBeVisible();
  const refresh = page.getByRole("button", { name: "Обновить использование" });
  const download = page.getByRole("button", { name: "Скачать JSON" });
  const tools = page.locator(".hosted-tools");
  const [controlBox, downloadBox, toolsBox] = await Promise.all([refresh.boundingBox(), download.boundingBox(), tools.boundingBox()]);
  expect(downloadBox!.y).toBe(controlBox!.y);
  expect(downloadBox!.height).toBe(controlBox!.height);
  expect(controlBox!.x >= toolsBox!.x + toolsBox!.width || controlBox!.x + controlBox!.width <= toolsBox!.x
    || controlBox!.y >= toolsBox!.y + toolsBox!.height).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("owner-usage.png") });

  const model = (await rows.first().locator('[data-column="model"]').textContent())!.trim();
  const modelFilter = toolbar.getByRole("combobox", { name: "Модель", exact: true });
  await modelFilter.click();
  await page.getByRole("option", { name: model, exact: true }).click();
  await expect(page).toHaveURL(url => url.searchParams.get("model") === model);
  await expect(rows.first().locator('[data-column="model"]')).toHaveText(model);
  await modelFilter.click();
  await page.getByRole("option", { name: "Все модели", exact: true }).click();
  await expect(reset).toHaveCount(0);

  await toolbar.getByRole("combobox", { name: "Источник пула" }).click();
  await page.getByRole("option", { name: "Code account" }).click();
  await expect(page).toHaveURL(/source_id=/);
  await expect(rows.first().locator('[data-column="key"]')).toHaveText("Code account");
  await expect(count).not.toHaveText("36");

  await toolbar.getByRole("combobox", { name: "Выполнение" }).click();
  await page.getByRole("option", { name: "Отправка разрешена" }).click();
  await expect(page).toHaveURL(/execution=dispatched$/);
  await expect(summary.locator(".usage-metrics > .usage-metric strong").last()).toHaveText("—");

  await toolbar.getByRole("combobox", { name: "Проблемы" }).click();
  await page.getByRole("option", { name: "Только проблемные" }).click();
  await expect(page).toHaveURL(url => url.searchParams.get("tab") === "errors");
  const [resetBox, filteredSubmitBox] = await Promise.all([reset.boundingBox(), submit.boundingBox()]);
  expect(resetBox).toMatchObject({ y: filteredSubmitBox!.y, height: searchBox!.height, width: searchBox!.height });
  expect(resetBox!.x - (filteredSubmitBox!.x + filteredSubmitBox!.width)).toBeCloseTo(8);
  await reset.press("Enter");
  await expect(page).toHaveURL(/\/admin\/usage\?hours=0$/);
  await expect(reset).toHaveCount(0);
  await expect(submit).toBeFocused();
  await expect(count).toHaveText("36");

  const requestLink = rows.first().getByRole("link", { name: /^Детали запроса / });
  const requestId = new URL((await requestLink.getAttribute("href"))!, page.url()).pathname.split("/").at(-1)!;
  await search.fill("not-an-id");
  await search.press("Enter");
  await expect(search).toHaveAttribute("aria-invalid", "true");
  await search.fill(requestId.toUpperCase());
  await search.press("Enter");
  await expect(page.getByRole("dialog", { name: "Сведения о запросе" })).toBeVisible();
});

test("owner Usage updates one row in a large history without waiting for the chart interval", async ({ page }) => {
  const stream = await usageStream(page, "owner");
  let state = "held";
  let reads = 0;
  await page.route(url => url.pathname === requests, route => {
    const view = parseOwnerUsageView(new URL(route.request().url()).search)!;
    const payload = ownerUsageFixture(view, view.window);
    const base = payload.items[0]!;
    const open = state === "held";
    const row = { ...base, execution: open ? "dispatched" : "failed", accounting: state,
      hold_micro_usd: "2000000", posted_micro_usd: open ? null : "0", issues: open ? [] : ["execution"],
      elapsed_ms: null, first_token_ms: null, generation_tokens_per_second: null, diagnostic: null, total_tokens: null };
    const items = Array.from({ length: 32 }, (_, n) => n ? { ...row, request_id: crypto.randomUUID() } : row);
    reads++;
    return route.fulfill({ json: envelope({ ...payload, items, next_before: items.at(-1)!.request_id,
      totals: { ...payload.totals, requests: "1000001", unsettled: open ? "32" : "0" } }) });
  });
  await page.goto("/admin/usage?hours=0");
  const row = page.locator(".request-table tbody tr").first();
  const cost = row.locator('[data-column="cost"]');
  await expect(cost).toHaveText("Резерв");
  await expect(cost).toHaveAttribute("data-relay-tooltip", "В резерве: $2,00");
  await stream.emit("open");
  await expect.poll(() => reads).toBe(2);
  state = "released";
  await stream.emit("usage");
  await stream.emit("usage");
  await expect(cost).toHaveText("$0,00", { timeout: 1800 });
  await expect(row.locator(".table-status")).toHaveAttribute("data-status", "failed");
  expect(reads).toBe(3);
});

test("owner Usage refreshes in the background and exports the loaded interval with all filters", async ({ page }) => {
  const stream = await usageStream(page, "owner");
  let reads = 0, commits = 0;
  let latest!: ReturnType<typeof ownerUsageFixture>;
  let blocked: ReturnType<typeof hold> | undefined;
  const path = `${api}/admin/usage/errors`;
  const selection = { ...defaultOwnerUsage, window: { hours: 0 }, errors: true, execution: "failed", category: "transport" } as const;
  const { workspace_id: workspace, key_id: key } = ownerUsageFixture(selection, selection.window).items[0]!;
  await page.route(url => url.pathname === path, async route => {
    const view = parseOwnerUsageView(new URL(route.request().url()).search)!;
    expect(view).toMatchObject({ workspace, key, category: "transport", execution: "failed" });
    latest = ownerUsageFixture({ ...view, errors: true }, view.window);
    if (latest.totals) {
      const row = latest.items[0]!;
      for (let i = 0; i < commits; i++) {
        const id = crypto.randomUUID();
        latest.items.unshift({ ...row, request_id: id, accounting: "pending", total_tokens: null, posted_micro_usd: null,
          diagnostic: { ...row.diagnostic!, request_id: id, correlation_id: id } });
      }
      latest.totals.requests = String(Number(latest.totals.requests) + commits);
      latest.totals.unsettled = String(Number(latest.totals.unsettled) + commits);
      latest.totals.finished = String(Number(latest.totals.finished) + commits);
    }
    reads++;
    await blocked?.wait;
    return route.fulfill({ json: envelope(latest) });
  });
  await page.route(url => url.pathname === `${api}/admin/usage/export`, route => {
    const q = new URL(route.request().url()).searchParams;
    expect(Object.fromEntries(q)).toEqual({
      from_ms: String(latest.from_ms), to_ms: String(latest.to_ms),
      workspace_id: workspace, key_id: key, execution: "failed", category: "transport", issues: "true",
    });
    return route.fulfill({ json: { requests: [] } });
  });
  await page.goto(ownerUsageHref({ ...selection, workspace, key }));
  const count = page.locator(".usage-metrics strong").first();
  const rows = page.locator(".request-table tbody tr");
  await expect(rows.first()).toBeVisible();
  const initial = Number(await count.textContent());
  blocked = hold();
  commits++;
  try {
    await stream.emit("open");
    await expect.poll(() => reads).toBe(2);
    await expect(count).toHaveText(String(initial));
    await expect(rows.first()).toBeVisible();
  } finally { blocked.release(); blocked = undefined; }
  await expect(count).toHaveText(String(initial + 1));
  const save = page.waitForEvent("download");
  await page.getByRole("button", { name: "Скачать JSON" }).click();
  expect((await save).suggestedFilename()).toBe("relay-usage.json");

  await page.goto(ownerUsageHref({ ...defaultOwnerUsage, window: { from: latest.from_ms, to: latest.to_ms }, workspace, key }));
  const reset = page.getByRole("button", { name: "Сбросить фильтры" });
  await expect(rows.first()).toBeVisible();
  await expect(reset).toBeVisible();
  await reset.click();
  await expect(page).toHaveURL(`/admin/usage?from_ms=${latest.from_ms}&to_ms=${latest.to_ms}`);
  await expect(reset).toHaveCount(0);
});

test("owner Overview picks up a change but keeps chart links on an exact interval", async ({ page, colorScheme }) => {
  const stream = await usageStream(page, "owner");
  let added = 0;
  await page.route(url => url.pathname === `${api}/admin/overview/usage`, route => {
    const data = ownerOverviewFixture({ hours: 24 });
    const bucket = data.buckets.find(b => Number(b.requests) > 0)!;
    for (const card of [data.totals, bucket]) {
      card.requests = String(Number(card.requests) + added);
      card.unsettled = String(Number(card.unsettled) + added);
    }
    return route.fulfill({ json: envelope(data) });
  });
  await page.goto("/admin/overview");
  const count = page.locator(".overview-chart.requests .overview-chart-summary");
  await expect(count).toHaveText(/^\d+$/);
  const theme = colorScheme === "dark" ? "dark" : "light";
  await expect(page.locator(".overview-chart-line.is-input")).toHaveCSS("stroke", overviewPalette.input[theme]);
  const initial = Number(await count.textContent());
  added = 1;
  await stream.emit("open");
  await expect(count).toHaveText(String(initial + 1));
  added = 2;
  await stream.emit("usage");
  await expect(count).toHaveText(String(initial + 2));
  await page.locator(".overview-chart.requests").getByRole("link").press("Enter");
  await expect(page).toHaveURL(url => url.pathname === "/admin/usage" && url.searchParams.has("from_ms") && url.searchParams.has("to_ms"));
  await expect.poll(stream.connected).toBe(false);
});
test("owner usage centers requests and aligns totals without losing compact cards", async ({ page }, info) => {
  await page.goto("/admin/usage?hours=0");
  const table = page.locator('.request-table[data-layout="owner"]');
  const rows = table.locator("tbody tr");
  const row = rows.nth(4);
  const summary = page.getByRole("region", { name: "Сводка использования" });
  const width = page.viewportSize()!.width;
  await expect(rows).toHaveCount(8);
  await page.evaluate(() => document.fonts.ready);
  for (const tone of ["completed", "running", "failed"] as const) {
    await expectRequestGlyph(table.locator(`.table-status[data-status="${tone}"]`).first(), expect, tone, width >= 1024 ? 20 : 16);
  }
  await table.screenshot({ path: info.outputPath("request-statuses.png"), animations: "disabled" });
  const fits = (element: Element) => element.scrollWidth <= element.clientWidth + 1;
  expect(await page.locator(".owner-usage").evaluate(fits)).toBe(true);
  expect(await table.locator("..").evaluate(fits)).toBe(true);

  const singleLine = (cell: Element) => {
    const text = document.createRange();
    text.selectNodeContents(cell);
    return text.getClientRects().length === 1 && cell.scrollWidth <= cell.clientWidth + 1;
  };
  if (width >= 1024) {
    await expect(table.locator("thead")).toBeVisible();
    await expect(row.locator('td[data-column="time"]')).toHaveCSS("height", "52px");
    for (const selector of [".usage-metrics strong", ".usage-overview-details :is(dd, strong)"]) {
      expect(await summary.locator(selector).evaluateAll(values =>
        new Set(values.map(value => value.getBoundingClientRect().top)).size)).toBe(1);
    }
    const offsets = await row.evaluate(node => {
      const row = node as HTMLTableRowElement;
      const headers = row.closest("table")!.tHead!.rows[0]!.cells;
      const textBounds = (element: Element) => {
        const text = document.createRange();
        text.selectNodeContents(element);
        return text.getBoundingClientRect();
      };
      const centerX = (rect: DOMRect) => rect.x + rect.width / 2;
      const centerY = (rect: DOMRect) => rect.y + rect.height / 2;
      return Array.from(row.cells, (cell, index) => {
        const content = cell.querySelector(".table-status, .request-details-trigger")?.getBoundingClientRect()
          ?? textBounds(cell.querySelector("code, .request-key-name, time") ?? cell);
        const header = headers[index]!;
        const axis = centerX(header.getBoundingClientRect());
        return { column: cell.dataset.column, x: Math.abs(centerX(content) - axis),
          y: Math.abs(centerY(content) - centerY(cell.getBoundingClientRect())),
          heading: cell.dataset.column === "request" ? 0 : Math.abs(centerX(textBounds(header)) - axis) };
      });
    });
    for (const { column, x, y, heading } of offsets) {
      expect(Math.max(x, y, heading), `center of ${column}`).toBeLessThanOrEqual(1);
    }
    for (const column of ["timing", "speed", "tokens", "cost"]) {
      expect(await row.locator(`[data-column="${column}"]`).evaluate(singleLine), column).toBe(true);
    }
    if (width >= 1165) {
      expect(await row.locator("time > span").evaluateAll(parts =>
        new Set(parts.map(part => part.getBoundingClientRect().top)).size)).toBe(1);
    }
  } else {
    await expect(table.locator("thead")).toBeHidden();
    await expect(row).toHaveCSS("display", "grid");
    await expect(row.locator('td[data-column="key"]')).toBeVisible();
    await expect(row.locator("time")).toBeVisible();
    await expect(row.locator('td[data-column="cost"]')).toHaveText("$0,001251");
    await expect(row.locator('td[data-column="speed"]')).toBeHidden();
  }

  const details = row.getByRole("link", { name: /^Детали запроса / });
  await expect(details).toHaveCSS("width", "44px");
  await details.press("Enter");
  await expect(page.getByRole("dialog", { name: "Сведения о запросе" })).toBeVisible();

  if (width >= 1024) {
    await page.addInitScript(() => localStorage.setItem("relay-hosted-locale", "en"));
    await page.goto("/admin/usage?hours=0");
    const timing = row.locator('[data-column="timing"]');
    await expect(timing).toHaveText("0.60s / 8.40s");
    await page.evaluate(() => document.fonts.ready);
    expect(await timing.evaluate(singleLine)).toBe(true);
  }
});

for (const embedded of [false, true]) {
  test(`one owner request receipt with only request parameters, embedded=${embedded}`, async ({ page, colorScheme }, info) => {
    if (embedded) await page.addInitScript(theme => {
      Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru" } });
    }, colorScheme);
    await page.goto("/admin/usage?hours=0");
    const opener = page.locator(".request-table tbody tr").filter({ has: page.locator('.table-status[data-status="completed"]') })
      .filter({ has: page.locator('[data-column="cost"]').filter({ hasText: "$" }) })
      .first().getByRole("link", { name: /^Детали запроса / });
    await opener.press("Enter");
    const dialog = page.getByRole("dialog", { name: "Сведения о запросе" });
    await expect(page.locator('[data-desktop-pane="true"] .request-receipt')).toHaveCount(embedded ? 1 : 0);
    await expect(dialog.locator(".request-amount")).toBeVisible();
    await expect(dialog).toHaveCSS("box-shadow", "none");
    expect(await dialog.evaluate(node => getComputedStyle(node, "::backdrop").backdropFilter)).toBe("none");
    await expectRequestGlyph(dialog.locator(".request-details-status"), expect, "completed", 16);
    await dialog.screenshot({ path: info.outputPath("owner-summary.png"), animations: "disabled" });
    await openReceiptDetails(dialog, expect);
    const technical = dialog.locator(".request-technical-body");
    await expect(technical.locator("dt")).toHaveText(["ID запроса", "Протокол", "Режим ответа"]);
    await expect(technical.locator("code")).toHaveText(/^[0-9a-f-]{36}$/);
    await expect(dialog.locator("a, details details, .request-accounting, .request-related, .owner-request-timeline, .request-owner-log")).toHaveCount(0);
    await expect(dialog).not.toContainText(/Версия тарифа|поставщик|маржи|Резерв при запуске|ID ключа|ID попытки|Хронология|Основание расчёта/i);
    const charged = await dialog.getByTestId("request-charge-total").innerText();
    await expect(dialog.getByText(charged, { exact: true })).toHaveCount(1);
    await dialog.screenshot({ path: info.outputPath("owner-receipt.png"), animations: "disabled" });
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();
  });
}

test("running and failed owner requests do not invent metrics or duplicate the cause", async ({ page }, info) => {
  await page.goto("/admin/usage?hours=0");
  const open = (status: string) => page.locator(".request-table tbody tr")
    .filter({ has: page.locator(`.table-status[data-status="${status}"]`) }).first().getByRole("link").last().press("Enter");
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе" });
  await open("running");
  await expect(dialog.locator(".request-details-status")).toHaveText("В работе");
  await expectRequestGlyph(dialog.locator(".request-details-status"), expect, "running", 16);
  await expect(dialog.locator('.request-ledger, .request-amount[data-kind="charge"]')).toHaveCount(0);
  await expect(dialog.locator('.request-amount[data-kind="hold"]')).toContainText("В резерве");
  await page.keyboard.press("Escape");
  await open("failed");
  await expect(dialog.locator(".request-notice h3")).toHaveText("Чтение ответа прервалось");
  await expectRequestGlyph(dialog.locator(".request-notice"), expect, "failed", 20);
  await expect(dialog.locator(".request-notice")).not.toContainText("Причина не установлена");
  await expect(dialog.locator(".request-notice p")).toHaveText("Повтор оплачивается отдельно.");
  const copy = dialog.locator(".request-notice .relay-problem-copy");
  expect(await copy.evaluate(el => [...el.querySelectorAll("p")].every(p =>
    getComputedStyle(p).fontSize === getComputedStyle(el).fontSize
      && getComputedStyle(p).lineHeight === getComputedStyle(el).lineHeight))).toBe(true);
  await expect(dialog.locator(".receipt-usage-note")).toHaveText("Данные о токенах неполные");
  await dialog.locator(".request-technical-details > summary").click();
  await expect(dialog.locator(".request-technical-body")).toContainText("Причина не установлена");
  await expect(dialog.getByText("Чтение ответа прервалось", { exact: true })).toHaveCount(1);
  const code = dialog.locator(".request-diagnostics code");
  await expect(code).toHaveAccessibleDescription("Чтение ответа прервалось");
  await expect(code).toHaveText("upstream_transport_body");
  await expect(dialog.locator(".request-technical-body dt")).toHaveText(["ID запроса", "Протокол", "Режим ответа", "Код ошибки", "Этап", "Категория"]);
  await expect(dialog.locator(".request-diagnostics dd")).toHaveText(["upstream_transport_body", "Чтение ответа", "Соединение"]);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: info.outputPath("owner-failure.png"), animations: "disabled" });

  const id = await dialog.locator(".request-id code").innerText();
  const data = ownerRequestFixture(id);
  const refresh = dialog.getByRole("button", { name: "Обновить запрос" });
  const stale = dialog.getByRole("status").filter({ hasText: "Статус не обновился" });
  const total = dialog.getByTestId("request-charge-total");
  const amount = await total.innerText();
  await page.route(`**${requests}/${id}`, route => route.fulfill({
    status: 503, json: { error: { code: "admin_unavailable" } },
  }), { times: 1 });
  await refresh.click();
  await expect(stale).toBeVisible();
  await expect(total).toHaveText(amount);
  await expect(code).toHaveText("upstream_transport_body");
  await expect(code).toHaveAccessibleDescription("Чтение ответа прервалось");

  await page.route(`**${requests}/${id}`, route => route.fulfill({
    json: envelope({ ...data, diagnostics: [{ ...data.diagnostics[0]!, summary_key: "diagnostics.unknown_future_key" }] }),
  }), { times: 1 });
  await refresh.click();
  await expect(stale).toHaveCount(0);
  await expect(code).toHaveAccessibleDescription("Запрос завершился с ошибкой");
  await expect(dialog.locator(".request-technical-body")).toContainText("Причина не установлена");
  await expect(dialog).not.toContainText("unknown_future_key");

  const critical = { ...data.diagnostics[0]!, event_id: "a44ce7d1-0109-478d-bbd4-75441affab98", sequence: "2",
    code: "upstream_status", origin: "provider", severity: "critical", cause_status: "confirmed", summary_key: "diagnostics.upstreamStatus", evidence: { http_status: 503 } };
  await page.route(`**${requests}/${id}`, route => route.fulfill({
    json: envelope({ ...data, diagnostics: [...data.diagnostics, critical] }),
  }));
  await refresh.click();
  await expect(code).toHaveAccessibleDescription("Сервис модели временно недоступен");
  await expect(dialog).not.toContainText("Причина не установлена");
  await expect(dialog.locator(".request-diagnostics dd")).toHaveText(["upstream_status", "HTTP 503", "Чтение ответа", "Соединение", "Поставщик"]);
  await expect(dialog).not.toContainText("upstream_transport_body");
});

test("confirmed non-dispatch is final unless another owner issue needs attention", async ({ page }) => {
  await page.goto("/admin/usage?hours=0");
  await page.locator(".request-table tbody tr").filter({ has: page.locator('.table-status[data-status="failed"]') })
    .first().getByRole("link").last().press("Enter");
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе" });
  await dialog.locator(".request-technical-details > summary").click();
  const id = await dialog.locator(".request-id code").innerText();
  const data = ownerRequestFixture(id);
  let reads = 0;
  await page.route(`**${requests}/${id}`, route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({
      ...data, issues: ++reads === 1 ? ["execution", "usage_evidence"] : ["execution"], attempt: null,
      receipt: { ...data.receipt, execution: "failed", basis: "not_sent", accounting: "released", charge_micro_usd: "0",
        input_tokens: null, output_tokens: null, cached_tokens: null, total_tokens: null, usage_quality: "unknown", cache_write_usage: undefined },
      timeline: data.timeline.filter(item => ["reserved", "hold_closed"].includes(item.event)),
      diagnostics: [{ ...data.diagnostics[0]!, attempt_id: null, stage: "dispatch", code: "dispatch_unavailable",
        summary_key: "diagnostics.dispatchUnavailable", cause_status: "confirmed" }],
    }) });
  });
  const refresh = dialog.getByRole("button", { name: "Обновить запрос" });
  await refresh.click();
  await expect(dialog.locator(".request-notice h3")).toHaveText("Запрос не был отправлен модели.");
  await refresh.click();
  await expect(refresh).toHaveCount(0);
  await expect(dialog.locator(".request-notice p")).toHaveText("Можно отправить новый запрос.");
  await expect(dialog.locator(".request-technical-body")).toContainText("Не удалось подготовить отправку");
  expect(reads).toBe(2);
});

test("changing language translates an open owner request and keeps its place in usage", async ({ page, context }) => {
  await page.goto("/admin/usage?hours=0");
  await page.getByRole("link", { name: /^Детали запроса / }).first().press("Enter");
  const dialog = page.locator(".hosted-request-details");
  await expect(dialog).toHaveAccessibleName("Сведения о запросе");
  const technical = dialog.locator(".request-technical-details");
  await technical.locator(":scope > summary").click();
  const requestUrl = page.url();
  const stamp = dialog.locator(".request-details-subtitle time");
  const other = await context.newPage();
  try {
    await other.goto("/");
    for (const [locale, title, details] of [
      ["en", "Request details", "Technical details"],
      ["ru", "Сведения о запросе", "Технические детали"],
      ["zh-CN", "请求详情", "技术详情"],
    ] as const) {
      await chooseHostedLocale(other, locale);
      await expect(dialog).toHaveAccessibleName(title);
      await expect(technical.locator(":scope > summary")).toHaveText(details);
      await expect(technical).toHaveJSProperty("open", true);
      const expectedTime = await stamp.evaluate((element: HTMLTimeElement, locale) =>
        new Date(element.dateTime).toLocaleString(locale, { timeZone: "UTC", dateStyle: "short", timeStyle: "medium" }), locale);
      await expect(stamp).toHaveText(`${expectedTime} UTC`);
      await expect(page).toHaveURL(requestUrl);
    }
    await page.reload();
    await expect(page.getByRole("heading", { name: "用量", exact: true })).toBeVisible();
    await expect(page).toHaveURL(requestUrl);
  } finally { await other.close(); }
});

test("refreshing the first page only reformats the corrected request", async ({ page }) => {
  await trackDateFormatting(page);
  const view = { ...defaultOwnerUsage, window: { hours: 0 } } as const;
  const report = ownerUsageFixture(view, view.window);
  let reads = 0;
  await page.route(`**${requests}?*`, route => {
    const items = report.items.map((row, index) => index === 0 && reads > 0 ? { ...row, source_name: "Updated source" } : row);
    reads++;
    return route.fulfill({ json: envelope({ ...report, items }) });
  });
  await page.goto("/admin/usage?hours=0");
  const rows = page.locator(".request-table tbody tr");
  await expect(rows).toHaveCount(8);
  await page.getByRole("combobox", { name: "Строк", exact: true }).click();
  await page.getByRole("option", { name: "32", exact: true }).click();
  await expect(rows).toHaveCount(32);
  const initial = await dateFormats(page, "short");
  await page.getByRole("button", { name: "Обновить использование" }).click();
  await expect(rows.first().locator('[data-column="key"]')).toHaveText("Updated source");
  expect(reads).toBe(2);
  expect(await dateFormats(page, "short") - initial).toBe(1);
});

test("owner history keeps a full batch visible until the next cursor arrives", async ({ page }) => {
  const pending = hold();
  const reads: (string | null)[] = [];
  await page.route(`**${requests}?*`, async route => {
    const cursor = new URL(route.request().url()).searchParams.get("before");
    reads.push(cursor);
    if (cursor) await pending.wait;
    await route.fallback();
  });
  await page.goto("/admin/usage?hours=0");
  const rows = page.locator(".request-table tbody tr");
  await expect(rows).toHaveCount(8);
  await page.getByRole("combobox", { name: "Строк", exact: true }).click();
  await page.getByRole("option", { name: "32", exact: true }).click();
  await expect(rows).toHaveCount(32);
  const links = () => rows.locator("a").evaluateAll(elements => elements.map(el => el.getAttribute("href")));
  const first = await links();
  expect(first).toHaveLength(32);
  const pager = page.getByRole("navigation", { name: "Страницы использования" });
  try {
    await pager.getByRole("button", { name: "Следующая страница" }).click();
    await expect.poll(() => reads.length).toBe(2);
    await expect(pager).toHaveAttribute("aria-busy", "true");
    expect(await links()).toEqual(first);
  } finally { pending.release(); }
  await expect(rows).toHaveCount(4);
  expect((await links()).every(href => !first.includes(href))).toBe(true);
  await pager.getByRole("button", { name: "Предыдущая страница" }).click();
  await expect(rows).toHaveCount(32);
  expect(await links()).toEqual(first);
  expect(reads).toEqual([null, expect.any(String)]);
});

test("returning to owner Usage retains the authorized rows while the API responds", async ({ page }) => {
  await page.route(`**${api}/admin/overview/usage?hours=24`, route => route.fulfill({
    json: envelope(ownerOverviewFixture({ hours: 24 })),
  }));
  await page.goto("/admin/usage");
  const rows = page.locator(".request-table tbody tr");
  const summary = page.locator(".usage-overview");
  await expect(rows).toHaveCount(8);
  await page.evaluate(() => document.fonts.ready);
  const before = await summary.boundingBox();
  async function open(path: "overview" | "usage") {
    if (page.viewportSize()!.width < 640) await page.getByRole("button", { name: "Меню", exact: true }).click();
    await page.locator(`.relay-sidebar a[href="/admin/${path}"]`).click();
    await expect(page).toHaveURL(new RegExp(`/admin/${path}$`));
  }
  await open("overview");
  await expect(page.locator(".overview-chart-summary").first()).toBeVisible();
  const pending = hold();
  await page.route(`**${requests}?*`, async route => { await pending.wait; await route.fallback(); });
  try {
    const revalidation = page.waitForRequest(request => new URL(request.url()).pathname === requests);
    await open("usage");
    await revalidation;
    await expect(rows).toHaveCount(8, { timeout: 1800 });
    expect(await summary.boundingBox()).toEqual(before);
  } finally {
    pending.release();
  }
});

test("an unavailable usage API can be retried without showing fabricated data", async ({ page }) => {
  await page.route(`**${requests}?**`, route => route.fulfill({ status: 503, json: { error: { code: "unavailable" } } }), { times: 1 });
  await page.goto("/admin/usage?hours=720");
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(page.locator(".usage-overview, .request-table")).toHaveCount(0);
  await page.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(page.locator(".usage-metrics > .usage-metric strong").first()).toHaveText("36");
  await expect(page.locator(".request-table tbody tr")).toHaveCount(8);
});
