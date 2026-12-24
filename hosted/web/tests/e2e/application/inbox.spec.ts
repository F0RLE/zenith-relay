import { expect, test } from "@playwright/test";
import { envelope } from "../support/usage";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

const model = "gpt-5.6-luna";
const rates = { input: "0.005000000000", output: "0.030000000000", cached: "0.000500000000" };
const next = { input: "0.016000000000", output: "0.096000000000", cached: "0.001600000000" };
const terms = { ...rates, short: "0.01", long: "0.04" };
const listing = { model, protocol: "responses", publisher: "openai", revision: "1", rates, terms,
  official: { input: "0.200000000000", output: "1.200000000000", source: "https://prices.example.org/text",
    discount_tenths: { input: 975, output: 975 } } };
const change = { action: "price", effective_at_s: Math.floor(Date.now() / 1000) + 86400,
  rates: next, terms: { ...next, short: "0.02", long: "0.04" } };
const notice = { id: "00000000-0000-4000-8000-000000000001", title: "Price", message: "Price update",
  published_at_ms: Date.now(), read: false, model_change: { ...change, model, previous_terms: terms,
    protocol: listing.protocol, applied: false } };

test("scheduled prices share a comparison in the inbox and catalog", async ({ page }, info) => {
  await page.route("**/api/hosted/v1/notifications", route => route.fulfill({ json: envelope({ items: [notice] }) }));
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items: [
    { ...listing, scheduled_change: change }, { ...listing, model: "gpt-6-luna" },
  ] }) }));
  await page.goto("/app/models");
  const row = page.locator(`[data-model-id="${model}"]`);
  await expect(row.locator(".price-clock")).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  await page.locator(".price-table").screenshot({ path: info.outputPath("price-table.png"), animations: "disabled" });
  expect(await row.locator(".price-retail [data-rate]").evaluateAll(cells => cells.every(cell => {
    const range = document.createRange();
    range.selectNodeContents(cell);
    return range.getClientRects().length === 1;
  }))).toBe(true);
  await row.locator(".price-breakdown-trigger").click();
  const panel = page.locator(".price-breakdown-panel:popover-open");
  await expect(panel.locator(".price-change-rate strong")).toHaveCount(5);
  await expect(panel.locator("[data-unchanged] [role=cell]")).toHaveText(["$0,04", "$0,04"]);
  await expect(panel.locator("details, .price-breakdown-rates")).toHaveCount(0);
  const comparison = await panel.locator(".price-change-rate:not([data-unchanged]) [role=cell]").allTextContents();
  const time = await panel.locator(".price-change time").innerText();
  await panel.screenshot({ path: info.outputPath("price-tooltip.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await page.mouse.move(0, 0);
  await page.locator(".notification-button").click();
  const inbox = page.locator(".notification-panel");
  await expect(inbox.locator("h3")).toHaveText("Повышение цены");
  await expect(inbox.locator(".price-change-heading span").first()).toHaveText("USD за 1 млн токенов");
  await expect(inbox.locator(".price-change time")).not.toContainText(/UTC|\d+:\d+:\d+/);
  await expect(inbox.locator(".price-change time")).toHaveText(time);
  await expect(inbox.locator(".price-change-rate")).toHaveCount(4);
  await expect(inbox.locator(".price-change-rate [role=cell]")).toHaveText(comparison);
  expect(await inbox.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await inbox.screenshot({ path: info.outputPath("price-notice.png"), animations: "disabled" });
  await inbox.getByRole("link", { name: "Открыть модель" }).click();
  await expect(page).toHaveURL(`/app/models?model=${model}`);
  await expect(row).toBeFocused();
});

test("scheduled prices show only the selected context at the bottom of the catalog", async ({ page }, info) => {
  const after = 272000;
  const scheduled_change = { ...change, terms: { ...change.terms, bands: [{ after, rates: {
    input: "0.032", output: "0.144", cached: "0.0032", short: "0.04", long: "0.08",
  } }] } };
  const current = { ...rates, bands: [{ after, rates: { input: "0.01", output: "0.045", cached: "0.001" } }] };
  const count = page.viewportSize()!.width <= 700 ? 4 : 9;
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items: [
    ...Array.from({ length: count - 1 }, (_, i) => ({ ...listing, model: `fixture-${i}` })),
    { ...listing, official: undefined, base_reference: listing.official, terms: current, scheduled_change },
  ] }) }));
  await page.goto("/app/models");
  const trigger = page.locator(".price-row").last().locator(".price-breakdown-trigger");
  const panel = page.locator(".price-breakdown-panel:popover-open");
  for (const index of [0, 1]) {
    await page.locator(".pricing-context button").nth(index).click();
    await trigger.click();
    await expect(panel.locator(".price-change-range")).toHaveText(index ? /> 272\s000/ : /≤ 272\s000/);
    await expect(panel.locator(".price-change-rate span[role=cell]")).toHaveText(index
      ? ["$0,01", "$0,045", "$0,001", "—", "—"] : ["$0,005", "$0,03", "$0,0005", "—", "—"]);
    await expect(panel.locator(".price-change-rate strong")).toHaveText(index
      ? ["$0,032", "$0,144", "$0,0032", "$0,04", "$0,08"] : ["$0,016", "$0,096", "$0,0016", "$0,02", "$0,04"]);
    await expect(panel.locator(".price-breakdown-meta dd")).toHaveText("Responses");
    await expect(panel).toBeInViewport({ ratio: 1 });
    expect(await panel.locator(".hosted-tooltip-content").evaluate(el =>
      el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight)).toBe(true);
    if (!index) await panel.screenshot({ path: info.outputPath("scheduled-band.png"), animations: "disabled" });
    await page.keyboard.press("Escape");
  }
  await page.getByRole("combobox", { name: "Единица цены" }).click();
  await page.getByRole("option", { name: "USD / 1 тыс. токенов" }).click();
  await trigger.click();
  const unit = panel.getByRole("columnheader").first();
  await expect(unit).toHaveAccessibleName("USD / 1 тыс. токенов");
  await expect(unit).toBeEmpty();
  await expect(panel.locator(".price-change-rate span[role=cell]").first()).toHaveText("$0,00001");
  await expect(panel.locator(".price-change-rate strong").first()).toHaveText("$0,000032");
});

