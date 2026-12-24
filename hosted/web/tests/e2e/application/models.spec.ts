import { expect, test, type Page } from "@playwright/test";
import { checkPriceContext } from "@shared/test-fixtures/priceContext";
import { publicPrices } from "../support/landing";
import { activeDetails, activeFormats, catalog, checkPricePages, fits, modelRow, pricedModels } from "../support/models";
import { envelope, setupHostedUsage } from "../support/usage";

const model = "fixture-vision";

async function checkRangePosition(page: Page, section = catalog(page)) {
  const control = section.locator(".pricing-context :is(.catalog-choice-buttons, .catalog-choice-trigger)");
  await expect(control).toBeVisible();
  await expect(section.getByRole("combobox", { name: "Единица цены" })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  // The landing can scroll to #pricing between separate boundingBox calls.
  const { box, table, unit, company } = await control.evaluate(node => {
    const sheet = node.closest(".pricing-sheet")!;
    const bounds = (element: Element) => {
      const { left, right, top, bottom } = element.getBoundingClientRect();
      return { left, right, top, bottom };
    };
    return {
      box: bounds(node), table: bounds(sheet.querySelector(".price-table-layout")!),
      unit: bounds(sheet.querySelector(".pricing-unit")!),
      company: bounds(sheet.querySelector(".model-company-trigger, .pricing-company")!),
    };
  });
  expect(Math.abs(company.left - table.left)).toBeLessThan(1);
  expect(company.right).toBeLessThan(unit.left);
  expect(Math.abs(unit.right - table.right)).toBeLessThan(1);
  expect(unit.left >= box.right || unit.bottom < box.top).toBe(true);
  expect(Math.abs((box.left + box.right - table.left - table.right) / 2)).toBeLessThan(1);
  expect(box.bottom).toBeLessThan(table.top);
  await expect(section.locator(".pricing-controls").getByText("Контекст", { exact: true })).toHaveCount(0);
}

test.beforeEach(async ({ page }) => {
  await setupHostedUsage(page);
  const listing = { publisher: null, rates: { input: "1", cached: "0", output: "2" }, revision: "1", protocol: "responses" };
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items: [
    { ...listing, model, formats: { input: ["text", "image", "pdf"], output: ["text"] },
      relay_http_features: ["images", "function_tools", "reasoning", "unknown"] },
    { ...listing, model: "fixture-unknown" },
  ] }) }));
});

test("open pricing follows tariff changes and withdrawals on the landing and in the cabinet", async ({ page }) => {
  await page.clock.install();
  for (const guest of [true, false]) {
    const url = guest ? "**/api/hosted/v1/public/models" : "**/api/hosted/v1/models";
    let revision = 1;
    await page.route(url, route => {
      const item = { model: revision > 2 ? "fixture-replacement" : model, publisher: "openai", revision: String(revision),
        rates: { input: `${revision}.000000000000`, output: "7.000000000000" } };
      return route.fulfill({ json: guest ? publicPrices([{ ...item, effective_at_s: 1_750_000_000, official: null }])
        : envelope({ items: [{ ...item, protocol: "responses", rates: { ...item.rates, cached: "0" } }] }) });
    });
    await page.goto(guest ? "/#pricing" : "/app/models");
    const section = guest ? page.locator("#pricing") : catalog(page);
    const row = section.locator(`.price-row[data-model-id="${model}"]`);
    await expect(row.locator(".price-retail .price-pair")).toHaveText("$1,00 / $7,00");
    revision++;
    await page.clock.fastForward(60_000);
    await expect(row.locator(".price-retail .price-pair")).toHaveText("$2,00 / $7,00");
    revision++;
    await page.evaluate(() => window.dispatchEvent(new Event("online")));
    await expect(section.locator('.price-row[data-model-id="fixture-replacement"]')).toBeVisible();
    await expect(row).toHaveCount(0);
  }
});

test("the customer catalog pages through one company at a time without an all-companies option", async ({ page }) => {
  const items = pricedModels.map(item => {
    const rates = { ...item.rates, cached: "0" };
    const terms = item.model === "fixture-12" ? { ...rates, bands: [{ after: 1234567, rates: { input: "1" } }] } : undefined;
    return { ...item, protocol: "responses", rates, terms };
  });
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items }) }));
  await page.goto("/app/models");
  const section = catalog(page);
  const company = section.getByRole("combobox", { name: "Компания моделей" });
  await expect(company).toHaveText("OpenAI");
  await expect(modelRow(page, "fixture-2")).toHaveCount(0);
  await expect(modelRow(page, "fixture-12")).toHaveCount(0);
  await expect(section.locator(".pricing-context button")).toHaveText(["≤ 1 234 567", "> 1 234 567"]);
  await checkRangePosition(page);
  await checkPricePages(page, section);
  await fits(page);
});

