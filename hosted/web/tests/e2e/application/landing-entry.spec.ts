import { expect, test } from "@playwright/test";
import { checkNotFound, priceUnit, publicMeta, publicPrices, visibleHeading } from "../support/landing";
import { checkPricePages, pricedModels } from "../support/models";

test("the standalone not-found heading and home link are centered below the header", async ({ page, baseURL }, info) => {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: {
    meta: publicMeta, data: { display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false },
  } }));
  const home = await checkNotFound(page);
  await page.reload();
  await expect(home).toBeVisible();
  await page.screenshot({ path: info.outputPath("not-found.png") });
  await home.press("Enter");
  await expect(page).toHaveURL(`${baseURL}/`);
});

test("Hosted landing skips unpublished prices and restores the pricing link when prices are published", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: {
    meta: publicMeta, data: { display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false },
  } }));
  const endpoint = "**/api/hosted/v1/public/models";
  await page.route(endpoint, route => route.fulfill({ json: publicPrices([]) }), { times: 1 });
  const catalog = page.waitForResponse(endpoint);
  await page.goto("/");
  expect((await (await catalog).json()).data.items).toEqual([]);
  const pricing = page.locator("#pricing");
  const jump = page.getByRole("link", { name: "Модели и цены", exact: true });
  const guide = page.getByRole("link", { name: "Как подключить API", exact: true });
  await expect(pricing).toHaveCount(0);
  await expect(jump).toHaveCount(0);
  await expect(guide).toHaveAttribute("href", "#connection");
  await expect(guide).toBeInViewport({ ratio: 1 });
  expect((await guide.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await expect(page.locator("#top + #connection")).toBeVisible();
  await expect(page.getByRole("contentinfo")).not.toBeInViewport();
  await guide.press("Enter");
  await visibleHeading(page, "connection");

  const published = Promise.withResolvers<void>();
  await page.route(endpoint, async route => {
    await published.promise;
    await route.fulfill({ json: publicPrices([{
      model: "fixture-priced", revision: "1", effective_at_s: 1_780_000_000, official: null,
      rates: { input: "0.000000000000", output: "2.000000000000" },
    }]) });
  });
  await page.goto("/?published=1#pricing");
  try {
    await expect(page.locator(".landing-hero")).toBeVisible();
    await expect(pricing).toHaveCount(0);
    await expect(jump).toHaveCount(0);
    await expect(guide).toHaveCount(0);
  } finally { published.resolve(); }
  await expect(pricing.getByRole("rowheader")).toHaveText("fixture-priced");
  await expect(pricing.locator(".model-company-trigger, .pricing-company")).toHaveCount(0);
  await expect(guide).toHaveCount(0);
  await expect(pricing.locator("#landing-price-note")).toHaveText(priceUnit);
  await visibleHeading(page, "pricing");
  await expect(pricing).toBeFocused();
  await expect(jump).toHaveAttribute("href", "#pricing");
});

test("a guest can browse every price and filter by company without opening the cabinet", async ({ page }, info) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: {
    meta: publicMeta, data: { display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false },
  } }));
  const requests: string[] = [];
  page.on("request", request => {
    const path = new URL(request.url()).pathname;
    if (path.startsWith("/api/hosted/v1/") && !path.endsWith("/public/config")) requests.push(path);
  });
  await page.route("**/api/hosted/v1/public/models", route => route.fulfill({ json: publicPrices(
    pricedModels.map(item => ({ ...item, effective_at_s: 1_780_000_000,
      official: item.publisher === "openai" ? {
        input: "2.000000000000", output: "10.000000000000", source: "https://prices.example.org/text",
        discount_tenths: { input: 985, output: 985 },
      } : null,
      ...(item.publisher === null && { base_only: true }) })),
  ) }));
  await page.goto("/#pricing");
  const pricing = page.locator("#pricing");
  const company = pricing.getByRole("combobox", { name: "Компания моделей" });
  await expect(company).toHaveText("OpenAI");
  await visibleHeading(page, "pricing");
  await expect(pricing.getByRole("table")).toHaveAccessibleDescription(priceUnit);
  const details = pricing.locator('a[href="/app/models"]');
  await expect(details).toHaveCount(0);
  await page.screenshot({ path: info.outputPath("public-catalog.png"), animations: "disabled" });
  await checkPricePages(page, pricing);
  await expect(pricing.getByRole("table")).toHaveAccessibleDescription(`Базовые ставки · ${priceUnit}`);
  await expect(details).toBeVisible();
  await expect(pricing.getByRole("columnheader")).toHaveText(["Модель", "Цена Relay"]);
  await company.press("Enter");
  await company.press("Home");
  await company.press("Enter");
  await expect(company).toBeFocused();
  await expect(company).toHaveText("OpenAI");
  await expect(details).toHaveCount(0);
  await expect(pricing.getByRole("rowheader").first()).toHaveText("fixture-1");
  if (info.project.name === "desktop-light") {
    await pricing.getByRole("button", { name: "Следующие модели" }).click();
    await page.setViewportSize({ width: 1024, height: 900 });
    await expect(pricing.locator(".price-pager")).toHaveText("3 / 3");
    await expect(pricing.getByRole("rowheader")).toHaveText(["fixture-10", "fixture-11", "fixture-12"]);
  }
  expect(requests).toEqual(["/api/hosted/v1/public/models"]);
});

test("a public catalog failure keeps retry available and a base-only result labels its rates", async ({ page }) => {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: {
    meta: publicMeta, data: { display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false },
  } }));
  const endpoint = "**/api/hosted/v1/public/models";
  await page.route(endpoint, route => route.fulfill({ status: 503 }), { times: 1 });
  await page.goto("/#pricing");
  const pricing = page.locator("#pricing");
  await expect(pricing.getByRole("alert")).toHaveText("Не удалось загрузить цены.");
  await expect(page.getByRole("link", { name: "Как подключить API" })).toHaveCount(0);
  await page.route(endpoint, route => route.fulfill({ json: publicPrices([{
    model: "fixture-base", revision: "1", effective_at_s: 1_780_000_000, base_only: true, official: null,
    rates: { input: "1.000000000000", output: "2.000000000000" },
  }]) }));
  await pricing.getByRole("button", { name: "Повторить" }).click();
  const unit = `Базовые ставки · ${priceUnit}`;
  await expect(pricing.getByText(unit, { exact: true })).toBeHidden();
  await expect(pricing.getByRole("table")).toHaveAccessibleDescription(unit);
  const price = pricing.getByRole("button", { name: "Детали тарифа модели fixture-base" });
  const fullRates = pricing.getByRole("link", { name: "Детали тарифов в кабинете" });
  await fullRates.press("Shift+Tab");
  await expect(price).toBeFocused();
  const details = pricing.locator(".price-breakdown-panel:popover-open");
  await expect(details.locator("dd")).toHaveText(["$1", "$2"]);
  await expect(details).not.toContainText("токенов");
  await page.keyboard.press("Escape");
  await expect(price).toBeFocused();
  await expect(details).toHaveCount(0);
  await expect(fullRates).toHaveAttribute("href", "/app/models");
});
