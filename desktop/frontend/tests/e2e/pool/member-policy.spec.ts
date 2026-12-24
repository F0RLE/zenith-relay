import { expect, test, type Locator } from "../../support/bun-playwright";
import { checkHiddenModels, uncheckMatchingModel } from "@shared/test-fixtures/memberModels";
import type { RuntimeSnapshot } from "@/features/relay/api/types";
import { installTauriMock } from "../tauri-mock";

const models = ["newer-model", "older-model", "provider-alias"];

for (const [locale, theme, width] of [["ru", "light", 1160], ["en", "dark", 740], ["ru", "dark", 390]] as const) {
  test(`local account policy keeps stored sale rates out of the editor and update: ${locale} ${width}`, async ({ page }, info) => {
    const ru = locale === "ru";
    const inventory = ["gpt-6.3-astra", "gpt-6.2-astra", "gpt-6.1-sol", "gpt-5.4-mini"];
    const salePricing = { discountBps: 2500, models: { "gpt-6.3-astra": { tiers: { standard: { 0: { input: 3_250_000 } } } } } };
    await page.setViewportSize({ width, height: 760 });
    await installTauriMock(page, {
      mode: "local", locale, theme, populated: true, accountSalePricing: salePricing,
      accountModels: inventory, serverModelOrder: inventory,
    });
    await page.goto("/");
    await page.getByRole("button", { name: ru ? "Пул" : "Pool", exact: true }).click();
    const title = ru ? "Правила участника пула" : "Pool member policy";
    await page.getByRole("button", { name: `${title}: Personal Plus` }).click();
    const dialog = page.getByRole("dialog", { name: title });
    await expect(dialog.getByRole("tab")).toHaveText(ru ? ["Модели", "Настройки"] : ["Models", "Settings"]);
    await expectDialogFits(dialog);
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: info.outputPath("desktop-account-policy.png"), animations: "disabled" });
    await dialog.getByRole("tab", { name: ru ? "Настройки" : "Settings" }).click();
    await dialog.getByRole("spinbutton", { name: ru ? "Стоимость подписки" : "Subscription cost" }).fill("21.50");
    await dialog.getByRole("button", { name: ru ? "Сохранить правила" : "Save policy" }).click();
    await expect(dialog).toBeHidden();
    const saved = await page.evaluate(async () => {
      const mock = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string) => Promise<RuntimeSnapshot> };
        __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input: Record<string, unknown> } }>;
      };
      const runtime = await mock.__TAURI_INTERNALS__.invoke("get_local_runtime_state");
      const update = mock.__TAURI_TEST_INVOKES__.find(call => call.command === "update_local_account");
      return { input: update?.args.input, pricing: runtime.accounts[0]?.salePricing };
    });
    expect(saved.input).toMatchObject({ purchaseCostMicroUsd: 21_500_000 });
    expect(saved.input).not.toHaveProperty("salePricing");
    expect(saved.pricing).toEqual(salePricing);
  });
}

for (const mode of ["local"] as const) {
  for (const kind of ["account", "source"] as const) {
    test(`${mode} ${kind} member policy retains inventory order across save and cancel`, async ({ page }) => {
      await installTauriMock(page, {
        mode, locale: "en", populated: true,
        serverModelOrder: models,
        accountModels: models,
        accountAllowedModels: ["provider-alias", "older-model"],
        accountExcludedModels: ["NEWER-MODEL"],
      });
      await page.goto("/");
      await page.getByRole("button", { name: "Pool", exact: true }).click();
      const open = page.getByRole("button", { name: `Pool member policy: ${kind === "account" ? "Personal Plus" : "Example compatible API"}`, exact: true });
      const dialog = page.getByRole("dialog", { name: "Pool member policy", exact: true });
      const order = () => dialog.locator("[data-member-model-id]").evaluateAll((rows) => rows.map((row) => row.getAttribute("data-member-model-id")));
      await open.click();
      expect(await order()).toEqual(models);
      const first = dialog.getByRole("switch", { name: "Allow newer-model", exact: true });
      await expect(first).toBeChecked({ checked: kind === "source" });
      await first.focus();
      await first.press("Space");
      await dialog.getByRole("tab", { name: "Settings", exact: true }).click();
      await dialog.getByRole("tab", { name: "Models", exact: true }).click();
      expect(await order()).toEqual(models);
      await expect(first).toBeChecked({ checked: kind === "account" });
      await dialog.getByRole("button", { name: "Save policy", exact: true }).click();
      await expect(dialog).toBeHidden();

      await open.click();
      expect(await order()).toEqual(models);
      await expect(first).toBeChecked({ checked: kind === "account" });
      await first.click();
      await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
      await open.click();
      expect(await order()).toEqual(models);
      await expect(first).toBeChecked({ checked: kind === "account" });
    });
  }
}

