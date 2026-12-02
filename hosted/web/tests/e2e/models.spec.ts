import { expect, test } from "@playwright/test";
import type { Locator, Page } from "@playwright/test";
import { previewModels } from "../../src/preview/models";
import { formatModelPrice, pricePresentation, selectedModelVariant, type CustomerModel } from "../../src/features/models/model";

const catalog = (page: Page) => page.locator(".customer-models-page:visible");
const modelRow = (page: Page, id: string) => catalog(page).locator(`.price-row[data-model-id="${id}"]`);
const activeDetails = (page: Page) => page.locator(".price-breakdown-panel:popover-open");
const workspacePreview = "/preview.html?page=models";

async function chooseCompany(root: Locator, name: string) {
  await root.getByRole("combobox", { name: "Компания моделей", exact: true }).click();
  await root.page().getByRole("listbox", { name: "Компания моделей", exact: true }).getByRole("option", { name, exact: true }).click();
}

async function alignedSlashes(root: Locator) {
  await root.page().evaluate(() => document.fonts.ready);
  for (const column of [".price-official", ".price-retail"]) {
    const positions = await root.locator(`${column} .price-slash`).evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().x));
    if (positions.length > 1) expect(Math.max(...positions) - Math.min(...positions), column).toBeLessThan(1);
  }
}

async function nearPrice(trigger: Locator, panel: Locator) {
  await expect(panel).toHaveAttribute("data-positioned", "true");
  const text = await trigger.locator("[data-rate], .price-slash, .price-image-rate").evaluateAll(rates => {
    const range = document.createRange();
    const boxes = rates.map(rate => {
      range.selectNodeContents(rate);
      return range.getBoundingClientRect();
    });
    return {
      left: Math.min(...boxes.map(box => box.left)), right: Math.max(...boxes.map(box => box.right)),
      top: Math.min(...boxes.map(box => box.top)), bottom: Math.max(...boxes.map(box => box.bottom)),
    };
  });
  const { x, y, width, height } = (await panel.boundingBox())!;
  const { side, horizontal, arrow } = await panel.evaluate(node => {
    const side = node.dataset.placement;
    const horizontal = side === "right" || side === "left";
    return { side, horizontal, arrow: parseFloat(node.style.getPropertyValue(horizontal ? "--tooltip-arrow-y" : "--tooltip-arrow-x")) };
  });
  const gap = side === "right" ? x - text.right : side === "left" ? text.left - x - width
    : side === "bottom" ? y - text.bottom : text.top - y - height;
  expect(gap, `Distance to the rendered price (${side})`).toBeCloseTo(8, 0);
  const pointer = (horizontal ? y : x) + arrow;
  expect(pointer).toBeGreaterThanOrEqual(horizontal ? text.top : text.left);
  expect(pointer).toBeLessThanOrEqual(horizontal ? text.bottom : text.right);
}

