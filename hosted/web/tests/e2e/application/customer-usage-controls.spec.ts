import { statusSnapshot } from "../../fixtures/modelStatus";
import { expect, test, type Page } from "@playwright/test";
import { hold } from "../support/hold";
import { chooseHostedLocale } from "../support/hostedLocale";
import { showExtraFilters } from "../support/usage-filters";
import { usageStream } from "../support/usage-stream";
import { report, envelope, stamp, receipt, image, correction, held, keyName, type Receipt, setupHostedUsage } from "../support/usage";
import { expectRequestGlyph, openReceiptDetails } from "@shared/test-fixtures/requestReceipt";

async function clickTab(page: Page, tab: "overview" | "usage" | "status" | "keys" | "models" | "profile") {
  if (page.viewportSize()!.width < 640) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await page.locator(`.relay-sidebar a[href^="/app/${tab}"]`).click();
}

async function openTab(page: Page, tab: Parameters<typeof clickTab>[1]) {
  await clickTab(page, tab);
  await expect(page).toHaveURL(url => url.pathname === `/app/${tab}`);
}

test("returning to Usage keeps the populated table during slow revalidation without starting another report", async ({ page }, info) => {
  const { posted } = await setupHostedUsage(page, [receipt, image]);
  await page.goto("/app/usage");
  const rows = page.locator(".request-table tbody tr");
  const metrics = page.locator(".usage-overview");
  await expect(rows).toHaveCount(2);
  await page.evaluate(() => document.fonts.ready);
  const original = await metrics.boundingBox();
  await openTab(page, "overview");
  await expect(page.locator(".overview-chart-stack")).toBeVisible();

  const pending = hold();
  await page.route(url => url.pathname.includes("/api/hosted/v1/usage/"), async route => {
    await pending.wait;
    await route.fallback();
  });
  try {
    const reread = page.waitForRequest(request => new URL(request.url()).pathname.endsWith("/usage/requests"));
    await openTab(page, "usage");
    await reread;
    await page.screenshot({ path: info.outputPath("usage-revisit.png"), animations: "disabled" });
    await expect(rows).toHaveCount(2, { timeout: 1800 });
    expect(await metrics.boundingBox()).toEqual(original);
    await expect(page.locator(".usage-overview .usage-metric strong").first()).toHaveText("2");
  } finally {
    pending.release();
  }
  await expect(page).toHaveURL(url => url.pathname === "/app/usage" && !url.searchParams.has("report"));
  expect(posted).toEqual([{ hours: 24, live: true }]);
});

test("Usage checks for a snapshot again when the server's reuse window has elapsed", async ({ page }) => {
  const { posted } = await setupHostedUsage(page, [receipt], 0);
  await page.goto("/app/usage");
  const rows = page.locator(".request-table tbody tr");
  await expect(rows).toHaveCount(1);
  await openTab(page, "overview");
  await expect(page.locator(".overview-chart-summary").first()).toBeVisible();
  await openTab(page, "usage");
  await expect(rows).toHaveCount(1);
  expect(posted).toEqual(Array(3).fill({ hours: 24, live: true }));
});

