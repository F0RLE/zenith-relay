import { expect, test } from "@playwright/test";
import { publicStatusSnapshot } from "../../fixtures/modelStatus";
import { hold } from "../support/hold";

const at = Date.UTC(2026, 11, 8, 10);
const envelope = (data: object) => ({ data, meta: { api_version: "1", request_id: "8c11f396-11e2-46ec-aab4-ec6f900dd598" } });
function snapshot(hours: 24 | 168) {
  return publicStatusSnapshot(hours, [
    { model: "atlas-2-pro", publisher: "openai", state: "unavailable", observed_until_ms: at,
      observation: (i, n) => i >= n - 2 ? "unavailable" : i === n - 3 ? "degraded" : "operational" },
    { model: "atlas-2-mini", publisher: "openai", state: "unknown", observed_until_ms: null,
      observation: (i, n) => i >= n - 5 ? "unknown" : "operational" },
    { model: "orbit-3-preview", publisher: "google", state: "paused", observed_until_ms: null },
    { model: "orbit-2-flash", publisher: "google", state: "unavailable", observed_until_ms: null,
      observation: () => "operational" },
    { model: "pulse-4", publisher: "anthropic", state: "degraded", observed_until_ms: at,
      observation: (i, n) => i >= n - 3 || i === 11 ? "degraded" : "operational" },
    { model: "pulse-3", publisher: "anthropic", state: "operational", observed_until_ms: at },
  ], at);
}

test.beforeEach(async ({ page }) => {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false, model_status: true,
  }) }));
  await page.route("**/api/hosted/v1/account", route => route.fulfill({ status: 401, json: { error: { code: "unauthorized" } } }));
  await page.route("**/api/hosted/v1/public/models", route => route.fulfill({ json: envelope({ items: [], has_more: false }) }));
  for (const hours of [24, 168] as const) {
    await page.route(`**/api/hosted/v1/public/status?hours=${hours}`, route => route.fulfill({ json: envelope(snapshot(hours)) }));
  }
});

