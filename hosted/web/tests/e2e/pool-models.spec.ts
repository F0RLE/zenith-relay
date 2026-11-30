import { expect, test, type Locator, type Page } from "@playwright/test";

function poolModels(page: Page) {
  return page.getByRole("region", { name: "Модели", exact: true });
}

async function openModels(page: Page) {
  await page.goto("/admin/pools?tab=models");
  const catalog = poolModels(page);
  await expect(catalog).toBeVisible();
  return catalog;
}

async function amendSnapshot(page: Page, body: string) {
  await page.context().route("**/src/preview/snapshot.ts", async route => {
    const response = await route.fetch();
    await route.fulfill({ response, body: `${await response.text()}\n${body}` });
  });
}

async function expectFits(catalog: Locator) {
  expect(await catalog.evaluate(root => {
    const box = root.getBoundingClientRect();
    return box.left >= 0 && box.right <= innerWidth && root.scrollWidth <= root.clientWidth + 1
      && [...root.querySelectorAll("button, input")].filter(el => el.getClientRects().length).every(el => {
        const rect = el.getBoundingClientRect();
        return rect.left >= box.left && rect.right <= box.right;
      });
  })).toBe(true);
}

const currentRate = (catalog: Locator, key: string) => catalog.getByRole("tabpanel", { name: "Цены", exact: true })
  .locator(`[data-component="${key}"] .owner-rate-reference`);