test("a future threshold is selectable without applying its prices or changing today's savings", async ({ page }) => {
  const scheduled_change = { ...change, rates, terms: { ...terms, bands: [{ after: 128000, rates: { input: "1" } }] } };
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items: [{ ...listing, scheduled_change }] }) }));
  await page.goto("/app/models");
  await page.locator(".pricing-context button").last().click();
  await expect(page.locator(".price-retail .price-pair")).toHaveText("$0,005 / $0,03");
  await expect(page.locator(".price-discount")).toHaveText(/97,5/);
  await page.locator(".price-breakdown-trigger").click();
  await expect(page.locator('.price-change-rate[data-component="input"] [role=cell]')).toHaveText(["$0,005", "$1"]);
  await expect(page.locator(".price-change-rate[data-unchanged]")).toHaveCount(4);
});

test("a price batch reads every notice and deep links to another company's later page", async ({ page }) => {
  const second = { ...notice, id: "00000000-0000-4000-8000-000000000002", model_change: { ...notice.model_change, model: "fixture-end" } };
  let ids: string[] = [];
  await page.route("**/api/hosted/v1/notifications", route => route.fulfill({ json: envelope({
    items: [notice, second].map(n => ({ ...n, read: ids.includes(n.id) })),
  }) }));
  await page.route("**/api/hosted/v1/notifications/read", route => {
    ids = route.request().postDataJSON().ids;
    return route.fulfill({ json: envelope({ applied: true }) });
  });
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items: [
    listing, ...Array.from({ length: 11 }, (_, i) => ({ ...listing, model: `fixture-${i}`, publisher: "anthropic" })),
    { ...listing, model: "fixture-end", publisher: "anthropic" },
  ] }) }));
  await page.goto("/app/keys");
  await page.locator(".notification-button").click();
  await expect(page.locator(".notification-count")).toHaveText("1");
  await page.locator(".notification-batch summary").click();
  await expect(page.locator(".notification-batch .price-change")).toHaveCount(2);
  await page.locator(".notification-mark-read").click();
  await expect(page.locator(".notification-count")).toHaveCount(0);
  expect(ids).toEqual([notice.id, second.id]);
  await page.locator(".notice-link").last().click();
  await expect(page.locator('[data-model-id="fixture-end"]')).toBeFocused();
  await page.getByRole("button", { name: "Предыдущие модели" }).click();
  await expect(page.locator('[data-model-id="fixture-end"]')).toHaveCount(0);
  await page.locator(".notification-button").click();
  await page.locator(".notification-batch summary").click();
  await page.locator(".notice-link").last().click();
  await expect(page.locator('[data-model-id="fixture-end"]')).toBeFocused();
});