test("the public status linked from the landing shows current conditions and only monitoring history", async ({ page }, info) => {
  const privateReads: string[] = [];
  page.on("request", request => {
    if (request.url().includes("/v1/models")) privateReads.push(request.url());
  });
  await page.context().addCookies([{ url: "http://127.0.0.1:1442", name: "private_fixture", value: "test" }]);
  await page.goto("/");
  const incoming = page.waitForRequest("**/api/hosted/v1/public/status?hours=24");
  await page.getByRole("contentinfo").getByRole("link", { name: "Статус", exact: true }).click();
  await expect(page).toHaveURL(/\/status$/);
  expect(await (await incoming).headerValue("cookie")).toBeNull();
  const table = page.getByRole("table", { name: "Статус моделей" });
  const rows = table.locator("tbody tr");
  const company = page.getByRole("combobox", { name: "Компания моделей" });
  const colors = () => rows.locator(".model-status-condition").evaluateAll(nodes => nodes.map(node => getComputedStyle(node).color));
  await expect(company).toHaveText("OpenAI");
  await expect(rows).toHaveCount(2);
  await expect(table.locator("thead th")).toHaveCount(4);
  await expect(page.locator(".relay-sidebar, .report-refresh")).toHaveCount(0);
  await expect(rows.nth(0)).toContainText("Недоступна");
  await expect(rows.nth(0).locator("time")).toHaveAttribute("datetime", new Date(at).toISOString());
  await expect(rows.nth(1)).toContainText("Нет данных");
  await expect(rows.locator("time")).toHaveCount(1);
  const openAI = await colors();
  expect(openAI[0]).not.toBe(await rows.first().locator(".model-status-name").evaluate(node => getComputedStyle(node).color));
  await page.evaluate(() => document.fonts.ready);
  expect(await rows.evaluateAll(nodes => nodes.every(node => node.scrollWidth <= node.clientWidth + 1))).toBe(true);
  if (await rows.first().locator(".model-status-cell-label").first().isVisible()) {
    const tops = await rows.first().locator(".model-status-cell-label + span").evaluateAll(
      values => values.map(value => value.getBoundingClientRect().top),
    );
    expect(tops).toHaveLength(2);
    expect(Math.abs(tops[0]! - tops[1]!)).toBeLessThan(1);
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath("public-model-status.png"), animations: "disabled", fullPage: true });
  const coverage = page.getByRole("button", { name: "Охват мониторинга", exact: true });
  await coverage.click();
  await expect(page.getByRole("tooltip")).toContainText("Доля времени");
  await coverage.press("Escape");

  const history = rows.first().locator(".model-status-history");
  await history.focus();
  await history.press("End");
  const tooltip = page.locator(".model-status-tooltip");
  await expect(tooltip).toContainText("Недоступна");
  await expect(tooltip).toContainText("UTC");
  await expect(tooltip.locator("dt")).toHaveText(["Доступность"]);
  await history.press("Home");
  await expect(tooltip).toContainText("Работает");
  const box = (await tooltip.boundingBox())!;
  expect(box.x >= 7 && box.x + box.width <= page.viewportSize()!.width - 7).toBe(true);
  await history.press("Escape");
  await expect(tooltip).toHaveCount(0);
  await company.click();
  await expect(page.getByRole("listbox", { name: "Компания моделей" }).getByRole("option"))
    .toHaveText(["OpenAI", "Google", "Anthropic"]);
  await page.getByRole("option", { name: "Google", exact: true }).click();
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0)).toContainText("На паузе");
  await expect(rows.nth(1)).toContainText("Недоступна");
  await expect(rows.locator("time")).toHaveCount(0);
  expect((await colors())[1]).toBe(openAI[0]);
  await expect(rows.nth(1).locator('.model-status-history > [data-state="operational"]')).toHaveCount(48);
  await expect(rows.nth(0).locator('.model-status-history > [data-state="unknown"]')).toHaveCount(48);
  await company.click();
  await page.getByRole("option", { name: "Anthropic", exact: true }).click();
  await expect(rows.nth(0)).toContainText("Перебои");
  await expect(rows.nth(1)).toContainText("Работает");
  await expect(rows.locator("time")).toHaveCount(2);
  expect(new Set([...openAI, ...await colors()]).size).toBe(4);
  await page.getByRole("button", { name: "7 дней" }).click();
  await expect(history.locator(":scope > span")).toHaveCount(28);
  await expect(company).toHaveText("Anthropic");
  const search = page.getByRole("searchbox", { name: "Поиск моделей" });
  const total = page.locator(".model-status-summary dd").first();
  await expect(total).toHaveText("2");
  await search.fill("pulse-3");
  await expect(rows).toHaveCount(1);
  await expect(total).toHaveText("2");
  await company.click();
  await page.getByRole("option", { name: "OpenAI", exact: true }).click();
  await expect(search).toHaveValue("");
  await expect(rows.locator(".model-status-name")).toHaveText(["atlas-2-pro", "atlas-2-mini"]);
  await expect(total).toHaveText("2");
  await expect(history.locator(":scope > span")).toHaveCount(28);
  expect(privateReads).toEqual([]);
});

test("public period changes keep the displayed status intact until the new window is ready", async ({ page }) => {
  await page.goto("/status");
  const status = page.locator(".status-page");
  const company = status.getByRole("combobox", { name: "Компания моделей" });
  await company.click();
  await page.getByRole("option", { name: "Anthropic" }).click();
  const search = status.getByRole("searchbox", { name: "Поиск моделей" });
  await search.fill("pulse-4");
  await expect(status.locator(".model-status-name")).toHaveText(["pulse-4"]);
  await page.evaluate(() => document.fonts.ready);

  const frame = () => status.evaluate(root => ({
    period: root.getAttribute("data-period"),
    active: root.querySelector('[aria-pressed="true"]')?.textContent,
    summary: root.querySelector(".model-status-summary")?.textContent,
    company: root.querySelector(".model-company-trigger")?.textContent,
    axis: root.querySelector(".model-status-axis")?.textContent,
    cells: root.querySelectorAll(".model-status-history > span").length,
    height: root.getBoundingClientRect().height,
  }));
  for (const [hours, name, cells] of [[168, "7 дней", 28], [24, "24 часа", 48]] as const) {
    const before = await frame();
    const pending = hold();
    const url = `**/api/hosted/v1/public/status?hours=${hours}`;
    await page.route(url, async route => { await pending.wait; await route.fallback(); }, { times: 1 });
    const next = status.getByRole("button", { name, exact: true });
    try {
      const read = page.waitForRequest(url);
      await next.click();
      await read;
      await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
      expect(await frame()).toEqual(before);
      await expect(status.locator(".workspace-load-mark, .workspace-loading-rows")).toHaveCount(0);
      await expect(next).toHaveAttribute("aria-busy", "true");
    } finally { pending.release(); }
    await expect(next).toHaveAttribute("aria-pressed", "true");
    await expect(next).not.toHaveAttribute("aria-busy", "true");
    await expect(status.locator(".model-status-history > span")).toHaveCount(cells);
    await expect(status.locator(".model-status-axis").first()).toContainText(`${name} назад`);
    await expect(company).toHaveText("Anthropic");
    await expect(search).toHaveValue("pulse-4");
    await expect(status.locator(".model-status-name")).toHaveText(["pulse-4"]);
  }
});