test("customer comparisons show the larger discount once and keep verified prices and copy", async ({ page }, info) => {
  const official = {
    input: "8.000000000000", output: "40.000000000000", source: "https://prices.example.org/text",
    discount_tenths: { input: 975, output: 975 },
  };
  const listing = {
    protocol: "responses", publisher: "openai", revision: "1", formats: { input: ["text"], output: ["text"] },
    rates: { input: "0.2", cached: "0.01", output: "1" },
  };
  const items = [
    { ...listing, model: "fixture-astra", official, formats: { input: ["text", "image"], output: ["text"] },
      relay_http_features: ["images", "function_tools", "tool_choice", "reasoning", "function_tools"] },
    { ...listing, model: "fixture-sol", rates: { ...listing.rates, output: "2" },
      official: { ...official, discount_tenths: { input: 975, output: 950 } } },
    { ...listing, model: "fixture-luna", rates: { ...listing.rates, output: "40" },
      official: { ...official, discount_tenths: { input: 975, output: null } } },
    { ...listing, model: "fixture-new" },
  ];
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items }) }));
  await page.goto("/app/models");
  const table = catalog(page).getByRole("table");
  await expect(table.getByRole("columnheader")).toHaveText(["Модель", "Официальная цена", "Цена Relay", "Скидка"]);
  await expect(table.getByRole("columnheader", { name: "Скидка" })).toHaveAccessibleDescription("Максимальная скидка на вход или выход");
  const row = modelRow(page, "fixture-astra");
  await expect(row.getByRole("link")).toHaveAttribute("href", official.source);
  await expect(row.locator(".price-official s")).toHaveText(["$8,00", "$40,00"]);
  await expect(row.locator(".price-retail .price-pair")).toHaveText("$0,20 / $1,00");
  await expect(row.locator(".price-discount")).toHaveText([/^-97,5\s?%$/]);
  await expect(row.locator(".copy-icon-button")).toBeVisible();
  await expect(modelRow(page, "fixture-sol").locator(".price-discount")).toHaveText([/^-97,5\s?%$/]);
  await expect(modelRow(page, "fixture-luna").locator(".price-discount")).toHaveText([/^-97,5\s?%$/]);
  await expect(modelRow(page, "fixture-luna").locator("s")).toHaveText(["$8,00"]);
  await expect(modelRow(page, "fixture-luna").locator(".price-official .price-pair")).toHaveText("$8,00 / $40,00");
  await expect(modelRow(page, "fixture-new").locator(".price-discount")).toHaveCount(0);
  await fits(page);
  await catalog(page).locator(".pricing-sheet").screenshot({ path: info.outputPath("customer-official.png"), animations: "disabled" });

  await row.locator(".price-model-hint-trigger").hover();
  const hint = activeFormats(page);
  await expect(hint.locator("dt")).toHaveText(["Вход", "Выход"]);
  await expect(hint.getByRole("img", { name: "Изображения" })).toBeVisible();
  await expect(hint.getByRole("listitem")).toHaveCount(0);
  await expect(hint).toBeInViewport({ ratio: 1 });
  await fits(page);
  await page.screenshot({ path: info.outputPath("account-model-formats.png"), animations: "disabled" });
  await modelRow(page, "fixture-sol").locator(".price-model-hint-trigger").hover();
  await expect(hint.locator("dt")).toHaveText(["Вход", "Выход"]);
  await expect(hint.getByRole("img", { name: "Изображения" })).toHaveCount(0);
  await expect(hint.getByRole("listitem")).toHaveCount(0);
});