test("member model search changes only the chosen model and preserves hidden selections", async ({ page }) => {
  const inventory = Array.from({ length: 12 }, (_, index) => `model-${index + 1}`);
  await installTauriMock(page, { mode: "local", populated: true, accountModels: inventory });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const open = page.getByRole("button", { name: "Pool member policy: Personal Plus", exact: true });
  await open.click();
  const dialog = page.getByRole("dialog", { name: "Pool member policy", exact: true });
  const search = dialog.getByRole("searchbox", { name: "Find a model" });
  await uncheckMatchingModel(dialog, search, "model-12", "No matching results", expect);
  await expect(dialog.getByRole("switch")).toHaveAccessibleName("Allow model-12");
  await checkHiddenModels(dialog, search, inventory.length, expect);
  await dialog.getByRole("button", { name: "Save policy", exact: true }).click();
  await expect(dialog).toBeHidden();
  await open.click();
  await expect(dialog.getByRole("switch", { checked: true })).toHaveCount(11);
  await expect(dialog.getByRole("switch", { name: "Allow model-12", exact: true })).not.toBeChecked();
});

test("member group uses the pool order and saves hidden rows without touching its neighbor", async ({ page }, info) => {
  const openAi = ["gpt-6.2-astra", "gpt-6-astra", "gpt-6.2-sol", "gpt-6.1-sol", "gpt-6-sol", "gpt-6.1-terra", "gpt-6-luna", "gpt-5.6-luna"];
  const other = "claude-opus-4-8";
  const inventory = [...openAi, other];
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true, serverModelOrder: inventory,
    accountModels: [...inventory].reverse(), accountExcludedModels: [openAi[1]!],
    modelMetadata: Object.fromEntries(inventory.map((model, index) => [
      model, { catalogProvider: model === other ? "anthropic" : "openai", catalogOrder: index },
    ])),
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("tab", { name: "Model Rules" }).click();
  const rowIds = (locator: Locator, attribute: string) => locator.evaluateAll((rows, key) =>
    rows.map(row => row.getAttribute(key)), attribute);
  await expect.poll(() => rowIds(page.locator(".model-rules [data-model-id]"), "data-model-id")).toEqual(inventory);
  await page.getByRole("tab", { name: "Members", exact: true }).click();
  const open = page.getByRole("button", { name: "Pool member policy: Personal Plus", exact: true });
  const dialog = page.getByRole("dialog", { name: "Pool member policy", exact: true });
  await open.click();
  await expect.poll(() => rowIds(dialog.locator("[data-member-model-id]"), "data-member-model-id")).toEqual(inventory);

  const group = dialog.locator('[data-model-provider="openai"]');
  const all = group.getByRole("checkbox", { name: "Allow all models in OpenAI", exact: true });
  const summary = group.getByRole("button", { name: /^OpenAI/ });
  const search = dialog.getByRole("searchbox");
  const outside = dialog.getByRole("switch", { name: `Allow ${other}`, exact: true });
  await expect(all).toHaveJSProperty("indeterminate", true);
  const switchStyle = (control: Locator) => control.evaluate(el => {
    const { width, height, backgroundColor, borderTopColor } = getComputedStyle(el);
    const thumb = getComputedStyle(el, "::before");
    return { width, height, backgroundColor, borderTopColor, thumbHeight: thumb.height, thumbColor: thumb.backgroundColor };
  });
  expect(await switchStyle(all)).toEqual(await switchStyle(group.getByRole("switch", { checked: false })));
  await expectDialogFits(dialog);
  await dialog.screenshot({ path: info.outputPath("desktop-member-model-group.png"), animations: "disabled" });

  await all.press("Shift+Tab");
  await expect(summary).toBeFocused();
  await expect(summary).toHaveCSS("outline-style", "solid");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Tab");
  await expect(all).toBeFocused();
  await expect(all).toHaveCSS("outline-style", "solid");
  await page.keyboard.press("Space");
  await expect(all).toBeChecked();
  await expect(summary).toHaveAttribute("aria-expanded", "false");
  await expect(group.getByRole("switch")).toHaveCount(0);
  await search.fill("6.2-sol");
  await expect(summary).toContainText("8 / 8");
  await expect(group.getByRole("switch")).toHaveCount(1);
  await all.uncheck();
  await expect(summary).toHaveAttribute("aria-expanded", "true");
  await search.clear();
  await expect(group.getByRole("switch", { checked: false })).toHaveCount(openAi.length);
  await expect(outside).toBeChecked();
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await open.click();
  await expect(all).toHaveJSProperty("indeterminate", true);
  await all.check();
  await all.uncheck();
  await dialog.getByRole("button", { name: "Save policy", exact: true }).click();
  await expect(dialog).toBeHidden();
  await open.click();
  await expect(group.getByRole("switch", { checked: false })).toHaveCount(openAi.length);
  await expect(outside).toBeChecked();
  await all.check();
  await dialog.getByRole("button", { name: "Save policy", exact: true }).click();
  await expect(dialog).toBeHidden();
  await open.click();
  await expect(all).toBeChecked();
  await expect.poll(() => rowIds(dialog.locator("[data-member-model-id]"), "data-member-model-id")).toEqual(inventory);
});