async function fits(page: Page) {
  await page.evaluate(() => document.fonts.ready);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(await page.locator(".relay-content").evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  const metrics = await catalog(page).locator(".pricing-controls, .relay-tabs button, .price-table, .price-row, .price-row > *, .price-pair, .price-pager, .price-breakdown-trigger, .price-breakdown-panel:popover-open .hosted-tooltip-content, .copy-control, .copy-control input").evaluateAll(nodes =>
    nodes.filter(node => node.getClientRects().length && getComputedStyle(node).position !== "absolute")
      .map(node => ({ className: node.className, width: node.clientWidth, scroll: node.scrollWidth })));
  for (const { className, width, scroll } of metrics)
    expect(scroll, `${className} overflows its ${width}px width`).toBeLessThanOrEqual(width + 1);
  if (await activeDetails(page).count()) {
    expect(await activeDetails(page).evaluate(node => {
      const box = node.getBoundingClientRect();
      // Leave room for the Relay tooltip pointer.
      return box.left >= 6 && box.right <= innerWidth - 6 && box.top >= 6 && box.bottom <= innerHeight - 6;
    })).toBe(true);
  }
}

test("cabinet and landing share prices but use their own provider navigation", async ({ page, context }, testInfo) => {
  await page.goto("/app/profile");
  const profileHeading = page.getByRole("heading", { name: "Баланс и профиль", level: 1, exact: true });
  await expect(profileHeading).toBeVisible();
  const profileBox = (await profileHeading.boundingBox())!;
  const landing = await context.newPage();
  try {
    await landing.route("**/public/models", route => route.fulfill({ status: 404 }));
    await Promise.all([page.goto("/app/models"), landing.goto("/#pricing")]);
    const models = catalog(page);
    const reference = landing.locator("#pricing");
    const prices = (root: Locator) => root.getByRole("table");
    const heading = models.getByRole("heading", { name: "Модели", level: 1, exact: true });
    await expect(heading).toBeVisible();
    await expect(models.getByRole("heading", { name: "Цены", exact: true })).toHaveCount(0);
    const { x, y, height } = (await heading.boundingBox())!;
    expect({ x, y, height }).toEqual({ x: profileBox.x, y: profileBox.y, height: profileBox.height });
    await expect(reference.getByRole("heading", { name: "Цены", level: 2, exact: true })).toBeVisible();
    await expect(prices(models).getByRole("rowheader", { name: "gpt-6.2-astra", exact: true })).toBeVisible();
    await expect(prices(reference).getByRole("rowheader", { name: "gpt-6.2-astra", exact: true })).toBeVisible();
    await expect(page.locator(".relay-shell")).toHaveCount(1);
    await expect(page.locator(".landing-stop")).toHaveCount(0);
    const samePrices = async () => {
      await expect(prices(models).getByRole("row")).toHaveText(await prices(reference).getByRole("row").allTextContents());
      await expect(models.locator(".price-breakdown-summary :is([data-rate], .price-image-rate)").first()).toHaveCSS("text-decoration-line", "none");
      await alignedSlashes(prices(models));
      await alignedSlashes(prices(reference));
      await fits(page);
    };
    await samePrices();
    const frame = models.locator(".price-table-layout");
    await expect(models.getByText(/^USD за 1 млн токенов · вход \/ выход/)).toBeHidden();
    await expect(frame).toHaveCSS("border-radius", "12px");
    await expect(prices(models)).toHaveAccessibleDescription(/^USD за 1 млн токенов · вход \/ выход/);
    const selected = models.locator('.relay-tabs button[aria-pressed="true"]');
    await expect(selected).toHaveCount(2);
    await expect(selected.first()).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    await expect(selected.first()).toHaveCSS("border-bottom-color", "rgba(0, 0, 0, 0)");
    await expect(reference.locator('.pricing-tabs button[aria-pressed="true"]').first()).toHaveCSS("border-bottom-width", "2px");
    await expect(models.getByRole("button", { name: "Следующая компания" })).toHaveCount(0);
    await expect(reference.getByRole("combobox", { name: "Компания моделей" })).toHaveCount(0);
    const controls = (await models.locator(".pricing-controls").boundingBox())!;
    const toolbar = (await page.locator(".hosted-tools").boundingBox())!;
    const tableBox = (await frame.boundingBox())!;
    expect(controls.y).toBeGreaterThanOrEqual(Math.max(y + height, toolbar.y + toolbar.height));
    expect(tableBox.y - controls.y - controls.height).toBeGreaterThanOrEqual(16);
    if (testInfo.project.name.startsWith("desktop")) {
      await expect(prices(models).getByRole("columnheader").first()).toHaveCSS("padding-block", "16px");
      expect((await prices(models).locator(".price-row").first().boundingBox())!.height).toBeGreaterThanOrEqual(64);
      expect((await prices(reference).locator(".price-row").first().boundingBox())!.height).toBeLessThan(56);
    }
    async function alignedPhoneFilters() {
      if (!testInfo.project.name.startsWith("mobile")) return;
      const kinds = (await models.locator(".pricing-controls > .relay-tabs:not(.pricing-context)").boundingBox())!;
      const trigger = models.getByRole("combobox", { name: "Компания моделей" });
      const company = (await trigger.boundingBox())!;
      const [left, right] = await models.locator(".pricing-context button").evaluateAll(buttons =>
        buttons.map(button => button.getBoundingClientRect().toJSON()));
      expect(kinds.x).toBeCloseTo(controls.x);
      expect(company.x + company.width).toBeCloseTo(controls.x + controls.width);
      expect(company.y).toBe(kinds.y);
      expect(company.height).toBe(kinds.height);
      expect(await trigger.locator(".option-value").evaluate(label => label.scrollWidth <= label.clientWidth + 1)).toBe(true);
      expect(left.x).toBeCloseTo(controls.x);
      expect(right.right).toBeCloseTo(controls.x + controls.width);
      expect(left.y).toBe(right.y);
      expect(left.width).toBeCloseTo(right.width, 1);
      expect(left.height).toBe(right.height);
      expect(left.y - company.y - company.height).toBeCloseTo(company.x - kinds.x - kinds.width);
      expect(left.height).toBeGreaterThanOrEqual(44);
    }
    await alignedPhoneFilters();
    const actions: (string | RegExp)[] = [/^Длинный ·/];
    if (testInfo.project.name.startsWith("mobile")) actions.unshift("Следующие модели");
    for (const name of actions) {
      for (const root of [reference, models]) {
        const button = root.getByRole("button", { name, exact: true });
        await button.press("Enter");
        await expect(button).toBeFocused();
        await expect(button).toHaveCSS("outline-style", "solid");
      }
      await samePrices();
    }
    await chooseCompany(models, "Anthropic");
    await reference.getByRole("button", { name: "Следующая компания", exact: true }).click();
    await samePrices();
    for (const root of [reference, models]) await root.getByRole("button", { name: "Изображения", exact: true }).click();
    await alignedPhoneFilters();
    const openAiUnit = /^За 1 изображение 1024 × 1024 в низком качестве/;
    await expect(prices(models)).toHaveAccessibleDescription(openAiUnit);
    await expect(models.getByText(openAiUnit).filter({ visible: true })).toHaveCount(0);
    for (const root of [reference, models]) await root.getByRole("button", { name: "2K", exact: true }).click();
    await samePrices();
    await chooseCompany(models, "Google");
    await reference.getByRole("button", { name: "Следующая компания", exact: true }).click();
    await samePrices();
    await expect(page).toHaveURL(/\/app\/models$/);
    await expect(models.getByRole("button", { name: "2K", exact: true })).toHaveAttribute("aria-pressed", "true");
    await expect(prices(models)).toHaveAccessibleDescription(/^За 1 изображение 2048 × 2048/);
    const imagePrice = models.locator(".price-breakdown-trigger").first();
    await imagePrice.click();
    await expect(activeDetails(page)).toContainText("2048 × 2048");
    await nearPrice(imagePrice, activeDetails(page));
    await expect(prices(reference).locator(".price-breakdown-trigger")).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("models-pricing-images.png") });
  } finally {
    await landing.close();
  }
});