test("customer and landing use the same catalog base savings without fetching another model list", async ({ page }, info) => {
  const base = {
    publisher: "openai", revision: "1", effective_at_s: 1_780_000_000,
    rates: { input: "0.200000000000", output: "1.000000000000" },
    base_reference: {
      input: "8.000000000000", output: "40.000000000000", source: null,
      discount_tenths: { input: 975, output: 975 },
    },
  };
  const offers = [
    { ...base, model: "demo-6.2-astra" },
    { ...base, model: "demo-6-astra", rates: { input: "0.250000000000", output: "1.250000000000" },
      base_reference: { ...base.base_reference, input: "10.000000000000", output: "50.000000000000" } },
    { ...base, model: "demo-6.1-sol", rates: { input: "0.050000000000", output: "0.250000000000" },
      base_reference: { ...base.base_reference, input: "2.000000000000", output: "10.000000000000" } },
    { ...base, model: "demo-6-luna", rates: { input: "0.002500000000", output: "0.012500000000" },
      base_reference: { ...base.base_reference, input: "0.100000000000", output: "0.500000000000" } },
  ];
  const calls: string[] = [];
  await page.route("**/api/hosted/v1/models", route => {
    calls.push("customer");
    return route.fulfill({ json: envelope({ items: offers.map(offer => {
      const rates = { ...offer.rates, cached: "0.01" };
      return { ...offer, protocol: "responses", rates, formats: { input: ["text"], output: ["text"] },
        terms: { ...rates, short: "0.25", long: "0.5", bands: [{ after: 128000, rates: { input: "0.4" } }] } };
    }) }) });
  });
  await page.route("**/api/hosted/v1/public/models", route => {
    calls.push("guest");
    return route.fulfill({ json: publicPrices(offers.map(offer => ({ ...offer, official: null, base_only: true }))) });
  });
  for (const guest of [false, true]) {
    await page.goto(guest ? "/#pricing" : "/app/models");
    const table = (guest ? page.locator("#pricing") : catalog(page)).getByRole("table");
    await expect(table.getByRole("columnheader")).toHaveText(["Модель", "Цена по каталогу", "Цена Relay", "Скидка на базовые ставки"]);
    const row = table.locator(".price-row").first();
    await expect(row.locator(".price-official .price-pair")).toHaveText("$8,00 / $40,00");
    await expect(row.getByRole("link")).toHaveCount(0);
    await expect(row.locator(".price-discount")).toHaveText(/-97,5\s?%$/);
    expect(calls).toEqual(guest ? ["customer", "guest"] : ["customer"]);
    if (guest) {
      await expect(page.locator("#pricing .pricing-context")).toHaveCount(0);
      await expect(page.locator("#pricing .pricing-unit")).toHaveText("1 млн");
      await page.locator("#pricing .pricing-unit").click();
      await page.getByRole("option", { name: "USD / 1 тыс. токенов" }).click();
      await expect(table).toHaveAccessibleDescription("Базовые ставки · USD за 1 тыс. токенов · вход / выход");
      await expect(row.locator(".price-retail .price-pair")).toHaveText("$0,0002 / $0,001");
      continue;
    }
    await checkRangePosition(page);
    await fits(page);
    const badge = await row.locator(".price-discount").boundingBox();
    const id = await row.getByRole("rowheader").boundingBox();
    expect(badge!.x).toBeGreaterThanOrEqual(id!.x + id!.width);
    expect(await table.locator(".price-pair [data-rate], .price-row code").evaluateAll(nodes => nodes
      .filter(node => {
        const range = document.createRange();
        range.selectNodeContents(node);
        const rects = Array.from(range.getClientRects());
        return rects.some(rect => rect.top >= rects[0]!.bottom);
      }).map(node => node.textContent))).toEqual([]);
    await catalog(page).locator(".pricing-sheet").screenshot({ path: info.outputPath("customer-catalog.png"), animations: "disabled" });
    await row.locator(".price-breakdown-trigger").hover();
    const details = activeDetails(page);
    await expect(details.locator(".price-breakdown-rates dt")).toHaveText(["Вход", "Выход", "Чтение кэша", "Запись 30 мин", "Запись 12 ч"]);
    await expect(details.locator("button, [role=combobox]")).toHaveCount(0);
    await expect(details.locator('[data-component="input"] strong')).toHaveText("$0,2");
    await page.mouse.move(0, 0);
    await expect(details).toHaveCount(0);
    await expect(row.locator(".price-retail .price-pair")).toHaveText("$0,20 / $1,00");
    const ranges = catalog(page).getByRole("group", { name: "Входные токены" });
    await checkPriceContext(ranges, async long => {
      await expect(row.locator(".price-retail .price-pair")).toHaveText(long ? "$0,40 / $1,00" : "$0,20 / $1,00");
      await expect(row.locator(".price-discount")).toHaveCount(long ? 0 : 1);
      await expect(row.locator(".price-official")).toHaveCount(long ? 0 : 1);
      await fits(page);
      if (long) {
        await row.locator(".price-breakdown-trigger").click();
        await expect(details.locator('[data-component="input"] strong')).toHaveText("$0,4");
        await expect(details.locator('[data-component="cacheRead"] strong')).toHaveText("$0,01");
        await page.keyboard.press("Escape");
      }
    }, expect);
    expect(calls).toEqual(["customer"]);
  }
});