for (const theme of ["light", "dark"] as const) {
  test(`member model search shows a focus ring only for keyboard navigation in ${theme}`, async ({ page }, testInfo) => {
    const accountModels = Array.from({ length: 10 }, (_, index) => `gpt-example-${index + 1}`);
    await installTauriMock(page, { mode: "local", populated: true, locale: "en", theme, accountModels });
    await page.goto("/");
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await page.getByRole("button", { name: "Pool member policy: Personal Plus", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Pool member policy", exact: true });
    const field = dialog.locator(".member-model-search");
    const search = dialog.getByRole("searchbox", { name: "Find a model" });
    const border = await field.evaluate((element) => getComputedStyle(element).borderColor);

    await field.locator("svg").click();
    await expect(search).toBeFocused();
    await expect(search).toHaveCSS("outline-style", "none");
    await expect(field).toHaveCSS("outline-style", "none");
    await search.pressSequentially("example");
    await search.press("Home");
    await expect(search).toHaveValue("example");
    await expect(dialog.getByRole("switch")).toHaveCount(accountModels.length);
    await expect(search).toHaveCSS("outline-style", "none");
    await expect(field).toHaveCSS("outline-style", "none");
    await expect(field).toHaveCSS("border-color", border);
    await dialog.screenshot({ path: testInfo.outputPath("model-search-pointer.png") });

    await page.keyboard.press("Tab");
    await expect(dialog.locator(".member-model-group .relay-model-group-disclosure")).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(search).toBeFocused();
    await expect(field).toHaveCSS("outline-style", "solid");
    await expect(field).toHaveCSS("outline-width", "2px");
    await expect(search).toHaveCSS("outline-style", "none");
    await dialog.screenshot({ path: testInfo.outputPath("model-search-keyboard.png") });

    await search.click();
    await expect(field).toHaveCSS("outline-style", "none");
    await page.emulateMedia({ forcedColors: "active" });
    await expect(field).toHaveCSS("outline-style", "solid");
  });
}

test("member groups retain excluded models and search opens their group", async ({ page }) => {
  const inventory = ["gpt-5.4", "gpt-5.4-mini", "claude-opus-4-8", "gemini-3.1-pro-preview", "grok-4.5", "glm-5.2", "provider-alias"];
  await installTauriMock(page, { mode: "local", populated: true, serverModelOrder: inventory, omittedPoolModels: ["claude-opus-4-8"] });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const open = page.getByRole("button", { name: "Pool member policy: Example compatible API", exact: true });
  await open.click();
  const dialog = page.getByRole("dialog", { name: "Pool member policy", exact: true });
  const group = dialog.locator('[data-model-provider="anthropic"]');
  const model = group.getByRole("switch", { name: "Allow claude-opus-4-8", exact: true });
  await expect(model).toBeVisible();
  await model.uncheck();
  await group.getByRole("button", { name: /^Anthropic/ }).click();
  await dialog.getByRole("searchbox").fill("CLAUDE");
  await expect(model).toBeVisible();
  await expect(dialog.locator(".member-model-group")).toHaveCount(1);
  await dialog.getByRole("searchbox").clear();
  await dialog.getByRole("button", { name: "Save policy", exact: true }).click();
  await expect(dialog).toBeHidden();
  await open.click();
  await expect(model).not.toBeChecked();
  await expect(group.getByRole("button", { name: /^Anthropic/ })).toContainText("0 / 1");
  await expect(dialog.locator('[data-model-provider="openai"] code')).toHaveText(["gpt-5.4", "gpt-5.4-mini"]);
  await expect(dialog.getByText("Claude Opus", { exact: true })).toHaveCount(0);
  await dialog.getByRole("tab", { name: "Pricing", exact: true }).click();
  await expect(dialog.locator(".source-price-group").filter({ hasText: "Anthropic" }).getByRole("textbox", { name: "Input token price for claude-opus-4-8", exact: true })).toBeVisible();
});

async function expectDialogFits(dialog: Locator) {
  const metrics = await dialog.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const scrolls = [...element.querySelectorAll<HTMLElement>("*")].filter((item) =>
      /auto|scroll/.test(getComputedStyle(item).overflowY) && item.scrollHeight > item.clientHeight + 1,
    );
    return {
      fits: rect.left >= 0 && rect.right <= innerWidth && rect.top >= 36 && rect.bottom <= innerHeight,
      horizontal: [...element.querySelectorAll<HTMLElement>(".relay-dialog-body, [role=tabpanel], .member-model-rules li, .source-price-row, .member-editor-setting")].every((item) => item.scrollWidth <= item.clientWidth + 1),
      scrollCount: scrolls.length,
    };
  });
  expect(metrics.fits).toBe(true);
  expect(metrics.horizontal).toBe(true);
  expect(metrics.scrollCount).toBeLessThanOrEqual(1);
}