test("hover shows the price components and separate cache lifetimes in the cabinet preview", async ({ page }, testInfo) => {
  await page.goto("/app/models");
  const models = catalog(page);
  const first = modelRow(page, "gpt-6.2-astra").locator(".price-breakdown-trigger");
  const next = modelRow(page, "gpt-6-astra").locator(".price-breakdown-trigger");
  const details = activeDetails(page);
  await first.hover();
  await expect(details).toHaveCount(0);
  await page.mouse.move(1, 100);
  // A pointer passing over a price must not leave a delayed panel behind.
  await page.waitForTimeout(600);
  await expect(details).toHaveCount(0);
  await first.hover();
  await expect(first).toHaveAttribute("aria-expanded", "true");
  await expect(details).toHaveClass(/\brelay-tooltip\b/);
  expect(await details.evaluate(node => getComputedStyle(node, "::before").content)).toBe('""');
  await expect(first.locator(":scope > svg")).toHaveCount(0);
  if (testInfo.project.name === "desktop-light") await expect(details).toHaveAttribute("data-placement", "right");
  await nearPrice(first, details);
  await expect(details.locator(".hosted-tooltip-note")).toContainText("USD за 1 млн токенов");
  const openAIComponents = ["Вход", "Выход", "Чтение кэша", "Запись кэша"];
  await expect(details.locator(".price-breakdown-rates dt")).toHaveText(openAIComponents);
  await expect(details.locator(".price-breakdown-rates dd")).toHaveText(["$0,24", "$1,2", "$0,024", "$0,24"]);
  await expect(details.locator('[data-component="cacheRead"]')).toHaveCSS("border-block-start-width", "1px");
  await expect(details.locator('[data-component="cacheWrite"]')).toHaveCSS("border-block-start-width", "0px");
  await details.hover();
  await expect(details).toBeVisible();
  if (testInfo.project.name.startsWith("mobile")) {
    await page.mouse.move(1, 100);
    await expect(details).toHaveCount(0);
  }
  await next.hover();
  await expect(first).toHaveAttribute("aria-expanded", "false");
  await expect(next).toHaveAttribute("aria-expanded", "true");
  await expect(details.locator(".price-breakdown-rates dt")).toHaveText(openAIComponents);
  await expect(details.locator(".price-breakdown-rates dd")).toHaveText(["$0,3", "$1,5", "$0,03", "$0,3"]);
  await models.locator(".pricing-controls").hover();
  await expect(details).toHaveCount(0);
  await chooseCompany(models, "Anthropic");
  const claude = modelRow(page, "claude-fable-5-2").locator(".price-breakdown-trigger");
  const tableBefore = await models.getByRole("table").boundingBox();
  await claude.hover();
  await expect(details.locator(".price-breakdown-rates dt")).toHaveText([
    "Вход", "Выход", "Чтение кэша", "Запись кэша · 5 мин", "Запись кэша · 1 час",
  ]);
  await expect(details.locator('[data-component="cacheWrite5m"] strong')).toHaveText("$0,3");
  await expect(details.locator('[data-component="cacheWrite1h"] strong')).toHaveText("$0,48");
  expect(await models.getByRole("table").boundingBox()).toEqual(tableBefore);
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("models-claude-tariff.png") });
  await page.keyboard.press("Escape");
  await expect(details).toHaveCount(0);
});