test("landing controls keep the group, context and price unit in sync with each quote", async ({ page }, info) => {
  const after = 272000;
  const base = { revision: "1", effective_at_s: 1_780_000_000, publisher: "openai", official: null,
    rates: { input: "0.200000000000", output: "1.000000000000" } };
  const pair = { input: "0.400000000000", output: "1.500000000000" };
  const ranged = { ...base, base_only: true, protocol: "responses",
    terms: { ...base.rates, cached: "0.02", short: "0.25", long: "0.5",
      bands: [{ after, rates: { ...pair, cached: "0.04", short: "0" } }] },
    base_reference: { input: "8.000000000000", output: "40.000000000000", source: null, discount_tenths: { input: 975, output: 975 } },
    bands: [{ after, rates: pair }],
  };
  const items = [
    { ...ranged, model: "demo-6.3-astra", band_references: [{ after, reference: {
      input: "10.000000000000", output: "50.000000000000", source: null, discount_tenths: { input: 960, output: 970 },
    } }] },
    { ...ranged, model: "demo-6.2-astra" },
    { ...base, model: "demo-6-sol" },
    { ...base, model: "demo-light", publisher: "anthropic", protocol: "messages",
      terms: { ...base.rates, cached: "0", short: "0.37" } },
  ];
  const reads: string[] = [];
  await page.route("**/api/hosted/v1/**/models", route => {
    reads.push(new URL(route.request().url()).pathname);
    return route.fulfill({ json: publicPrices(items) });
  });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/#pricing");
  const section = page.locator("#pricing");
  const company = section.getByRole("combobox", { name: "Компания моделей" });
  const unit = section.getByRole("combobox", { name: "Единица цены" });
  const long = section.getByRole("button", { name: /^> 272\s000$/ });
  const rows = section.locator(".price-row");
  await expect(company).toHaveText("OpenAI");
  await expect(rows).toHaveCount(3);
  await expect(unit).toHaveText("1 млн");
  await checkRangePosition(page, section);
  await expect(section.locator('a[href="/app/models"]')).toHaveCount(0);
  await expect(rows.first().locator(".price-retail .price-pair")).toHaveText("$0,20 / $1,00");
  await section.locator(".pricing-block").screenshot({ path: info.outputPath("landing-controls.png"), animations: "disabled" });
  const details = activeDetails(page);
  await rows.first().locator(".price-breakdown-trigger").hover();
  await expect(details.locator("dt")).toHaveText(["Вход", "Выход", "Чтение кэша", "Запись 30 мин", "Запись 12 ч"]);
  await expect(details.locator("dd")).toHaveText(["$0,2", "$1", "$0,02", "$0,25", "$0,5"]);
  await expect(details).not.toContainText("токенов");
  await expect(details).toBeInViewport({ ratio: 1 });
  await details.screenshot({ path: info.outputPath("landing-cache.png"), animations: "disabled" });
  await page.mouse.move(0, 0);
  await expect(details).toHaveCount(0);
  await long.click();
  await expect(rows.first().locator(".price-official .price-pair")).toHaveText("$10,00 / $50,00");
  await expect(rows.first().locator(".price-discount")).toHaveText(/^-97\s?%$/);
  await expect(rows.nth(1).locator(".price-discount")).toHaveCount(0);
  await expect(rows.nth(1).locator(".price-official")).toHaveText(/—/);
  await expect(rows.nth(2).locator(".price-retail .price-pair")).toHaveText("$0,20 / $1,00");
  await unit.press("Enter");
  await page.getByRole("option", { name: "USD / 1 тыс. токенов" }).click();
  await expect(long).toHaveAttribute("aria-pressed", "true");
  await expect(rows.first().locator(".price-official .price-pair")).toHaveText("$0,01 / $0,05");
  await expect(rows.first().locator(".price-retail .price-pair")).toHaveText("$0,0004 / $0,0015");
  await expect(rows.first().locator(".price-discount")).toHaveText(/^-97\s?%$/);
  await rows.first().locator(".price-breakdown-trigger").click();
  await expect(details.locator("dd")).toHaveText(["$0,0004", "$0,0015", "$0,00004", "$0", "$0,0005"]);
  await expect(details.locator("button, [role=combobox]")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await company.click();
  await page.getByRole("option", { name: "Anthropic", exact: true }).click();
  await expect(section.locator(".pricing-context")).toHaveCount(0);
  await expect(section.getByRole("rowheader")).toHaveText("demo-light");
  await expect(unit).toHaveText("1 тыс.");
  await rows.first().locator(".price-breakdown-trigger").click();
  await expect(details.locator("dt")).toHaveText(["Вход", "Выход", "Чтение кэша", "Запись кэша · 5 мин"]);
  await expect(details.locator("dd")).toHaveText(["$0,0002", "$0,001", "$0", "$0,00037"]);
  await page.keyboard.press("Escape");
  await company.click();
  await page.getByRole("option", { name: "OpenAI", exact: true }).click();
  await expect(long).toHaveAttribute("aria-pressed", "false");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(reads).toEqual(["/api/hosted/v1/public/models"]);
});

test("landing shows a single published company as a label beside the centered range", async ({ page }, info) => {
  const rates = { input: "0.200000000000", output: "1.000000000000" };
  const items = [{ model: "demo-astra", publisher: "openai", revision: "1", effective_at_s: 1_780_000_000,
    official: null, rates, base_only: true, bands: [
      { after: 64000, rates: { ...rates, input: "0.300000000000" } },
      { after: 128000, rates: { ...rates, output: "2.000000000000" } },
    ] }];
  await page.route("**/api/hosted/v1/public/models", route => route.fulfill({ json: publicPrices(items) }));
  await page.goto("/#pricing");
  const section = page.locator("#pricing");
  await checkRangePosition(page, section);
  await expect(section.locator(".pricing-controls").getByText("OpenAI", { exact: true })).toBeVisible();
  await expect(section.getByRole("combobox", { name: "Компания моделей" })).toHaveCount(0);
  await section.locator(".pricing-sheet").screenshot({ path: info.outputPath("landing-single-company.png"), animations: "disabled" });
  const context = section.getByRole("combobox", { name: "Входные токены" });
  await context.click();
  await page.getByRole("option", { name: /^> 64\s000 – ≤ 128\s000$/ }).click();
  await expect(section.locator(".price-retail .price-pair")).toHaveText("$0,30 / $1,00");
  await checkRangePosition(page, section);
  await context.click();
  await page.getByRole("option", { name: /^> 128\s000$/ }).click();
  await expect(section.locator(".price-retail .price-pair")).toHaveText("$0,20 / $2,00");
  await context.press("Enter");
  await context.press("Home");
  await context.press("Enter");
  await expect(context).toBeFocused();
  await expect(section.locator(".price-retail .price-pair")).toHaveText("$0,20 / $1,00");
});

test("long prices use the matching comparison and rescale both columns and cache without changing savings", async ({ page }, info) => {
  const rates = { input: "0.2", output: "1", cached: "0.01" };
  const after = 272000;
  const terms = { ...rates, bands: [{ after, rates: { input: "0.4", output: "1.5" } }] };
  const items = [null, "https://prices.example.org/model"].map((source, i) => ({
    model: `fixture-${i}`, publisher: "openai", revision: "1", protocol: "responses", rates, terms,
    base_reference: { input: "8.000000000000", output: "40.000000000000", source, discount_tenths: { input: 975, output: 975 } },
    band_references: [{ after, reference: {
      input: "10.000000000000", output: "50.000000000000", source, discount_tenths: { input: 960, output: 970 },
    } }],
  }));
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items }) }));
  await page.goto("/app/models");
  const section = catalog(page);
  await expect(section.locator(".pricing-controls").getByText("OpenAI", { exact: true })).toBeVisible();
  await expect(section.getByRole("combobox", { name: "Компания моделей" })).toHaveCount(0);
  const unit = section.getByRole("combobox", { name: "Единица цены" });
  await expect(unit).toHaveText("1 млн");
  const long = section.getByRole("button", { name: /^> 272\s000$/ });
  await long.click();
  await checkRangePosition(page);
  await expect(section.locator(".price-official .price-pair")).toHaveText(["$10,00 / $50,00", "$10,00 / $50,00"]);
  await expect(modelRow(page, "fixture-0").getByRole("link")).toHaveCount(0);
  await expect(modelRow(page, "fixture-1").getByRole("link")).toHaveAttribute("href", "https://prices.example.org/model");
  await expect(section.locator(".price-discount")).toHaveText([/^-97\s?%$/, /^-97\s?%$/]);
  await unit.click();
  await page.getByRole("option", { name: "USD / 1 тыс. токенов" }).click();
  await expect(long).toHaveAttribute("aria-pressed", "true");
  await expect(section.getByRole("table")).toHaveAccessibleDescription("USD за 1 тыс. токенов · вход / выход");
  await expect(section.locator(".price-official .price-pair")).toHaveText(["$0,01 / $0,05", "$0,01 / $0,05"]);
  await expect(section.locator(".price-retail .price-pair")).toHaveText(["$0,0004 / $0,0015", "$0,0004 / $0,0015"]);
  await expect(section.locator(".price-discount")).toHaveText([/^-97\s?%$/, /^-97\s?%$/]);
  await fits(page);
  await section.locator(".pricing-sheet").screenshot({ path: info.outputPath("customer-unit.png"), animations: "disabled" });
  await section.locator(".price-breakdown-trigger").first().click();
  await expect(activeDetails(page).locator(".price-breakdown-rates strong")).toHaveText(["$0,0004", "$0,0015", "$0,00001"]);
  await expect(activeDetails(page)).not.toContainText("токенов");
  await page.keyboard.press("Escape");
  await section.getByRole("button", { name: /^≤ 272\s000$/ }).click();
  await expect(section.locator(".price-retail .price-pair").first()).toHaveText("$0,0002 / $0,001");
  await expect(section.locator(".price-discount").first()).toHaveText(/^-97,5\s?%$/);
});