test("the catalog waits for server confirmation before changing rates and savings", async ({ page }) => {
  const now = Date.now();
  await page.clock.install({ time: now });
  const effective_at_s = Math.floor(now / 1000) + 10;
  let state: "pending" | "switching" | "applied" = "pending";
  await page.route("**/api/hosted/v1/notifications", route => route.fulfill({ json: envelope({ items: [{
    ...notice, model_change: { ...notice.model_change, effective_at_s, applied: state === "applied" },
  }] }) }));
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items: state === "switching" ? [] : [state === "applied"
    ? { ...listing, rates: next, terms: change.terms, official: { ...listing.official, discount_tenths: { input: 920, output: 920 } } }
    : { ...listing, scheduled_change: { ...change, effective_at_s } }] }) }));
  await page.goto("/app/models");
  await expect(page.locator(".price-clock")).toBeVisible();
  await page.locator(".notification-button").click();
  await expect(page.locator(".notification-panel .price-change")).toContainText("Станет");
  const reread = page.waitForResponse("**/api/hosted/v1/models");
  await page.clock.fastForward(11000);
  await reread;
  await expect(page.locator(".price-discount")).toHaveText(/97,5/);
  state = "switching";
  await expect.poll(async () => {
    await page.clock.fastForward(5100);
    return page.locator(".price-row").count();
  }).toBe(0);
  state = "applied";
  await expect.poll(async () => {
    await page.clock.fastForward(5100);
    return page.locator(".price-row").count();
  }).toBe(1);
  await expect(page.locator(".price-clock")).toHaveCount(0);
  await expect(page.locator(".notification-panel .price-change")).toContainText("Стало");
  await expect(page.locator(".price-discount")).toHaveText(/92/);
  await expect(page.locator(".price-retail .price-pair")).toHaveText("$0,016 / $0,096");
});

test("cancelling a scheduled price removes its clock and comparison on refresh", async ({ page }) => {
  let cancelled = false;
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({
    items: [cancelled ? listing : { ...listing, scheduled_change: change }],
  }) }));
  await page.goto("/app/models");
  const trigger = page.locator(".price-breakdown-trigger");
  await trigger.focus();
  await expect(page.locator(".price-breakdown-panel .price-change")).toBeVisible();
  cancelled = true;
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(page.locator(".price-clock, .price-change")).toHaveCount(0);
  await expect(page.locator(".price-breakdown-panel .price-breakdown-rates dd")).toHaveCount(5);
  await expect(page.locator(".price-discount")).toHaveText(/97,5/);
});

test("the empty inbox stays anchored and fits short viewports", async ({ page }, testInfo) => {
  await page.goto("/app/keys");
  const bell = page.getByRole("button", { name: /^Уведомления(:|$)/ });
  await bell.click();
  const panel = page.getByRole("dialog", { name: "Уведомления", exact: true });
  await expect(panel).toHaveClass("notification-panel");
  await expect(page.locator("dialog.request-dialog")).toHaveCount(0);
  expect(await page.evaluate(() => document.body.style.overflow)).not.toBe("hidden");
  await expect(bell).toHaveAttribute("aria-expanded", "true");
  await expect(bell).toHaveAttribute("aria-controls", "notifications-panel");
  await expect(panel.getByRole("button", { name: "Закрыть уведомления", exact: true })).toBeFocused();
  expect(await panel.evaluate(element => {
    const bounds = element.getBoundingClientRect();
    return bounds.width <= 384 && bounds.height < 160 && bounds.left >= 12 && bounds.top >= 12
      && bounds.right <= innerWidth - 12 && bounds.bottom <= innerHeight - 12
      && element.scrollWidth <= element.clientWidth;
  })).toBe(true);
  await panel.screenshot({ path: testInfo.outputPath("notification-panel-empty.png") });
  await panel.getByRole("button", { name: "Закрыть уведомления", exact: true }).click();
  await expect(panel).toHaveCount(0);
  await expect(bell).toBeFocused();
  await bell.click();
  await bell.click();
  await expect(panel).toHaveCount(0);
  await bell.click();
  await page.setViewportSize({ width: page.viewportSize()!.width, height: 180 });
  await expect.poll(() => panel.evaluate(element => {
    const bounds = element.getBoundingClientRect();
    return bounds.top >= 12 && bounds.bottom <= innerHeight - 12;
  })).toBe(true);
  await expect(panel.getByRole("button", { name: "Закрыть уведомления", exact: true })).toBeInViewport();
  await panel.getByRole("button", { name: "Закрыть уведомления", exact: true }).click();
  await expect(panel).toHaveCount(0);
});

test("outside clicks and Escape dismiss notifications without stealing focus", async ({ page }) => {
  await page.goto("/app/usage");
  const bell = page.getByRole("button", { name: /^Уведомления(:|$)/ });
  const panel = page.getByRole("dialog", { name: "Уведомления", exact: true });
  await bell.click();
  await expect(panel.getByRole("button", { name: "Закрыть уведомления", exact: true })).toBeFocused();
  const period = page.getByRole("combobox", { name: "Период, UTC", exact: true });
  await period.click();
  await expect(panel).toHaveCount(0);
  await expect(period).toBeFocused();
  await page.keyboard.press("Escape");
  await bell.click();
  await expect(panel).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await expect(bell).toBeFocused();
});