test.describe("touch pricing", () => {
  test.use({ hasTouch: true });
  test("a tap opens the price breakdown and a second or outside tap dismisses it", async ({ page }, testInfo) => {
    test.skip(testInfo.project.name !== "mobile-dark", "Touch at 320px.");
    await page.goto("/app/models");
    const price = modelRow(page, "gpt-6.2-astra").locator(".price-breakdown-trigger");
    const panel = activeDetails(page);
    await price.tap();
    await expect(panel.locator('[data-component="cacheRead"] strong')).toHaveText("$0,024");
    await nearPrice(price, panel);
    await fits(page);
    await price.tap();
    await expect(panel).toHaveCount(0);
    await price.tap();
    await expect(panel).toBeVisible();
    await catalog(page).getByRole("button", { name: "Текст", exact: true }).tap();
    await expect(panel).toHaveCount(0);
  });
});

test("customer catalog preserves the published rates and model information", async ({ page }, testInfo) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(workspacePreview);
  const models = catalog(page);
  await expect(models.locator(".page-heading")).toHaveText("Модели");
  await expect(page.locator(".relay-shell")).toHaveCount(1);
  await expect(page.locator(".landing-stop, .catalog-frame")).toHaveCount(0);
  const table = models.getByRole("table", { name: "Модели" });
  await expect(models.getByText(/^USD за 1 млн токенов · вход \/ выход/)).toBeHidden();
  await expect(table).toHaveAccessibleDescription(/USD.*вход \/ выход/);
  await expect(table.getByRole("columnheader")).toHaveText(["Модель", "Официальная цена", "Цена Relay Hosted", "Скидка"]);
  for (const model of previewModels) {
    await chooseCompany(models, model.publisher!);
    await expect(models.getByRole("combobox", { name: "Компания моделей" })).toHaveText(model.publisher!);
    const row = modelRow(page, model.id);
    await expect(row).toBeVisible();
    await expect(table.locator(".price-row")).toHaveCount(1);
    for (const component of ["input", "output"] as const) {
      const price = pricePresentation(selectedModelVariant(model) ?? model, component);
      await expect(row.locator(`.price-retail [data-rate="${component}"]`)).toHaveText(formatModelPrice(price.price, "ru", 2));
      await expect(row.locator(`.price-official s[data-rate="${component}"]`)).toHaveText(formatModelPrice(price.official, "ru", 2));
    }
    await expect(row.locator(".price-discount")).toHaveCount(1);
    await expect(table.getByText(model.protocols[0]!, { exact: true })).toHaveCount(0);
    const details = row.getByRole("button", { name: `Детали тарифа модели ${model.name}`, exact: true });
    await expect(details).toHaveAccessibleDescription(await row.locator(".price-retail .price-pair").innerText().then(text => text.replace(/\s+/g, " ")));
    await details.click();
    await expect(details).toHaveAttribute("aria-expanded", "true");
    await expect(activeDetails(page).getByText(model.protocols[0]!, { exact: true })).toBeVisible();
    await expect(activeDetails(page).locator('[data-component="cacheRead"] strong'))
      .toHaveText(formatModelPrice(pricePresentation(selectedModelVariant(model) ?? model, "cacheRead").price, "ru"));
    await fits(page);
    await page.keyboard.press("Escape");
    await expect(activeDetails(page)).toHaveCount(0);
  }
  await chooseCompany(models, "OpenAI");
  await expect(modelRow(page, "demo-gpt")).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.mouse.move(0, 0);
  await page.screenshot({ path: testInfo.outputPath("models-customer.png") });
  expect(errors).toEqual([]);
});