test("price ranges use each model's own thresholds without changing flat models", async ({ page }) => {
  const rates = { input: "1", output: "5", cached: "0" };
  const base = { rates, publisher: "openai", protocol: "responses", revision: "1" };
  const items = [
    { ...base, model: "early", terms: { ...rates, bands: [{ after: 97531, rates: { input: "2" } }] },
      base_reference: { input: "2.000000000000", output: "5.000000000000", source: null, discount_tenths: { input: 500, output: null } },
      band_references: [{ after: 97531, reference: { input: "8.000000000000", output: "5.000000000000",
        source: null, discount_tenths: { input: 750, output: null } } }] },
    { ...base, model: "late", terms: { ...rates, bands: [{ after: 246813, rates: { output: "10" } }] } },
    { ...base, model: "flat" },
    { ...base, model: "other", publisher: "anthropic" },
  ];
  await page.route("**/api/hosted/v1/models", route => route.fulfill({ json: envelope({ items }) }));
  await page.goto("/app/models");
  const section = catalog(page);
  const range = section.getByRole("combobox", { name: "Входные токены" });
  await range.click();
  await page.getByRole("option", { name: /> 97\s531.*≤ 246\s813/ }).click();
  const pairs = section.locator(".price-retail .price-pair");
  await expect(pairs).toHaveText(["$2,00 / $5,00", "$1,00 / $5,00", "$1,00 / $5,00"]);
  await checkRangePosition(page);
  await fits(page);
  for (const [id, input] of [["early", "$2"], ["late", "$1"]] as const) {
    await modelRow(page, id).locator(".price-breakdown-trigger").click();
    await expect(activeDetails(page).locator(".price-breakdown-rates strong")).toHaveText([input, "$5", "$0"]);
    await expect(activeDetails(page).locator("button, [role=combobox]")).toHaveCount(0);
    await page.keyboard.press("Escape");
  }
  await range.click();
  await page.getByRole("option", { name: /^> 246\s813$/ }).click();
  await expect(pairs).toHaveText(["$2,00 / $5,00", "$1,00 / $10,00", "$1,00 / $5,00"]);
  await expect(modelRow(page, "early").locator(".price-official .price-pair")).toHaveText("$8,00 / $5,00");
  await expect(modelRow(page, "late").locator(".price-official")).toHaveText(/—/);
  await section.getByRole("combobox", { name: "Компания моделей" }).click();
  await page.getByRole("option", { name: "Anthropic", exact: true }).click();
  await expect(section.locator(".pricing-context")).toHaveCount(0);
  await expect(pairs).toHaveText(["$1,00 / $5,00"]);
});