test("large usage reports keep charges and pagination visible when CSV is too large", async ({ page }) => {
  const items = Array.from({ length: 8228 }, (_, i) => ({
    ...receipt, request_id: `7ef5cd16-6963-43c5-bf56-${String(i + 1).padStart(12, "0")}`,
  }));
  const { pins, posted } = await setupHostedUsage(page, items);
  await page.route(`**/api/hosted/v1/usage/reports/${report}/csv?*`, route =>
    route.fulfill({ status: 429, json: { error: { code: "report_too_large" } } }));

  await page.goto("/app/overview");
  const cost = page.getByRole("article", { name: "Списано за API", exact: true }).locator(".overview-chart-summary");
  await expect(cost).toHaveText("$32,912000");
  await openTab(page, "usage");

  const charged = page.locator(".usage-metric").filter({ hasText: /^Списано/ }).locator("strong");
  await expect(charged).toHaveText("$32,912000");
  const pager = page.getByRole("navigation", { name: "Страницы использования" });
  await expect(pager.getByRole("status")).toHaveText("1–8 из 8\u00a0228");
  await pager.getByRole("button", { name: "Следующая страница", exact: true }).click();
  await expect(pager.getByRole("status")).toHaveText("9–16 из 8\u00a0228");
  expect(posted).toEqual([{ hours: 24, live: true }]);
  expect(pins).toEqual([report]);
  await page.getByRole("button", { name: "Экспорт использования", exact: true }).click();
  await page.getByRole("menuitem", { name: "Скачать CSV", exact: true }).click();
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("alert")).toContainText("Слишком много запросов для одного CSV.");
  await expect(page.getByRole("dialog").getByRole("button", { name: "Повторить" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(charged).toHaveText("$32,912000");
});

test("first Usage load keeps its summary frame and starts both reads before either response", async ({ page }, info) => {
  await setupHostedUsage(page, [receipt]);
  const pending = hold();
  await page.route(url => url.pathname.endsWith(`/usage/reports/${report}`) || url.pathname.endsWith("/usage/requests"),
    async route => { await pending.wait; await route.fallback(); });
  const options = page.waitForRequest(request => new URL(request.url()).pathname.endsWith(`/usage/reports/${report}`));
  const rows = page.waitForRequest(request => new URL(request.url()).pathname.endsWith("/usage/requests"), { timeout: 4000 });
  const metrics = page.locator(".usage-overview");
  await page.goto("/app/usage");
  try {
    await Promise.all([options, rows]);
    await page.evaluate(() => document.fonts.ready);
    await expect(metrics).toBeVisible();
    await expect(page.getByText("Запросов не найдено", { exact: true })).toHaveCount(0);
    const pendingBox = await metrics.boundingBox();
    const listTop = (await page.locator(".workspace-loading-rows").boundingBox())!.y;
    await page.screenshot({ path: info.outputPath("usage-first-load.png"), animations: "disabled" });
    pending.release();
    await expect(page.locator(".request-table tbody tr")).toHaveCount(1);
    expect(await metrics.boundingBox()).toEqual(pendingBox);
    const loadedTop = (await page.locator(".request-table").boundingBox())!.y;
    expect(Math.abs(loadedTop - listTop)).toBeLessThanOrEqual(1);
  } finally {
    pending.release();
  }
});

test("a pinned link does not create a snapshot, but the refresh button does", async ({ page }) => {
  const { posted } = await setupHostedUsage(page, [receipt]);
  await page.goto(`/app/usage?hours=24&report=${report}`);
  await expect(page.locator(".request-table tbody tr")).toHaveCount(1);
  expect(posted).toEqual([]);
  const refresh = page.locator(".usage-page .report-refresh");
  await refresh.click();
  await expect(page).toHaveURL(url => !url.searchParams.has("report"));
  await expect(page.locator(".request-table tbody tr")).toHaveCount(1);
  expect(posted).toEqual([{ hours: 24, live: true, refresh: true }]);
});

test("live customer Usage shows a hold, settlement and net price on one row during a continuous burst", async ({ page }) => {
  const stream = await usageStream(page, "customer");
  const items: Receipt[] = [];
  const { posted } = await setupHostedUsage(page, items);
  await page.goto("/app/usage");
  await expect(page.locator(".usage-metrics strong").first()).toHaveText("0");
  items.push(held);
  await stream.emit("usage");
  const rows = page.locator(".request-table tbody tr");
  const cost = rows.locator('[data-column="cost"]');
  await expect(cost).toHaveText("Резерв", { timeout: 1800 });
  await expect(cost).toHaveAttribute("data-relay-tooltip", "В резерве: $0,10");
  await cost.focus();
  const row = await rows.elementHandle();
  const width = (await cost.boundingBox())!.width;
  items[0] = { ...held, execution: "completed", accounting: "pending" };
  const timer = await page.evaluate(() => window.setInterval(() =>
    window.usageTestStream.emit("/api/hosted/v1/usage/updates", "usage"), 55));
  try {
    await expect(cost).toHaveText("Расчёт…", { timeout: 1800 });
    expect(posted.length).toBeLessThan(7);
  } finally { await page.evaluate(id => clearInterval(id), timer); }
  items[0] = receipt;
  await stream.emit("usage");
  await expect(cost).toHaveText("$0,004000", { timeout: 1800 });
  await expect(cost).toBeFocused();
  await expect(cost).not.toHaveAttribute("data-relay-tooltip");
  await expect(rows).toHaveCount(1);
  expect(await row!.evaluate(r => r.isConnected)).toBe(true);
  if (page.viewportSize()!.width > 1100) expect((await cost.boundingBox())!.width).toBe(width);
  items[0] = correction;
  await stream.emit("usage");
  await expect(cost).toHaveText("$0,000600", { timeout: 1800 });
  await expect(page.locator(".usage-metrics strong").first()).toHaveText("1");
});

test("live customer Usage preserves rows, retries a failed page and holds a paginated snapshot", async ({ page }) => {
  const items: Receipt[] = Array.from({ length: 9 }, (_, i) => ({
    ...receipt, request_id: `7ef5cd16-6963-43c5-bf56-${String(i + 1).padStart(12, "0")}`,
  }));
  const stream = await usageStream(page, "customer");
  const { posted, pins } = await setupHostedUsage(page, items);
  await page.goto("/app/usage");
  const count = page.locator(".usage-metrics strong").first();
  await expect(count).toHaveText("9");
  const pending = hold();
  await page.route("**/api/hosted/v1/usage/requests?*", async route => {
    await pending.wait;
    await route.fulfill({ status: 503, json: { error: { code: "unavailable" } } });
  }, { times: 1 });
  items.unshift(image);
  try {
    await stream.emit("open");
    await expect.poll(() => posted.length).toBe(2);
    await expect(count).toHaveText("9");
    await expect(page.locator(".request-table tbody tr")).toHaveCount(8);
  } finally { pending.release(); }
  const failure = page.locator(".global-feedback.error");
  await expect(failure).toHaveText("Данные не обновились");
  await expect(page.getByRole("alert")).toHaveCount(0);
  await expect(count).toHaveText("10");
  await expect(failure).toHaveCount(0);
  const pager = page.getByRole("navigation", { name: "Страницы использования" });
  await pager.getByRole("button", { name: "Следующая страница" }).click();
  await expect(pager.getByRole("status")).toHaveText("9–10 из 10");
  expect(pins).toHaveLength(1);
  const reads = posted.length;
  items.unshift(correction);
  await expect.poll(stream.connected).toBe(false);
  await page.waitForTimeout(2200);
  expect(posted).toHaveLength(reads);
  await expect(pager.getByRole("status")).toHaveText("9–10 из 10");
  await pager.getByRole("button", { name: "Предыдущая страница" }).click();
  await stream.emit("open");
  await expect(count).toHaveText("11");
});

for (const view of ["overview", "usage"] as const) {
  test(`live customer ${view} stops when hidden and resynchronizes once on return`, async ({ page }) => {
    const items: Receipt[] = [receipt];
    const stream = await usageStream(page, "customer");
    const { posted } = await setupHostedUsage(page, items);
    const hide = (hidden: boolean) => page.evaluate(value => {
      Object.defineProperty(document, "hidden", { configurable: true, value });
      Object.defineProperty(document, "visibilityState", { configurable: true, value: value ? "hidden" : "visible" });
      document.dispatchEvent(new Event("visibilitychange"));
    }, hidden);
    await page.goto(`/app/${view}`);
    const count = page.locator(view === "usage" ? ".usage-metrics strong" : ".overview-chart.requests .overview-chart-summary").first();
    await expect(count).toHaveText("1");
    await expect.poll(stream.connected).toBe(true);
    await page.clock.install();
    await stream.emit("usage");
    await hide(true);
    await expect.poll(stream.connected).toBe(false);
    items.unshift(image);
    await page.clock.fastForward(125_000);
    expect(posted).toHaveLength(1);
    await hide(false);
    await stream.emit("open");
    await stream.emit("usage");
    await expect(count).toHaveText("2");
    await page.clock.fastForward(125_000);
    expect(posted).toHaveLength(2);
    expect(posted[1]).toMatchObject({ live: true });

    // No pending event, and a busy listener on return: the report itself is still readable.
    await hide(true);
    items.unshift({ ...receipt, request_id: "7ef5cd16-6963-43c5-bf56-000000000003" });
    await hide(false);
    await stream.emit("busy");
    await expect(count).toHaveText("3");
    await page.clock.fastForward(125_000);
    await stream.emit("busy");
    await page.clock.fastForward(125_000);
    expect(posted).toHaveLength(3);
    items.push({ ...receipt, request_id: "7ef5cd16-6963-43c5-bf56-000000000004" });
    await stream.emit("open");
    await expect(count).toHaveText("4");
    expect(posted).toHaveLength(4);
  });
}

test("live customer Overview pins a selected bucket before opening it", async ({ page, context }) => {
  const items: Receipt[] = [receipt];
  const stream = await usageStream(page, "customer");
  const { posted, pins } = await setupHostedUsage(page, items, 120_000, context);
  await page.goto("/app/overview");
  const count = page.locator(".overview-chart.requests .overview-chart-summary");
  await expect(count).toHaveText("1");
  items.unshift(image);
  await stream.emit("open");
  await expect(count).toHaveText("2");
  await page.locator(".overview-chart.requests").getByRole("link").press("Enter");
  await expect(page).toHaveURL(url => url.pathname === "/app/usage" && url.searchParams.get("report") === pins[0]
    && url.searchParams.get("bucket") === "23");
  expect(pins).toHaveLength(1);
  await expect(page.locator(".usage-metrics strong").first()).toHaveText("2");
  await expect.poll(stream.connected).toBe(false);
  const saved = page.url();
  const tab = await context.newPage();
  try {
    await tab.goto(saved);
    await expect(tab.locator(".usage-metrics strong").first()).toHaveText("2");
    expect(posted).toHaveLength(2);
  } finally { await tab.close(); }
});

test("one mouse click opens a customer interval and Back restores the filtered chart", async ({ page }) => {
  const { pins } = await setupHostedUsage(page, [receipt, image]);
  const snapshot = page.waitForResponse(response => response.url().endsWith("/usage/reports") && response.request().method() === "POST");
  await page.goto(`/app/overview?hours=168&model=${receipt.model}`);
  const reportId = (await (await snapshot).json()).data.report_id;
  const wait = page.locator(".performance button.is-e2e-speed");
  await wait.click();
  await expect(wait).toHaveAttribute("aria-pressed", "false");
  const pane = page.locator(".relay-content");
  const plot = page.locator(".requests .overview-chart-canvas");
  await plot.evaluate(node => node.scrollIntoView({ block: "center", behavior: "instant" }));
  const top = await pane.evaluate(node => node.scrollTop);
  await plot.click({ position: { x: Math.floor((await plot.boundingBox())!.width) - 4, y: 40 } });
  await expect(page).toHaveURL(url => url.pathname === "/app/usage" && url.searchParams.get("report") === reportId
    && url.searchParams.get("bucket") === "6" && url.searchParams.get("model") === receipt.model);
  expect(pins).toEqual([reportId]);
  await expect(page.locator(".usage-overview")).toBeVisible();
  await page.goBack();
  await expect(plot).toBeVisible();
  await expect(page.getByRole("button", { name: "7 дней", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("combobox", { name: "Модель статистики" })).toContainText(receipt.model);
  await expect(wait).toHaveAttribute("aria-pressed", "false");
  await expect.poll(() => pane.evaluate(node => node.scrollTop)).toBe(top);
});

test("Overview keeps the controls and chart position while a different period loads", async ({ page }, info) => {
  const older = { ...image, started_at_ms: stamp - 30 * 3600000, started_at_s: stamp / 1000 - 30 * 3600 };
  const { posted } = await setupHostedUsage(page, [receipt, older]);
  await page.goto("/app/overview");
  const stack = page.locator(".overview-chart-stack");
  const requests = stack.locator(".requests .overview-chart-summary");
  await expect(requests).toHaveText("1");
  await page.evaluate(() => document.fonts.ready);
  const controls = page.locator(".overview-period");
  const before = await controls.boundingBox();
  const top = (await stack.boundingBox())!.y;
  const pending = hold();
  await page.route(url => /^\/api\/hosted\/v1\/usage\/reports\/[^/]+$/.test(url.pathname),
    async route => { await pending.wait; await route.fallback(); });
  try {
    const week = controls.getByRole("button", { name: "7 дней", exact: true });
    await week.click();
    await expect(week).toHaveAttribute("aria-pressed", "true");
    await expect(stack).toHaveAttribute("aria-hidden", "true");
    await expect(requests).toHaveCount(0);
    const legend = stack.locator(".overview-loading.tokens .overview-chart-legend i");
    await expect(legend).toHaveCSS("border-top-width", "0px");
    expect((await legend.boundingBox())!.width).toBeGreaterThan(100);
    expect(await controls.boundingBox()).toEqual(before);
    expect((await stack.boundingBox())!.y).toEqual(top);
    await page.screenshot({ path: info.outputPath("overview-period-loading.png"), animations: "disabled" });
  } finally {
    pending.release();
  }
  await expect(requests).toHaveText("2");
  expect(await controls.boundingBox()).toEqual(before);
  expect((await stack.boundingBox())!.y).toEqual(top);
  expect(posted).toEqual([{ hours: 24, live: true }, { hours: 168, live: true }]);
});

function statusData(hours: 24 | 168, models: string[]) {
  return envelope(statusSnapshot(hours, models, stamp));
}

test("opening Status keeps the previous tab until the authorized result is ready", async ({ page }, info) => {
  await setupHostedUsage(page, [receipt]);
  let pending = hold(), reads = 0;
  let models = ["fixture-model"];
  await page.route("**/api/hosted/v1/models/status?hours=24", async route => {
    reads++;
    const json = statusData(24, models);
    await pending.wait;
    await route.fulfill({ json });
  });
  const overview = page.locator(".overview-chart-stack");
  const status = page.locator(".status-page");
  await page.goto("/app/overview");
  await expect(overview.locator(".overview-chart-summary").first()).toBeVisible();
  await expect(page).toHaveURL(url => url.pathname === "/app/overview" && url.searchParams.get("hours") === "24" && !url.searchParams.has("report"));
  expect(reads).toBe(0);

  try {
    await clickTab(page, "status");
    await expect.poll(() => reads).toBe(1);
    await expect(overview).toBeVisible({ timeout: 1500 });
    await expect(status).toBeHidden();
    await expect(page.locator(".workspace-loading-rows:visible")).toHaveCount(0);
    if (info.project.name === "desktop-dark" || info.project.name === "mobile-dark")
      await page.screenshot({ path: info.outputPath("status-waiting.png"), animations: "disabled" });
  } finally {
    pending.release();
  }
  await expect(status.locator(".model-status-name")).toHaveText("fixture-model");
  await expect(page.locator('.relay-sidebar a[href="/app/status"]')).toHaveAttribute("aria-current", "page");
  await expect(overview).toHaveCount(0);
  expect(reads).toBe(1);
  if (info.project.name === "desktop-dark" || info.project.name === "mobile-dark")
    await page.screenshot({ path: info.outputPath("status-ready.png"), animations: "disabled" });

  await page.goBack();
  await expect(overview).toBeVisible();
  models = [];
  pending = hold();
  try {
    await page.goForward();
    await expect.poll(() => reads).toBe(2);
    await expect(overview).toBeVisible({ timeout: 1500 });
    await expect(status).toBeHidden();
    await expect(page.getByText("Моделей пока нет", { exact: true })).toBeHidden();
  } finally {
    pending.release();
  }
  await expect(status.getByText("Моделей пока нет", { exact: true })).toBeVisible();
  await expect(status.locator(".model-status-row")).toHaveCount(0);
  await expect(page).toHaveURL(/\/app\/status$/);
  expect(reads).toBe(2);
});

test("cold cabinet tabs replace the previous page only when their own data is ready", async ({ page }) => {
  await setupHostedUsage(page, [receipt]);
  const stub = (path: string, data: object) => page.route(`**/api/hosted/v1/${path}`, route => route.fulfill({ json: envelope(data) }));
  await page.route("**/api/hosted/v1/models/status?hours=24", route => route.fulfill({ json: statusData(24, ["fixture-model"]) }));
  await stub("keys", { keys: [], next_before: null });
  await stub("models", { items: [{ model: "fixture-model", publisher: null, protocol: "responses", revision: "1",
    rates: { input: "1", cached: "0", output: "2" } }] });
  await stub("payments", { items: [], next_before: null });
  await stub("payments/methods", { items: [] });
  await stub("account/totp", { enabled: false });
  await stub("account/login-methods", { linked: ["google"], recent_login: true, pending: null });
  await stub("account/referrals", { code: report, reward_bps: 500, invited: 0, funded: 0, promo: null, welcome: null,
    earned_micro_usd: "0", pending_micro_usd: "0", available_micro_usd: "0", reserved_micro_usd: "0", offset_due_micro_usd: "0",
    volume_micro_usd: "0", next_threshold_micro_usd: "0", next_release_at_s: null, next_payout_at_s: null,
    can_redeem: true, payout_methods: [], payouts: [] });
  await page.goto("/app/status");
  await expect(page.locator(".model-status-name")).toBeVisible();

  let previous = "status";
  for (const [tab, path, result] of [
    ["overview", `/usage/reports/${report}`, ".overview-chart-summary"],
    ["keys", "/keys", ".own-keys .workspace-empty"],
    ["usage", "/usage/requests", ".request-table tbody tr"],
    ["models", "/models", ".customer-models-page table tbody tr"],
    ["profile", "/payments", ".checkout-history .workspace-empty"],
  ] as const) {
    const pending = hold();
    const matches = (url: URL) => url.pathname === `/api/hosted/v1${path}`;
    await page.route(matches, async route => { await pending.wait; await route.fallback(); }, { times: 1 });
    const read = page.waitForRequest(request => matches(new URL(request.url())));
    try {
      await openTab(page, tab);
      await read;
      await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", previous);
      await expect(page.locator(`.relay-sidebar a[href="/app/${tab}"]`)).toHaveAttribute("aria-busy", "true");
      await expect(page.locator(".relay-page .workspace-load-mark:visible")).toHaveCount(0);
      await expect(page.locator(result).first()).toBeHidden();
    } finally {
      pending.release();
    }
    await expect(page.locator(result).first()).toBeVisible();
    await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", tab);
    await expect(page.locator(`.relay-sidebar a[href="/app/${tab}"]`)).toHaveAttribute("aria-current", "page");
    previous = tab;
  }
});

test("a superseded Status read cannot open its page and an expired session returns to sign-in", async ({ page }) => {
  await setupHostedUsage(page, [receipt]);
  const pending = hold();
  await page.route("**/api/hosted/v1/models/status?hours=24", async route => {
    await pending.wait;
    await route.fulfill({ json: statusData(24, ["late-model"]) });
  }, { times: 1 });
  await page.route("**/api/hosted/v1/keys", route => route.fulfill({ json: envelope({ keys: [], next_before: null }) }));
  await page.goto("/app/overview");
  await expect(page.locator(".overview-chart-summary").first()).toBeVisible();
  const url = "**/api/hosted/v1/models/status?hours=24";
  try {
    const read = page.waitForRequest(url);
    await openTab(page, "status");
    await read;
    await openTab(page, "keys");
    await expect(page.locator(".own-keys .workspace-empty")).toBeVisible();
  } finally {
    pending.release();
  }
  await expect(page.locator(".status-page")).toHaveCount(0);
  await expect(page).toHaveURL(/\/app\/keys$/);

  await page.route(url, route => route.fulfill({ status: 401, json: { error: { code: "unauthorized" } } }));
  await clickTab(page, "status");
  await expect(page).toHaveURL(/\/login$/);
  await expect(page.locator(".relay-shell")).toHaveCount(0);
});

test("Status keeps its frame but hides the old catalog while authorizing the refresh", async ({ page }, info) => {
  await setupHostedUsage(page);
  await page.route("**/api/hosted/v1/models/status?hours=24", route => route.fulfill({ json: statusData(24, ["fixture-model"]) }));
  await page.goto("/app/status");
  const frame = page.locator(".model-status-frame");
  const search = page.getByRole("searchbox", { name: "Поиск моделей" });
  await expect(frame.locator("tbody tr")).toHaveCount(1);
  await page.evaluate(() => document.fonts.ready);
  const before = (await frame.boundingBox())!.y;
  const originalSearch = await search.boundingBox();
  const pending = hold();
  await page.route("**/api/hosted/v1/models/status?hours=24", async route => { await pending.wait; await route.fallback(); });
  try {
    await page.locator(".model-status-controls .report-refresh").click();
    const placeholder = page.locator(".workspace-loading-rows");
    await expect(placeholder).toBeVisible();
    await expect(frame).toHaveCount(0);
    await expect(page.getByText("Модели не найдены", { exact: true })).toHaveCount(0);
    expect((await placeholder.boundingBox())!.y).toEqual(before);
    expect(await search.boundingBox()).toEqual(originalSearch);
    await page.screenshot({ path: info.outputPath("status-recheck.png"), animations: "disabled" });
  } finally {
    pending.release();
  }
  await expect(frame.locator("tbody tr")).toHaveCount(1);

  const week = hold(), path = "**/api/hosted/v1/models/status?hours=168";
  await page.route(path, async route => {
    await week.wait;
    await route.fulfill({ json: statusData(168, ["fixture-week"]) });
  });
  try {
    const read = page.waitForRequest(path);
    await page.getByRole("button", { name: "7 дней", exact: true }).click();
    await read;
    await expect(frame).toHaveCount(0);
    await expect(page.getByText("Моделей пока нет", { exact: true })).toHaveCount(0);
  } finally {
    week.release();
  }
  await expect(frame.locator(".model-status-name")).toHaveText("fixture-week");
  await expect(frame.locator(".model-status-history > span")).toHaveCount(28);
});

test.describe("touch controls", () => {
  test.use({ hasTouch: true, isMobile: true });

  test("customer actions keep their normal styling on tap", async ({ page }, info) => {
    await setupHostedUsage(page, [receipt]);
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.goto("/app/overview");
    const transparent = "rgba(0, 0, 0, 0)";
    const theme = page.locator("[data-theme-toggle]");
    const month = page.getByRole("button", { name: "30 дней", exact: true });
    await expect(theme).toHaveCSS("-webkit-tap-highlight-color", transparent);
    await expect(month).toHaveCSS("-webkit-tap-highlight-color", transparent);
    await month.tap();
    await expect(month).toHaveAttribute("aria-pressed", "true");
    await expect(page).toHaveURL(/hours=720/);
    const { width, height } = page.viewportSize()!;
    await page.screenshot({ path: info.outputPath("hosted-touch-actions.png"),
      clip: { x: 0, y: 0, width, height: Math.min(height, 340) }, animations: "disabled" });

    const shell = page.locator(".hosted-app");
    const previousTheme = await shell.getAttribute("data-theme");
    await theme.tap();
    await expect(shell).toHaveAttribute("data-theme", previousTheme === "dark" ? "light" : "dark");

    if (width < 640) {
      const menu = page.getByRole("button", { name: "Меню", exact: true });
      await expect(menu).toHaveCSS("-webkit-tap-highlight-color", transparent);
      await menu.tap();
    }
    const usage = page.locator(".relay-sidebar").getByRole("link", { name: "Использование", exact: true });
    await expect(usage).toHaveCSS("-webkit-tap-highlight-color", transparent);
    await usage.tap();
    await expect(page).toHaveURL(url => url.pathname === "/app/usage");
    await expect(page.locator('.relay-sidebar a[href="/app/usage"]')).toHaveAttribute("aria-current", "page");
  });
});

test("the live cabinet's shared filters read the selected report on desktop and mobile", async ({ page }, info) => {
  const { posted } = await setupHostedUsage(page);
  await page.goto("/app/usage");
  const surface = page.locator(".usage-page");
  await expect(surface.locator(".usage-overview")).toBeVisible();
  await expect(surface.locator(".usage-metrics .usage-metric-copy span")).toHaveText(["Запросы", "Успешно", "Всего токенов", "Списано"]);
  const search = surface.getByRole("searchbox", { name: "ID запроса", exact: true });
  await expect(search).toBeVisible();
  await expect(surface.locator(".request-table")).toHaveCount(0);
  await expect(surface.getByText("Запросов не найдено", { exact: true })).toBeVisible();
  await expect(surface.getByRole("navigation", { name: "Страницы использования" })).toHaveCount(0);
  await expect(surface.getByText(/\d{2}:\d{2}:\d{2}.* UTC/)).toHaveCount(0);
  const filters = surface.locator(".usage-filter-trigger");
  const mobile = page.viewportSize()!.width <= 639;
  const period = surface.locator(".usage-filters > .option-menu");
  const refresh = surface.locator(".report-refresh");
  const [filterBox, refreshBox, searchBox] = await Promise.all([filters.boundingBox(), refresh.boundingBox(), search.boundingBox()]);
  expect(filterBox!.width).toBe(refreshBox!.width);
  expect(filterBox!.height).toBe(refreshBox!.height);
  if (page.viewportSize()!.width >= 640) expect(filterBox!.y).toBe(refreshBox!.y);
  else expect(filterBox!.y).toBeGreaterThan(refreshBox!.y);
  expect(searchBox!.y).toBe(filterBox!.y);
  expect(searchBox!.height).toBe(filterBox!.height);
  for (const property of ["border-top-color", "border-radius", "background-color"] as const) {
    await expect(filters).toHaveCSS(property, await refresh.evaluate((button, key) => getComputedStyle(button).getPropertyValue(key), property));
  }
  if (mobile) {
    const trigger = period.first().getByRole("combobox");
    expect((await trigger.boundingBox())?.y).toBe(refreshBox!.y);
    await page.evaluate(() => document.fonts.ready);
    expect(await trigger.locator(":scope > span").evaluate(label => label.scrollWidth <= label.clientWidth + 1)).toBe(true);
    await filters.click();
  }
  await surface.getByRole("combobox", { name: "Модель", exact: true }).click();
  const changed = page.waitForResponse(response => {
    const url = new URL(response.url());
    return url.pathname.endsWith("/usage/requests") && url.searchParams.get("model") === "fixture-model";
  });
  await page.getByRole("option", { name: "fixture-model", exact: true }).click();
  expect((await changed).ok()).toBe(true);
  await expect(page).toHaveURL(/model=fixture-model/);
  if (!mobile) await filters.click();
  await surface.locator(".usage-filter-reset").click();
  await expect(page).not.toHaveURL(/model=/);
  await expect(surface.locator(".usage-overview")).toBeVisible();
  expect(posted).toEqual([{ hours: 24, live: true }]);
  expect(await surface.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath("live-usage.png"), animations: "disabled" });
});

test("Hosted opens report rows in the shared dialog without re-reading the pinned report", async ({ page }, info) => {
  const { posted, liveReads, reportReads } = await setupHostedUsage(page, [receipt, image]);
  await page.goto("/app/usage");
  const button = page.getByRole("button", { name: `Подробнее: ${receipt.request_id}`, exact: true });
  const row = page.locator(".request-table tbody tr").filter({ has: button });
  await expect(row.locator("time")).toHaveAttribute("datetime", new Date(receipt.started_at_ms).toISOString());
  const pinned = page.url();
  await button.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе", exact: true });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,004000");
  await expectRequestGlyph(dialog.locator(".request-details-status"), expect, "completed", 16);
  await expect(dialog.getByText(keyName)).toHaveAttribute("data-relay-tooltip", "rlk_a19e516a9a68");
  expect(await dialog.locator(".request-details-subtitle > div").first().evaluate(node => {
    const icon = node.querySelector("svg")!.getBoundingClientRect();
    const label = node.querySelector("dd")!.getBoundingClientRect();
    return icon.right <= label.left && icon.top < label.bottom && label.top < icon.bottom;
  })).toBe(true);
  await expect(dialog.getByText("До начала ответа", { exact: true })).toBeVisible();
  await expect(dialog.locator(".request-details-metrics dd").last()).toContainText("32,0");
  await expect(dialog.locator('a, .receipt-actions')).toHaveCount(0);
  const details = dialog.locator(".request-technical-details > summary");
  await expect(dialog.getByText(receipt.request_id, { exact: true })).toBeHidden();
  await openReceiptDetails(dialog, expect);
  await expect(dialog.getByText(receipt.request_id, { exact: true })).toBeVisible();
  await expect(dialog.getByText("$0,004000", { exact: true })).toHaveCount(1);
  await expect(dialog.locator(".request-technical-body dt")).toHaveText(["ID запроса", "Протокол", "Транспорт"]);
  await expect(dialog).not.toContainText(/Версия тарифа|Резерв при запуске|Основание расчёта/);
  await expect(dialog.locator(".request-token-total")).toHaveText(/12\s034/);
  await expect(dialog.locator("a, details details, .request-accounting, .request-diagnostics")).toHaveCount(0);
  await expect(dialog.getByText("Responses", { exact: true })).toBeVisible();
  await expect(dialog.getByText("HTTP", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Скопировать ID запроса" })).toBeVisible();
  await dialog.screenshot({ path: info.outputPath("hosted-technical.png"), animations: "disabled" });
  await details.click();
  await page.mouse.move(0, 0);
  expect(await dialog.evaluate(node => {
    const rect = node.getBoundingClientRect();
    const body = node.querySelector(".dialog-body")!;
    return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight
      && body.scrollWidth <= body.clientWidth;
  })).toBe(true);
  await dialog.screenshot({ path: info.outputPath("hosted-request.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(button).toBeFocused();
  await expect(page).toHaveURL(pinned);
  expect(liveReads()).toBe(0);
  expect(reportReads()).toBe(1);
  expect(posted).toEqual([{ hours: 24, live: true }]);

  await page.getByRole("button", { name: `Подробнее: ${image.request_id}`, exact: true }).click();
  await expect(dialog.getByRole("region", { name: "Создано изображений" })).toContainText("1");
  await expect(dialog.locator(".request-ledger")).toHaveCount(0);
  await expect(dialog.locator(".request-amount dt")).toHaveText("Списано");
  await expect(dialog.locator(".request-details-metrics dt")).toHaveText(["Время ответа"]);
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();

  await button.click();
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,004000");
  await expect(dialog.getByRole("link")).toHaveCount(0);
  expect(liveReads()).toBe(0);
  await page.goto(`/app/usage?hours=24&id=${receipt.request_id}`);
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,000600");
  expect(liveReads()).toBe(1);
});

test("the image protocol relocalizes without changing the selected report or filter", async ({ page }) => {
  const { posted, reportReads } = await setupHostedUsage(page, [receipt, image]);
  await page.goto("/app/usage");
  const rows = page.locator(".request-table tbody tr");
  await expect(rows).toHaveCount(2);
  await chooseHostedLocale(page, "en");
  await showExtraFilters(page);
  await page.getByRole("combobox", { name: "Protocol", exact: true }).click();
  await page.getByRole("option", { name: "Images", exact: true }).click();
  await expect(page).toHaveURL(/protocol=images/);
  await expect(rows).toHaveCount(1);
  await expect(rows.locator('[data-column="protocol"]')).toHaveText("Images");
  const pinned = page.url();
  const reads = reportReads();

  for (const [locale, protocol, images] of [
    ["ru", "Протокол", "Изображения"], ["zh-CN", "协议", "图像"],
  ] as const) {
    await chooseHostedLocale(page, locale);
    await showExtraFilters(page);
    await expect(page.getByRole("combobox", { name: protocol, exact: true })).toHaveText(images);
    await expect(rows.locator('[data-column="protocol"]')).toHaveText(images);
    await expect(page).toHaveURL(pinned);
  }
  await rows.getByRole("button").press("Enter");
  const dialog = page.getByRole("dialog", { name: "请求详情" });
  await dialog.locator(".request-technical-details > summary").click();
  await expect(dialog.getByText("图像", { exact: true })).toBeVisible();
  expect(reportReads()).toBe(reads);
  expect(posted).toEqual([{ hours: 24, live: true }]);
});

test("the Hosted summary and export follow the whole filtered report while the list is paginated", async ({ page }, info) => {
  const older = { ...receipt, started_at_s: stamp / 1000 - 72000, started_at_ms: stamp - 72000000,
    request_id: "7ef5cd16-6963-43c5-bf56-000000000099" };
  const items = Array.from({ length: 21 }, (_, i) => ({
    ...(i % 2 === 0 ? receipt : correction),
    request_id: `7ef5cd16-6963-43c5-bf56-${String(i + 1).padStart(12, "0")}`,
    ...(i % 2 !== 0 && { protocol: "messages", transport: "websocket" }),
  }));
  const { posted } = await setupHostedUsage(page, [...items, older]);
  await page.route(`**/api/hosted/v1/usage/reports/${report}/csv?*`, route => {
    const params = new URL(route.request().url()).searchParams;
    expect(params.get("protocol")).toBe("messages");
    expect(params.get("transport")).toBe("websocket");
    expect(params.get("accounting")).toBe("settled");
    expect(params.has("before")).toBe(false);
    expect(params.has("limit")).toBe(false);
    return route.fulfill({ contentType: "text/csv", body: "request_id\r\n" + items.filter(item => item.protocol === "messages").map(item => item.request_id).join("\r\n") });
  });
  await page.route(`**/api/hosted/v1/usage/reports/${report}/json?*`, route => {
    const params = new URL(route.request().url()).searchParams;
    expect(Object.fromEntries(params)).toEqual({ protocol: "messages", transport: "websocket", accounting: "settled", today: "true" });
    return route.fulfill({ json: { requests: Array(10).fill({ execution: "incomplete" }) } });
  });
  await page.goto("/app/usage");
  const period = page.getByRole("combobox", { name: "Период, UTC", exact: true });
  await expect(period).toHaveText("Сегодня");
  const values = page.locator(".usage-metrics strong");
  await expect(values.first()).toHaveText("21");
  await expect(values.nth(1)).toHaveText("52,4 %");
  const table = page.locator(".request-table");
  const pager = page.getByRole("navigation", { name: "Страницы использования" });
  await expect(table.locator("tbody tr")).toHaveCount(8);
  await expectRequestGlyph(table.locator('.table-status[data-status="warning"]').first(), expect, "warning", page.viewportSize()!.width >= 1024 ? 20 : 16);
  await expect(page.locator(".usage-page").getByText(/\d{2}:\d{2}:\d{2}.* UTC/)).toHaveCount(0);
  await expect(pager.getByRole("status")).toHaveText("1–8 из 21");
  await pager.getByRole("button", { name: "Следующая страница", exact: true }).click();
  await expect(pager.getByRole("status")).toHaveText("9–16 из 21");
  await expect(table.getByRole("button").first()).toHaveAccessibleName(`Подробнее: ${items[8]!.request_id}`);
  await expect(values.first()).toHaveText("21");
  await pager.getByRole("combobox").click();
  await page.getByRole("option", { name: "16", exact: true }).click();
  await expect(pager.getByRole("status")).toHaveText("1–16 из 21");
  await expect(table.locator("tbody tr")).toHaveCount(16);

  const extra = page.getByRole("button", { name: "Дополнительные фильтры", exact: true });
  await extra.click();
  const panel = page.getByRole("group", { name: "Дополнительные фильтры", exact: true });
  for (const [label, value] of [["Протокол", "Messages"], ["Транспорт", "WebSocket"], ["Расчёт", "Рассчитано"]] as const) {
    await panel.getByRole("combobox", { name: label, exact: true }).click();
    await page.getByRole("option", { name: value, exact: true }).click();
  }
  await page.keyboard.press("Escape");
  await expect(values.first()).toHaveText("10");
  await expect(pager.getByRole("status")).toHaveText("1–10 из 10");
  await expect(table.locator("tbody tr")).toHaveCount(10);
  for (const format of ["json", "csv"] as const) {
    const downloading = page.waitForEvent("download");
    await page.getByRole("button", { name: "Экспорт использования", exact: true }).click();
    await page.getByRole("menuitem", { name: `Скачать ${format.toUpperCase()}`, exact: true }).click();
    expect((await downloading).suggestedFilename()).toBe(`relay-usage.${format}`);
  }

  const search = page.getByRole("searchbox", { name: "ID запроса", exact: true });
  await search.fill(items[3]!.request_id.slice(-6));
  await expect(values.first()).toHaveText("1");
  await expect(table.getByRole("button", { name: `Подробнее: ${items[3]!.request_id}`, exact: true })).toBeVisible();
  await search.fill("nothing-matches");
  await expect(page.getByText("Запросов не найдено", { exact: true })).toBeVisible();
  await expect(pager).toHaveCount(0);
  await expect(values.first()).toHaveText("0");
  await extra.click();
  await page.getByRole("button", { name: "Сбросить фильтры", exact: true }).click();
  await expect(extra).toBeFocused();
  await expect(search).toHaveValue("");
  await expect(values.first()).toHaveText("21");
  await period.click();
  await page.getByRole("option", { name: "Последние 24 часа", exact: true }).click();
  await expect(values.first()).toHaveText("22");
  expect(posted).toEqual([{ hours: 24, live: true }]);
  await page.screenshot({ path: info.outputPath("hosted-usage-filled.png"), animations: "disabled" });
});

for (const notSent of [false, true]) {
  test(`a zero charge only permits a new request with confirmed non-dispatch, not sent=${notSent}`, async ({ page }, info) => {
    await setupHostedUsage(page);
    let reads = 0;
    await page.route(`**/api/hosted/v1/usage/requests?id=${receipt.request_id}`, route => {
      expect(route.request().method()).toBe("GET");
      const open = ++reads === 1;
      const item = { ...correction, credit: null, execution: !open && notSent ? "failed" : "uncertain",
        accounting: open ? "pending" : "released", charge_micro_usd: open ? null : "0",
        basis: open ? null : notSent ? "not_sent" : "policy_waiver", wallet_receipt_id: open ? null : receipt.wallet_receipt_id };
      return route.fulfill({ json: envelope({ items: [item], next_before: null, diagnostic: {
        diagnostic_version: 1, coverage: "partial", next_action: open ? "check_status" : "contact_support",
        code: open ? "relay_outcome_pending" : notSent ? "relay_not_dispatched" : "relay_outcome_unknown",
        summary: !open && notSent ? "not_dispatched" : "interrupted",
      } }) });
    });
    await page.goto(`/app/usage?id=${receipt.request_id}`);
    const dialog = page.getByRole("dialog", { name: "Сведения о запросе" });
    const notice = dialog.locator(".receipt-diagnostic");
    await expect(notice).toContainText("Запрос мог выполниться. Списание уточняется.");
    await expect(notice).not.toContainText(/отправьте запрос снова|можно отправить новый запрос/i);
    await dialog.getByRole("button", { name: "Проверить статус", exact: true }).click();
    if (notSent) {
      await expect(notice).toContainText("Запрос не был отправлен модели.");
      await expect(notice).toContainText("Можно отправить новый запрос.");
      await expect(notice.getByRole("button")).toHaveCount(0);
      await expect(notice).not.toContainText("Исправьте");
      await dialog.screenshot({ path: info.outputPath("not-dispatched.png"), animations: "disabled" });
    } else {
      await expect(notice).toContainText("Запрос мог выполниться. Проверьте результат.");
      await expect(notice).not.toContainText(/не был отправлен|отправьте запрос снова|можно отправить новый запрос/i);
    }
    expect(reads).toBe(2);
  });
}

test("a contradictory diagnostic cannot label a partial result as never sent", async ({ page }, info) => {
  await setupHostedUsage(page);
  await page.route(`**/api/hosted/v1/usage/requests?id=${receipt.request_id}`, route => route.fulfill({
    json: envelope({ items: [correction], next_before: null, diagnostic: { diagnostic_version: 1, coverage: "partial",
      code: "relay_not_dispatched", summary: "not_dispatched", next_action: "contact_support" } }),
  }));
  await page.goto(`/app/usage?id=${receipt.request_id}`);
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе" });
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,000600");
  await expect(dialog.getByRole("heading", { name: "Запрос не завершён", exact: true })).toBeVisible();
  await expect(dialog.locator(".receipt-diagnostic")).not.toContainText("Причина не указана.");
  await expect(dialog.locator(".receipt-diagnostic")).toContainText("Повтор оплачивается отдельно");
  await expect(dialog).not.toContainText(/не был отправлен|relay_not_dispatched/);
  await dialog.screenshot({ path: info.outputPath("hosted-no-cause.png"), animations: "disabled" });
  await dialog.locator(".request-technical-details > summary").press("Enter");
  await expect(dialog.locator(".request-technical-body")).toContainText("Причина не указана.");
  await expect(dialog).not.toContainText(/не был отправлен|relay_not_dispatched/);
});

test("the current receipt preserves accounting and diagnostic data through a failed refresh", async ({ page, colorScheme }, info) => {
  const { liveReads } = await setupHostedUsage(page);
  const theme = colorScheme === "dark" ? "light" : "dark";
  await page.addInitScript(value => localStorage.setItem("relay-hosted-theme", value), theme);
  await page.goto(`/app/usage?id=${receipt.request_id}`);
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе", exact: true });
  const title = dialog.getByRole("heading", { name: "Ответ прервался", exact: true });
  await expect(title).toBeVisible();
  expect((await title.boundingBox())!.y).toBeLessThan((await dialog.locator(".request-amount").boundingBox())!.y);
  await expect(dialog.locator(".receipt-diagnostic .relay-problem-copy > div")).toHaveText("Повтор оплачивается отдельно.");
  await expectRequestGlyph(dialog.locator(".receipt-diagnostic"), expect, "warning", 20);
  await expect(dialog.locator(".receipt-diagnostic button")).toHaveCount(1);
  await expect(dialog.locator(".receipt-actions")).toHaveCount(0);
  await expect(dialog.locator(".request-details-status")).toHaveAccessibleName("Не завершён");
  await expect(dialog.locator(".request-details-model .sr-only")).toContainText("Не завершён");
  await expect(dialog).not.toContainText("Причина не установлена");
  await expect(dialog.locator(".request-ledger")).toHaveCount(0);
  await expect(dialog.locator(".request-amount dt")).toHaveText("Списано");
  await expect(dialog.locator(".request-breakdown")).toBeHidden();
  await expect(dialog).toHaveCSS("background-color", theme === "dark" ? "rgb(27, 27, 27)" : "rgb(255, 254, 250)");
  await expect.poll(() => dialog.evaluate(node => getComputedStyle(node, "::backdrop").backgroundColor))
    .toBe(theme === "dark" ? "rgba(0, 0, 0, 0.6)" : "rgba(21, 45, 36, 0.4)");
  const check = dialog.getByRole("button", { name: "Проверить статус", exact: true });
  await expect(check).toHaveClass(/\bprimary-button\b/);
  const notice = dialog.locator(".receipt-diagnostic");
  expect(await notice.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
    (el.clientWidth < 560 || el.clientHeight <= 60))).toBe(true);
  expect(await notice.locator("button").evaluateAll(buttons => buttons.every(button =>
    button.getBoundingClientRect().height >= 44 && button.scrollWidth <= button.clientWidth + 1))).toBe(true);
  await dialog.screenshot({ path: info.outputPath("hosted-interrupted.png"), animations: "disabled" });
  await page.route(`**/api/hosted/v1/usage/requests?id=${receipt.request_id}`, route => route.fulfill({
    status: 503, json: { error: { code: "unavailable" } },
  }), { times: 1 });
  await check.click();
  const refreshIssue = dialog.getByRole("status").filter({ hasText: "Статус не обновился" });
  await expect(refreshIssue).toBeVisible();
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("$0,000600");
  await check.click();
  await expect(refreshIssue).toHaveCount(0);
  await expect(check).toBeFocused();
  await dialog.locator(".request-technical-details > summary").click();
  const code = dialog.locator(".request-diagnostics code");
  await expect(code).toHaveText("relay_request_incomplete");
  await expect(dialog.locator(".request-diagnostics dt")).toHaveText(["Код ошибки"]);
  await expect(code).toHaveAccessibleDescription("Ответ прервался");
  await expect(dialog.getByText("$0,000600", { exact: true })).toHaveCount(1);
  await expect(dialog.locator(".request-accounting dt")).toHaveText(["Исходное списание", "Возвращено"]);
  await expect(dialog.locator(".request-accounting dd")).toHaveText(["$0,004000", "+$0,003400"]);
  const technical = dialog.locator(".request-technical-body");
  await expect(technical).toContainText("Не повторяйте уже выполненные действия инструментов.");
  await expect(technical).toContainText("Не отправляйте ключ и текст запроса.");
  const copy = technical.getByRole("button", { name: "Скопировать сводку", exact: true });
  await expect(copy).toBeVisible();
  expect(await copy.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().height >= 44)).toBe(true);
  await expect(dialog.locator('a[href^="/app/"]')).toHaveCount(0);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: info.outputPath("hosted-correction.png"), animations: "disabled" });
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", {
    configurable: true, value: { writeText: async (text: string) => { document.body.dataset["copiedSummary"] = text; } },
  }));
  await copy.press("Enter");
  await expect.poll(() => page.evaluate(() => JSON.parse(document.body.dataset["copiedSummary"] ?? "null"))).toEqual({
    api_version: 1, diagnostic_version: 1, started_at: new Date(correction.started_at_ms).toISOString(),
    request_id: receipt.request_id, code: "relay_request_incomplete", coverage: "partial",
    execution: correction.execution, accounting: correction.accounting,
  });
  expect(liveReads()).toBe(2);
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page).toHaveURL(url => url.pathname === "/app/usage" && !url.searchParams.has("report") && !url.searchParams.has("id"));
});