test("model availability is editable from the tariff and shared with the customer catalog", async ({ page }) => {
  const catalog = await openModels(page);
  await expect(catalog.getByRole("table")).toHaveCount(1);
  await expect(catalog.getByRole("rowheader")).toHaveCount(3);
  await expect(catalog.getByRole("textbox")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Настройки ротации пула", exact: true })).toBeHidden();
  await expectFits(catalog);
  const sources = catalog.locator('tr[data-model-id="demo-gpt"] .owner-catalog-col-sources');
  expect(await sources.evaluate(cell => {
    const label = cell.firstElementChild!, count = cell.lastElementChild!;
    return !label.getClientRects().length || Math.abs(label.getBoundingClientRect().top - count.getBoundingClientRect().top) < 2;
  })).toBe(true);
  const writes: string[] = [];
  page.on("request", request => { if (request.method() !== "GET") writes.push(request.method()); });
  const open = catalog.getByRole("button", { name: "Настроить GPT", exact: true });
  await open.click();
  const editor = catalog.getByRole("region", { name: "GPT", exact: true });
  const enabled = editor.getByRole("switch", { name: "Модель GPT", exact: true });
  await expect(editor.getByText("Опубликовано", { exact: true })).toHaveCount(0);
  await expect(editor.getByRole("columnheader", { name: "Действует", exact: true })).toBeVisible();
  await enabled.uncheck();
  await expect(editor.getByText("Неактивна", { exact: true })).toBeVisible();
  await expect(currentRate(editor, "input")).toHaveText("—");
  await page.getByRole("button", { name: "Участники", exact: true }).click();
  await expect(page.getByRole("article", { name: "Code account", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Модели", exact: true }).click();
  await expect(enabled).not.toBeChecked();
  const customer = await page.context().newPage();
  await customer.goto("/app/models");
  const row = customer.locator('.price-row[data-model-id="demo-gpt"]');
  await expect(row).toHaveCount(0);
  await enabled.press("Space");
  await expect(enabled).toBeChecked();
  await expect(row).toBeVisible();
  await catalog.getByRole("button", { name: "Все модели", exact: true }).click();
  await expect(open).toBeFocused();
  expect(writes).toEqual([]);
});

test("tariffs keep decimal precision, unpublished rates, and variant isolation", async ({ page }) => {
  const catalog = await openModels(page);
  await catalog.getByRole("button", { name: "Настроить GPT", exact: true }).click();
  const input = catalog.getByRole("textbox", { name: "Вход", exact: true });
  const save = catalog.getByRole("button", { name: "Сохранить черновик", exact: true });
  const check = catalog.getByRole("button", { name: "Проверить цены", exact: true });
  const publish = catalog.getByRole("button", { name: "Подтвердить публикацию", exact: true });
  const modes = catalog.getByRole("group", { name: "Режим", exact: true });
  const bands = catalog.getByRole("group", { name: "Входные токены", exact: true });
  const standard = modes.getByRole("radio", { name: /^Standard/ });
  const short = bands.getByRole("radio", { name: /≤ 100/ });
  const flex = modes.getByRole("radio", { name: /^Flex/ });
  await expect(short).toBeChecked();
  await expect(input).toHaveValue("0.4");
  await input.fill("-1");
  await expect(input).toHaveAttribute("aria-invalid", "true");
  await expect(save).toBeDisabled();
  await expect(catalog.getByRole("alert")).toBeVisible();
  await input.fill("0,000000400001");
  await flex.check();
  await expect(bands).toBeHidden();
  await expect(input).toHaveValue("0.2");
  await expect(catalog.getByRole("textbox", { name: "Запись кэша", exact: true })).toHaveCount(0);
  await expect(standard).toHaveAccessibleName(/Есть правки/);
  await standard.check();
  await expect(input).toHaveValue("0,000000400001");
  await catalog.getByRole("textbox", { name: "Выход", exact: true }).fill("");
  await save.click();
  await expect(input).toHaveValue("0.000000400001");
  await expect(currentRate(catalog, "input")).toHaveText("$0,4");
  await input.press("Enter");
  await expect(currentRate(catalog, "input")).toHaveText("$0,4");
  await flex.check();
  await expect(input).toHaveValue("0.2");
  await input.fill("0");
  await save.click();
  await check.click();
  const review = catalog.getByRole("region", { name: "Проверить цены", exact: true });
  await expect(review.getByRole("checkbox")).toHaveCount(2);
  await review.getByRole("checkbox", { name: /Standard/ }).uncheck();
  await publish.click();
  await expect(currentRate(catalog, "input")).toHaveText("$0");
  await standard.check();
  await expect(input).toHaveValue("0.000000400001");
  await expect(currentRate(catalog, "input")).toHaveText("$0,4");
  await check.click();
  await publish.click();
  await expect(currentRate(catalog, "input")).toHaveText("$0,000000400001");
  await expect(currentRate(catalog, "output")).toHaveText("—");
  await expectFits(catalog);
});

test("the tariff selector uses actual context bounds and keeps separate cache-write durations", async ({ page }) => {
  await amendSnapshot(page, `
const gpt = previewSnapshot.models.find(model => model.id === "demo-gpt");
const base = gpt.pricingVariants[0];
const flex = gpt.pricingVariants.find(variant => variant.tier === "flex");
gpt.pricingVariants = [base, { ...base, id: "middle", contextBand: "above100k" }, { ...base, id: "last", contextBand: "above200k" }, flex];
gpt.defaultPricingVariantId = "middle";
const claude = previewSnapshot.models.find(model => model.id === "demo-claude");
claude.contextTokens = 1000000;
claude.pricingVariants = undefined;
claude.rates = { input: "0.6", output: "2", cacheRead: "0.12", cacheWrite5m: "0.75", cacheWrite1h: "1.5" };`);
  const catalog = await openModels(page);
  await catalog.getByRole("button", { name: "Настроить GPT", exact: true }).click();
  const variants = catalog.getByRole("group", { name: "Входные токены", exact: true });
  await expect(variants.getByRole("radio")).toHaveCount(3);
  const middle = variants.getByRole("radio", { name: /> 100\s000 – ≤ 200\s000/ });
  const last = variants.getByRole("radio", { name: /> 200\s000/ });
  const modes = catalog.getByRole("group", { name: "Режим", exact: true });
  await expect(middle).toBeChecked();
  await modes.getByRole("radio", { name: "Flex", exact: true }).check();
  await expect(variants).toBeHidden();
  await modes.getByRole("radio", { name: "Standard", exact: true }).check();
  await expect(middle).toBeChecked();
  await middle.press("ArrowRight");
  await expect(last).toBeChecked();
  await expect(last).toBeFocused();
  await catalog.getByRole("button", { name: "Все модели", exact: true }).click();
  await catalog.getByRole("button", { name: "Настроить Claude", exact: true }).click();
  await expect(catalog.getByRole("radio")).toHaveCount(0);
  const short = catalog.getByRole("textbox", { name: /5 мин/ });
  const long = catalog.getByRole("textbox", { name: /1 час/ });
  await page.clock.install();
  await expect(short).toHaveValue("0.75");
  await short.fill("0.8");
  await catalog.getByRole("button", { name: "Сохранить черновик", exact: true }).click();
  await catalog.getByRole("button", { name: "Проверить цены", exact: true }).click();
  await expect(catalog.getByRole("button", { name: "Подтвердить публикацию", exact: true })).toHaveCount(0);
  await expect(catalog.getByRole("rowheader")).toHaveText(["Запись кэша · 5 мин"]);
  await catalog.getByRole("button", { name: "Запланировать повышение", exact: true }).click();
  await catalog.getByRole("button", { name: "Подтвердить дату", exact: true }).click();
  const scheduled = catalog.getByRole("tabpanel", { name: "Цены" }).getByText("Повышение цены запланировано", { exact: true });
  await expect(scheduled).toBeVisible();
  const draftRates = catalog.getByRole("group", { name: "Черновик продажи", exact: true });
  await expect(draftRates.locator('[data-component="cacheWrite5m"] .owner-rate-reference')).toHaveText("$0,75");
  await page.clock.fastForward(26 * 3600 * 1000);
  await expect(scheduled).toBeHidden();
  await expect(currentRate(catalog, "cacheWrite5m")).toHaveText("$0,8");
  await expect(short).toHaveValue("0.8");
  await expect(long).toHaveValue("1.5");
  await expectFits(catalog);
});

test("discovered models stay listed while sources outside the pool cannot be edited", async ({ page }) => {
  await amendSnapshot(page, `
const added = { id: "new-model", name: "New discovered model with a long descriptive name", publisher: "New provider", protocols: [], description: "", revision: "test", rates: { input: "9007199254740993.123456789012", output: null } };
previewSnapshot.models.push(added);
previewSnapshot.owner.connections[0].models.push(added.id);
previewSnapshot.owner.connections[0].paused = true;
previewSnapshot.owner.connections.filter(member => member.kind === "api").forEach(member => member.inPool = false);
previewSnapshot.owner.modelRules = { "new-model": { enabled: false } };`);
  const catalog = await openModels(page);
  await expect(catalog.locator('[data-model-id="new-model"]')).toContainText("Неактивна");
  await expectFits(catalog);
  await catalog.getByRole("button", { name: /Настроить New discovered/ }).click();
  await expect(catalog.getByRole("textbox", { name: "Вход", exact: true })).toHaveValue("9007199254740993.123456789012");
  await catalog.getByRole("button", { name: "Все модели", exact: true }).click();
  await catalog.getByRole("button", { name: "Настроить Claude", exact: true }).click();
  await expect(catalog.getByText("Добавьте источник модели в пул.")).toBeVisible();
  await expect(catalog.getByRole("textbox")).toHaveCount(0);
});

function modelOrder(root: Locator) {
  return root.locator("tr[data-model-id], .price-row").evaluateAll(rows => rows.map(row => row.getAttribute("data-model-id")));
}

function addSibling(page: Page) {
  return amendSnapshot(page, `
const sibling = { ...previewSnapshot.models[0], id: "demo-gpt-small", name: "GPT Small" };
previewSnapshot.models.push(sibling);
previewSnapshot.owner.connections[0].models.push(sibling.id);`);
}

test("keyboard ordering and reset are shared with the customer catalog", async ({ page }, info) => {
  await addSibling(page);
  const catalog = await openModels(page);
  const reset = catalog.getByRole("button", { name: "Сбросить порядок", exact: true });
  await expect(reset).toBeDisabled();
  const company = catalog.getByRole("button", { name: "Переместить компанию OpenAI", exact: true });
  await company.press("ArrowDown");
  expect(await modelOrder(catalog)).toEqual(["demo-claude", "demo-gpt", "demo-gpt-small", "demo-gemini"]);
  await company.press("End");
  expect(await modelOrder(catalog)).toEqual(["demo-claude", "demo-gemini", "demo-gpt", "demo-gpt-small"]);
  await company.press("Home");
  const model = catalog.getByRole("button", { name: "Переместить модель GPT", exact: true });
  await model.press("End");
  await model.press("ArrowDown");
  expect(await modelOrder(catalog)).toEqual(["demo-gpt-small", "demo-gpt", "demo-claude", "demo-gemini"]);
  await expect(model).toBeFocused();
  await company.press("End");
  await expect(reset).toBeEnabled();
  await expectFits(catalog);
  const customer = await page.context().newPage();
  await customer.goto("/app/models");
  const prices = customer.locator(".customer-models-page:visible");
  const publisher = prices.getByRole("combobox", { name: "Компания моделей", exact: true });
  await expect(publisher).toHaveText("Anthropic");
  const companies = customer.getByRole("listbox", { name: "Компания моделей", exact: true });
  await publisher.click();
  await expect(companies.getByRole("option")).toHaveText(["Anthropic", "Google", "OpenAI"]);
  await companies.getByRole("option", { name: "OpenAI", exact: true }).click();
  await expect.poll(() => modelOrder(prices)).toEqual(["demo-gpt-small", "demo-gpt"]);

  await catalog.getByRole("button", { name: "Свернуть модели Google", exact: true }).getByText("Google").click();
  const search = catalog.getByRole("searchbox");
  await search.fill("GPT");
  await reset.press("Enter");
  await expect(reset).toBeDisabled();
  await expect(reset).toBeFocused();
  await expect(search).toHaveValue("GPT");
  await search.clear();
  await expect(catalog.getByRole("button", { name: "Развернуть модели Google", exact: true })).toBeVisible();
  expect(await modelOrder(catalog)).toEqual(["demo-gpt", "demo-gpt-small", "demo-claude", "demo-gemini"]);
  await expect(catalog.locator('[data-model-id="demo-gpt"] [data-component="input"]')).toContainText("$0,4");
  await expect.poll(() => modelOrder(prices)).toEqual(["demo-gpt", "demo-gpt-small"]);
  await publisher.click();
  await expect(companies.getByRole("option")).toHaveText(["OpenAI", "Anthropic", "Google"]);
  await customer.reload();
  await expect.poll(() => modelOrder(prices)).toEqual(["demo-gpt", "demo-gpt-small"]);
  await expectFits(catalog);
  await page.screenshot({ path: info.outputPath("pool-model-order-reset.png"), animations: "disabled" });
});

async function dragTo(page: Page, source: Locator, target: Locator, cancel = false) {
  await source.click({ trial: true });
  const from = (await source.boundingBox())!;
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await target.evaluate(element => element.scrollIntoView({ block: "center" }));
  const to = (await target.boundingBox())!;
  await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 5 });
  if (cancel) await page.keyboard.press("Escape");
  await page.mouse.up();
}

test("pointer ordering keeps company boundaries and collapse state", async ({ page }, info) => {
  await addSibling(page);
  const catalog = await openModels(page);
  const openai = catalog.getByRole("button", { name: "Переместить компанию OpenAI", exact: true });
  const google = catalog.getByRole("button", { name: "Переместить компанию Google", exact: true });
  const collapse = catalog.getByRole("button", { name: "Свернуть модели OpenAI", exact: true });
  await collapse.getByText("OpenAI", { exact: true }).click();
  const expand = catalog.getByRole("button", { name: "Развернуть модели OpenAI", exact: true });
  await expect(expand).toHaveAttribute("aria-expanded", "false");
  await expect(catalog.locator('[data-group-id="catalog-openai"] tr[data-model-id]:visible')).toHaveCount(0);
  await dragTo(page, openai, google);
  await expect.poll(() => modelOrder(catalog)).toEqual(["demo-claude", "demo-gemini", "demo-gpt", "demo-gpt-small"]);
  await expand.press("Enter");
  const first = catalog.getByRole("button", { name: "Переместить модель GPT", exact: true });
  const sibling = catalog.getByRole("button", { name: "Переместить модель GPT Small", exact: true });
  await dragTo(page, first, sibling);
  expect(await modelOrder(catalog)).toEqual(["demo-claude", "demo-gemini", "demo-gpt-small", "demo-gpt"]);
  await dragTo(page, first, catalog.getByRole("button", { name: "Настроить Claude", exact: true }));
  await dragTo(page, first, sibling, true);
  expect(await modelOrder(catalog)).toEqual(["demo-claude", "demo-gemini", "demo-gpt-small", "demo-gpt"]);
  await expect(catalog.locator("[data-dragging], [data-drop-target]")).toHaveCount(0);
  await expectFits(catalog);
  await page.screenshot({ path: info.outputPath("pool-model-order.png"), animations: "disabled" });
});

test("touch handles move full company blocks without changing prices", async ({ page }) => {
  const catalog = await openModels(page);
  const source = catalog.getByRole("button", { name: "Переместить компанию OpenAI", exact: true });
  const target = catalog.getByRole("button", { name: "Переместить компанию Anthropic", exact: true });
  const cdp = await page.context().newCDPSession(page);
  await source.scrollIntoViewIfNeeded();
  const from = (await source.boundingBox())!;
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: from.x + from.width / 2, y: from.y + from.height / 2 }] });
  await target.scrollIntoViewIfNeeded();
  const to = (await target.boundingBox())!;
  await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: to.x + to.width / 2, y: to.y + to.height / 2 }] });
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await expect.poll(() => modelOrder(catalog)).toEqual(["demo-claude", "demo-gpt", "demo-gemini"]);
  await expect(catalog.locator('[data-model-id="demo-gpt"] [data-component="input"]')).toContainText("$0,4");
  await cdp.detach();
});