test("published model formats use the shared hint without taking over copy or prices", async ({ page, context }, testInfo) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/app/models");
  const row = modelRow(page, model);
  const trigger = row.getByRole("button", { name: `Форматы модели ${model}` });
  const panel = activeFormats(page);
  const copy = row.locator(".copy-icon-button");
  const price = row.locator(".price-breakdown-trigger");
  await expect(modelRow(page, "fixture-unknown")).toBeVisible();
  await expect(modelRow(page, "fixture-unknown").locator(".price-model-hint-trigger")).toHaveCount(0);
  await expect(trigger).toHaveAccessibleDescription(/^Вход: Текст.*Изображения.*PDF\. Выход: Текст$/);
  await page.evaluate(() => document.fonts.ready);
  const tableBefore = await catalog(page).getByRole("table").boundingBox();

  await trigger.hover();
  await expect(panel.locator("dt")).toHaveText(["Вход", "Выход"]);
  await expect(panel.getByRole("img", { name: "Изображения" })).toBeVisible();
  await expect(panel.getByText("PDF", { exact: true })).toBeVisible();
  await expect(panel.getByRole("listitem")).toHaveCount(0);
  await expect(panel.locator("dd").last().getByRole("img", { name: "Текст" })).toBeVisible();
  await expect(panel).toBeInViewport({ ratio: 1 });
  expect(await catalog(page).getByRole("table").boundingBox()).toEqual(tableBefore);
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("published-model-formats.png") });
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(model);
  await expect(panel).toHaveCount(0);
  await page.keyboard.press("Shift+Tab");
  await expect(trigger).toBeFocused();
  await expect(panel).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await expect(trigger).toBeFocused();
  await price.click();
  await expect(activeDetails(page).locator('[data-component="input"] dd')).toHaveText("$1");
  await expect(panel).toHaveCount(0);
});