test("customer catalog reflects empty, free and partially priced publications", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Catalog data contract.");
  const models = catalog(page);
  let publications: CustomerModel[] = [];
  await page.route(/\/src\/preview\/snapshot\.ts(?:\?.*)?$/, async route => {
    const response = await route.fetch();
    await route.fulfill({ response, body: `${await response.text()}\npreviewSnapshot.models = ${JSON.stringify(publications)};` });
  });
  await page.goto(workspacePreview);
  await expect(models.getByRole("status")).toHaveText("Опубликованных моделей пока нет");
  await expect(models.getByRole("table")).toHaveCount(0);

  const ungrouped = { description: "", protocols: [], revision: "catalog-test", contextTokens: null };
  publications = [
    { ...ungrouped, id: "Z-free", name: "<Free>", rates: { input: "0", output: null } },
    { ...ungrouped, id: "A-quoted", name: "Quoted", rates: { input: "0.4", output: "1.2" },
      comparison: { officialRates: { input: "2" }, savingsPercent: { input: 73.125, output: 98 } } },
    { ...ungrouped, id: "z-reference", name: "Reference", rates: { input: "0.4" },
      comparison: { officialRates: { input: "2" } } },
  ];
  await page.reload();
  await expect.poll(() => models.locator(".price-row").evaluateAll(rows => rows.map(row => row.getAttribute("data-model-id"))))
    .toEqual(publications.map(model => model.id));
  await expect(models.getByRole("combobox")).toHaveCount(0);
  await expect(modelRow(page, "Z-free").getByText("<Free>", { exact: true })).toBeVisible();
  await expect(modelRow(page, "Z-free").locator(".price-retail .price-pair")).toHaveText("$0,00 / —");
  await expect(modelRow(page, "A-quoted").locator(".price-discount")).toHaveText("-73,125 % вход");
  await expect(modelRow(page, "z-reference").locator('.price-official [data-rate="input"]')).toHaveText("$2,00");
  await expect(modelRow(page, "z-reference").locator(".price-discount")).toHaveCount(0);
});