async function expectPriceInputsFit(dialog: Locator) {
  const fields = await dialog.locator(".source-price-input").evaluateAll((items) => items.map((item) => {
    const field = item.getBoundingClientRect();
    const input = item.querySelector("input")!.getBoundingClientRect();
    const currency = item.querySelector("span")!.getBoundingClientRect();
    return {
      contained: input.top >= field.top && input.bottom <= field.bottom
        && input.left >= currency.right && input.right <= field.right,
      inputOffset: Math.abs((input.top + input.bottom - field.top - field.bottom) / 2),
      currencyOffset: Math.abs((currency.top + currency.bottom - field.top - field.bottom) / 2),
    };
  }));
  expect(fields.length).toBeGreaterThan(0);
  for (const field of fields) {
    expect(field.contained).toBe(true);
    expect(field.inputOffset).toBeLessThanOrEqual(1);
    expect(field.currencyOffset).toBeLessThanOrEqual(1);
  }
}

for (const [width, height] of [[1160, 760], [840, 560], [740, 760], [640, 720], [390, 844]]) {
  for (const theme of ["light", "dark"] as const) {
    test(`member policy dialogs fit ${theme} ${width}x${height}`, async ({ page }) => {
      const inventory = ["gpt-5.4", "gpt-5.4-mini", "claude-opus-4-8", "provider/model-with-a-long-identifier-that-must-wrap-without-hiding-its-switch", ...models];
      await page.setViewportSize({ width, height });
      await installTauriMock(page, {
        mode: "local", locale: "ru", theme, populated: true,
        accountModels: inventory, serverModelOrder: inventory,
        sourceDetectedModelPrices: {
          "gpt-5.4": {
            inputMicroUsdPerMillion: 1_000_000, outputMicroUsdPerMillion: 2_000_000,
            flex: { input: 500_000, output: 1_000_000 },
          },
        },
        sourceProtocolBindings: [
          { wireApi: "responses", adapter: "native", reasoningMode: "disabled", modelIds: inventory.filter((model) => !model.startsWith("claude-")) },
          { wireApi: "messages", adapter: "native", reasoningMode: "disabled", modelIds: ["claude-opus-4-8"] },
        ],
      });
      await page.goto("/");
      await page.getByRole("button", { name: "Пул", exact: true }).click();
      const dialog = page.getByRole("dialog", { name: "Правила участника пула", exact: true });
      for (const [kind, name] of [["account", "Personal Plus"], ["source", "Example compatible API"]]) {
        await page.getByRole("button", { name: `Правила участника пула: ${name}`, exact: true }).click();
        await expect(dialog.getByRole("switch")).toHaveCount(inventory.length);
        await expectDialogFits(dialog);
        await dialog.screenshot({ path: `output/playwright/member-${kind}-${theme}-${width}.png` });
        if (kind === "source") {
          await dialog.getByRole("tab", { name: "Цены", exact: true }).click();
          const cache = dialog.getByRole("textbox", { name: "Цена записи кэша на 1 час для claude-opus-4-8", exact: true });
          await expect(cache).toHaveCount(1);
          await cache.scrollIntoViewIfNeeded();
          await expectDialogFits(dialog);
          await expectPriceInputsFit(dialog);
          const rows = await dialog.locator(".source-price-row").evaluateAll((items) => {
            const tables = [...new Set(items.map((item) => item.closest(".source-price-table")!))];
            return items.map((item) => {
              const table = item.closest(".source-price-table")!;
              const name = item.querySelector(".source-price-model")!.getBoundingClientRect();
              const fields = item.querySelector(".source-price-fields")!.getBoundingClientRect();
              const tier = item.querySelector(".source-price-tier .relay-option-trigger")?.getBoundingClientRect();
              const inputs = [...item.querySelectorAll(".source-price-input")].map((input) => input.getBoundingClientRect());
              const headings = [...table.querySelectorAll(".member-price-grid-head > div > span")].map((heading) => heading.getBoundingClientRect());
              return {
                tableIndex: tables.indexOf(table),
                nameRight: name.right, fieldsLeft: fields.left,
                tierRight: tier?.right,
                centerDelta: Math.abs((name.top + name.bottom - fields.top - fields.bottom) / 2),
                inputTops: inputs.map((input) => input.top),
                inputLefts: inputs.map((input) => input.left),
                headingDeltas: inputs.map((input, index) => Math.abs(input.left - headings[index].left)),
              };
            });
          });
          expect(rows.some((row) => row.tierRight !== undefined)).toBe(true);
          expect(rows.some((row) => row.tierRight === undefined)).toBe(true);
          for (const row of rows) {
            expect(row.nameRight).toBeLessThanOrEqual(row.fieldsLeft);
            if (row.tierRight !== undefined) expect(row.tierRight).toBeLessThanOrEqual(row.fieldsLeft);
            expect(row.centerDelta).toBeLessThanOrEqual(1);
            if (width > 720) {
              expect(Math.max(...row.inputTops) - Math.min(...row.inputTops)).toBeLessThanOrEqual(1);
              expect(Math.max(...row.headingDeltas)).toBeLessThanOrEqual(1);
              const first = rows.find((candidate) => candidate.tableIndex === row.tableIndex)!;
              row.inputLefts.slice(0, 3).forEach((left, index) => expect(Math.abs(left - first.inputLefts[index])).toBeLessThanOrEqual(1));
            }
          }
          await dialog.locator(".member-editor-identity").scrollIntoViewIfNeeded();
          await dialog.screenshot({ path: `output/playwright/member-prices-${theme}-${width}.png` });
          const input = dialog.locator(".source-price-input input").first();
          await input.fill("12.75");
          await expect(input).toBeFocused();
          await expect(input).toHaveValue("12.75");
          await expect(input).toHaveCSS("outline-style", "none");
          await page.keyboard.press("Tab");
          await page.keyboard.press("Shift+Tab");
          await expect(input).toBeFocused();
          await expectPriceInputsFit(dialog);
          await expect(input).toHaveCSS("text-align", "right");
          await expect(input).toHaveCSS("outline-style", "solid");
          await expect(input).toHaveCSS("outline-width", "2px");
          await expect(input).toHaveCSS("border-width", "0px");
          await expect(input).toHaveCSS("box-shadow", "none");
          await expect(dialog.locator(".source-price-input").first()).toHaveCSS("box-shadow", "none");
          await dialog.screenshot({ path: `output/playwright/member-prices-focused-${theme}-${width}.png` });
          const focusedBorder = await input.evaluate((element) => getComputedStyle(element.parentElement!).borderColor);
          await input.fill("1324134314");
          await expect(input).toHaveAttribute("aria-invalid", "true");
          await expectPriceInputsFit(dialog);
          await expect(dialog.locator(".source-price-input").first()).not.toHaveCSS("border-color", focusedBorder);
          await dialog.screenshot({ path: `output/playwright/member-prices-invalid-${theme}-${width}.png` });
        }
        await dialog.getByRole("tab", { name: "Настройки", exact: true }).click();
        await expectDialogFits(dialog);
        await dialog.screenshot({ path: `output/playwright/member-settings-${kind}-${theme}-${width}.png` });
        await dialog.getByRole("button", { name: "Отмена", exact: true }).click();
      }
    });
  }
}