test("model IDs copy without a layout shift and can be selected when clipboard access fails", async ({ page }) => {
  await page.goto("/app/models");
  await page.evaluate(() => {
    let writes = 0;
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
      async writeText(text: string) {
        if (++writes === 2) {
          await new Promise<never>((_, reject) => setTimeout(() => reject(new Error("Late clipboard refusal")), 1_200));
        }
        (window as unknown as { copiedModel: string }).copiedModel = text;
      },
    } });
  });
  const row = modelRow(page, model);
  const name = `Скопировать ID модели ${model}`;
  const copy = row.getByRole("button", { name, exact: true });
  const status = row.getByRole("status");
  await copy.scrollIntoViewIfNeeded();
  await page.evaluate(() => document.fonts.ready);
  const before = await row.boundingBox();
  const buttonBefore = await copy.boundingBox();
  const now = Date.now();
  await page.clock.install({ time: now });
  await page.clock.pauseAt(now + 5_000);
  await copy.press("Enter");
  expect(await page.evaluate(() => (window as unknown as { copiedModel: string }).copiedModel)).toBe(model);
  await expect(status).toHaveText("Скопировано.");
  await expect(status).toHaveClass("sr-only");
  expect(await row.boundingBox()).toEqual(before);
  expect(await copy.boundingBox()).toEqual(buttonBefore);
  // A late refusal must not replace the newer confirmation or its timer.
  await page.clock.runFor(800);
  await copy.press("Enter");
  await copy.press("Enter");
  await page.clock.runFor(1_201);
  await expect(status).toHaveText("Скопировано.");
  await expect(row.getByRole("textbox")).toHaveCount(0);
  await page.clock.runFor(600);
  await expect(status).toHaveCount(0);
  await page.clock.resume();
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async () => { throw new Error("Test clipboard refusal"); } } }));
  await copy.click();
  const fallback = row.getByRole("textbox", { name });
  await expect(fallback).toHaveValue(model);
  await copy.press("Tab");
  await expect(fallback).toBeFocused();
  expect(await fallback.evaluate(field => (field as HTMLTextAreaElement).selectionEnd)).toBe(model.length);
  const plain = modelRow(page, "fixture-unknown");
  await plain.getByRole("button", { name: /Скопировать ID модели/ }).click();
  await expect(plain.getByRole("textbox")).toHaveValue("fixture-unknown");
  await expect(plain.getByRole("textbox")).toBeFocused();
  await fits(page);
});