test("model pages keep publisher order and align the price slashes", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light" && testInfo.project.name !== "mobile-dark", "Explicit wide and narrow checks.");
  const ids = Array.from({ length: 11 }, (_, i) => `test-order-${11 - i}`);
  await page.route(/\/src\/preview\/snapshot\.ts(?:\?.*)?$/, async route => {
    const response = await route.fetch();
    await route.fulfill({ response, body: `${await response.text()}\n{
      const base = previewSnapshot.models[0];
      previewSnapshot.models.push(...${JSON.stringify(ids)}.map((id, index) => ({
        ...base, id, name: id, pricingVariants: undefined,
        rates: { input: index % 2 ? "20" : "0.000000000001", output: "0" },
        comparison: index % 2 ? undefined : { officialRates: { input: "10", output: "50" } },
      })));
    }` });
  });
  await page.goto(workspacePreview);
  const models = catalog(page);
  const shown = () => models.locator(".price-row").evaluateAll(rows => rows.map(node => node.getAttribute("data-model-id")));
  const pager = models.locator('[data-kind="models"]');
  const limit = testInfo.project.name === "desktop-light" ? 10 : 4;
  await expect.poll(shown).toEqual(["demo-gpt", ...ids.slice(0, limit - 1)]);
  await expect(modelRow(page, ids[1]!).locator(".price-missing-rate")).toBeVisible();
  await alignedSlashes(models);
  if (testInfo.project.name === "desktop-light") {
    await page.setViewportSize({ width: 1920, height: 1000 });
    await alignedSlashes(models);
    await fits(page);
  }
  await expect(pager.getByRole("button").first()).toBeDisabled();
  await pager.getByRole("button", { name: "Следующие модели" }).click();
  await expect.poll(shown).toEqual(ids.slice(limit - 1, limit * 2 - 1));
  if (limit === 4) {
    await pager.getByRole("button", { name: "Следующие модели" }).click();
    await expect.poll(shown).toEqual(ids.slice(7));
  }
  await expect(pager.getByRole("button").last()).toBeDisabled();
  await fits(page);
  await chooseCompany(models, "Anthropic");
  await expect(modelRow(page, "demo-claude")).toBeVisible();
  await expect(pager).toHaveCount(0);
  await chooseCompany(models, "OpenAI");
  await expect.poll(shown).toEqual(["demo-gpt", ...ids.slice(0, limit - 1)]);
});

test("pricing details keep context selection display-only and survive company navigation", async ({ page }, testInfo) => {
  await page.goto(workspacePreview);
  const row = modelRow(page, "demo-gpt");
  const toggle = row.getByRole("button", { name: "Детали тарифа модели GPT" });
  await expect(row).toHaveAttribute("data-variant-id", "standard-short");
  await row.locator(".copy-control button").focus();
  await page.keyboard.press("Tab");
  await expect(toggle).toBeFocused();
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  const details = activeDetails(page);
  const context = details.getByRole("group", { name: "Тарифный контекст модели GPT" });
  await expect(context).toHaveAccessibleDescription("Максимальное окно контекста: 128 тыс.");
  const short = context.getByRole("button", { name: "Короткий · ≤ 100 тыс." });
  const long = context.getByRole("button", { name: "Длинный · > 100 тыс." });
  await expect(short).toHaveAttribute("aria-pressed", "true");
  if (testInfo.project.name.startsWith("mobile")) expect((await short.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await page.keyboard.press("Tab");
  await expect(short).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(long).toBeFocused();
  await page.keyboard.press("Space");
  await expect(long).toHaveAttribute("aria-pressed", "true");
  await expect(row).toHaveAttribute("data-variant-id", "standard-long");
  await expect(row.locator(".price-retail .price-pair")).toHaveText("$0,80 / $2,40");
  await expect(details.locator('[data-component="cacheRead"] strong')).toHaveText("$0,2");
  await nearPrice(toggle, details);
  await expect(details.getByRole("combobox")).toHaveCount(0);
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("models-details.png") });
  await page.keyboard.press("Escape");
  await expect(toggle).toBeFocused();
  await expect(details).toHaveCount(0);
  await chooseCompany(catalog(page), "Anthropic");
  await chooseCompany(catalog(page), "OpenAI");
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await expect(row).toHaveAttribute("data-variant-id", "standard-long");
  await toggle.click();
  await short.click();
  await expect(row.locator(".price-retail .price-pair")).toHaveText("$0,40 / $1,20");
});