test("selecting the displayed period cancels a pending switch; a failed switch can retry its own period", async ({ page }) => {
  const weekUrl = "**/api/hosted/v1/public/status?hours=168";
  const pending = hold();
  await page.route(weekUrl, async route => { await pending.wait; await route.fallback(); }, { times: 1 });
  await page.goto("/status");
  const cells = page.locator(".model-status-history").first().locator(":scope > span");
  const day = page.getByRole("button", { name: "24 часа", exact: true });
  const week = page.getByRole("button", { name: "7 дней", exact: true });
  await expect(cells).toHaveCount(48);
  const cancelled = page.waitForEvent("requestfailed", request => request.url().endsWith("/public/status?hours=168"));
  try {
    const read = page.waitForRequest(weekUrl);
    await week.click();
    await read;
    await day.click();
    await expect(week).not.toHaveAttribute("aria-busy", "true");
  } finally { pending.release(); }
  await cancelled;
  await expect(day).toHaveAttribute("aria-pressed", "true");
  await expect(cells).toHaveCount(48);

  await page.route(weekUrl, route => route.fulfill({ status: 503, json: { error: { code: "unavailable" } } }), { times: 1 });
  await week.click();
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(cells).toHaveCount(0);
  await page.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(week).toHaveAttribute("aria-pressed", "true");
  await expect(cells).toHaveCount(28);
});

test("visible guest page refreshes the selected period in place", async ({ page }) => {
  await page.clock.install();
  const url = "**/api/hosted/v1/public/status?hours=168";
  const longId = `model-${"n".repeat(120)}`;
  await page.goto("/status");
  await expect(page.locator(".model-status-row")).toHaveCount(2);
  await page.getByRole("button", { name: "7 дней" }).click();
  await expect(page.locator(".model-status-history").first().locator(":scope > span")).toHaveCount(28);
  const search = page.getByRole("searchbox", { name: "Поиск моделей" });
  await search.fill("atlas");
  await expect(page.locator(".model-status-row")).toHaveCount(2);
  const next = snapshot(168);
  next.items[0]!.model = longId;
  await page.route(url, route => route.fulfill({ json: envelope(next) }), { times: 1 });
  await page.clock.fastForward(60_000);
  await expect(page.locator(".model-status-row")).toHaveCount(1);
  await expect(search).toHaveValue("atlas");
  await search.clear();
  await expect(page.locator(".model-status-name").first()).toHaveText(longId);
  expect(await page.locator(".model-status-name").first().evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("public failures never redirect to sign-in or turn into empty/healthy results", async ({ page }) => {
  const url = "**/api/hosted/v1/public/status?hours=24";
  await page.route(url, route => route.fulfill({ json: envelope(publicStatusSnapshot(24, [])) }), { times: 1 });
  await page.route(url, route => route.fulfill({ status: 401, json: { error: { code: "unavailable" } } }), { times: 1 });
  await page.goto("/status");
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(page.locator(".model-status-row")).toHaveCount(0);
  await page.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(page.getByText("Моделей пока нет", { exact: true })).toBeVisible();
  await expect(page).toHaveURL(/\/status$/);
});