test("three published bounds open the existing context menu without inventing tiers", async ({ page }) => {
  await page.route(/\/src\/preview\/models\.ts(?:\?.*)?$/, async route => {
    const response = await route.fetch();
    await route.fulfill({ response, body: `${await response.text()}\n{
      const model = previewModels[0], base = model.pricingVariants[0];
      previewModels[0] = { ...model, defaultPricingVariantId: "middle", pricingVariants: [
        { ...base, id: "last", contextBand: "above272k", rates: { input: "1.2" } },
        { ...base, id: "base", contextBand: "base" },
        { ...base, id: "middle", contextBand: "above128k", rates: { input: "0.8" } },
        model.pricingVariants.find(variant => variant.tier === "flex")
      ] };
    }` });
  });
  await page.goto(workspacePreview);
  const row = modelRow(page, "demo-gpt");
  await expect(row).toHaveAttribute("data-variant-id", "middle");
  await row.getByRole("button", { name: "Детали тарифа модели GPT" }).click();
  const context = activeDetails(page).getByRole("combobox", { name: "Тарифный контекст модели GPT" });
  await expect(context).toHaveText("> 128 тыс. · ≤ 272 тыс.");
  await context.scrollIntoViewIfNeeded();
  const before = await activeDetails(page).boundingBox();
  await context.click();
  expect(await activeDetails(page).boundingBox()).toEqual(before);
  await expect(page.getByRole("option")).toHaveText(["Короткий · ≤ 128 тыс.", "> 128 тыс. · ≤ 272 тыс.", "Длинный · > 272 тыс."]);
  await expect(page.getByRole("listbox")).toBeInViewport();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await expect(activeDetails(page)).toBeVisible();
  await context.click();
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await expect(row).toHaveAttribute("data-variant-id", "last");
  await expect(row.locator(".price-retail .price-pair")).toHaveText("$1,20 / —");
  await expect(context).toBeFocused();
  await fits(page);
});

test("model IDs copy without a layout shift and can be selected when clipboard access fails", async ({ page }) => {
  await page.goto(workspacePreview);
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (text: string) => { (window as unknown as { copiedModel: string }).copiedModel = text; } } }));
  const row = modelRow(page, "demo-gpt");
  const copy = row.getByRole("button", { name: "Скопировать ID модели GPT: demo-gpt" });
  await copy.scrollIntoViewIfNeeded();
  const before = await row.boundingBox();
  const buttonBefore = await copy.boundingBox();
  await copy.click();
  expect(await page.evaluate(() => (window as unknown as { copiedModel: string }).copiedModel)).toBe("demo-gpt");
  await expect(row.getByRole("status")).toHaveText("Скопировано.");
  await expect(row.getByRole("status")).toHaveClass("sr-only");
  expect(await row.boundingBox()).toEqual(before);
  expect(await copy.boundingBox()).toEqual(buttonBefore);
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async () => { throw new Error("Test clipboard refusal"); } } }));
  await copy.click();
  await expect(row.getByRole("textbox")).toHaveValue("demo-gpt");
  await expect(row.getByRole("textbox")).toBeFocused();
  await fits(page);
});

for (const [locale, title] of [["en", "Models"], ["ru", "Модели"], ["zh-CN", "模型"]] as const) {
  test(`models ${locale} pricing stays localized and within the viewport`, async ({ page }) => {
    await page.addInitScript(value => localStorage.setItem("relay-hosted-locale", value), locale);
    await page.goto(workspacePreview);
    const models = catalog(page);
    await expect(models.getByRole("table", { name: title, exact: true })).toBeVisible();
    await models.locator(".price-breakdown-trigger").click();
    const text = await models.innerText();
    if (locale !== "ru") expect(text).not.toMatch(/\p{Script=Cyrillic}/u);
    if (locale !== "zh-CN") expect(text).not.toMatch(/\p{Script=Han}/u);
    expect(text).not.toMatch(/modelCatalog\.|\{(?:price|percent|name)\}/);
    await fits(page);
  });
}

test("owner edits models inside Pool and the customer still sees a price table", async ({ page }) => {
  await page.goto("/admin/pools?tab=models");
  await expect(page.getByRole("table", { name: "Модели" }).getByRole("rowheader")).toHaveCount(previewModels.length);
  await page.getByRole("button", { name: "Настроить GPT" }).click();
  await expect(page.getByRole("region", { name: "GPT", exact: true })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Пул", exact: true })).toBeVisible();
  await expect(catalog(page)).toHaveCount(0);
  await page.goto(workspacePreview);
  await expect(catalog(page).getByRole("table")).toBeVisible();
  await fits(page);
});
