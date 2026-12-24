import { expect, test, type Page } from "../../support/bun-playwright";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

async function openRules(page: Page, locale: "en" | "ru") {
  await page.goto("/");
  await page.getByRole("button", { name: locale === "ru" ? "Пул" : "Pool", exact: true }).click();
  await page.getByRole("tab", { name: locale === "ru" ? "Правила моделей" : "Model Rules", exact: true }).click();
}

async function mutationCommands(page: Page) {
  return page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.map(({ command }) => command).filter((command) => /^(set_|refresh_|probe_)/.test(command)));
}

for (const locale of ["ru", "en"] as const) {
  for (const width of [320, 1160]) {
    test(`models without published levels have no reasoning action in ${locale} at ${width}px`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 844 });
      await installTauriMock(page, {
        mode: "local", populated: true, locale, theme: width === 320 ? "light" : "dark",
        serverModelOrder: ["synthetic-unknown", "synthetic-toggle", "synthetic-budget", "synthetic-adaptive", "synthetic-supported", "synthetic-unsupported", "synthetic-mismatch"],
        modelMetadata: {
          "synthetic-toggle": { catalogReasoningMethod: "toggle" },
          "synthetic-budget": { catalogReasoningMethod: "budget_tokens" },
          "synthetic-adaptive": { catalogReasoningMethod: "adaptive" },
          "synthetic-supported": { catalogReasoning: true },
          "synthetic-unsupported": { catalogReasoning: false },
          "synthetic-mismatch": { catalogReasoning: true, catalogReasoningEffortLevels: ["low", "high"] },
        },
      });
      await openRules(page, locale);
      const before = await mutationCommands(page);
      for (const suffix of ["unknown", "toggle", "budget", "adaptive", "supported", "unsupported", "mismatch"]) {
        const row = page.locator(`[data-model-id="synthetic-${suffix}"]`);
        await expect(row).toBeVisible();
        await expect(row.locator("[data-model-reasoning-edit]")).toHaveCount(0);
        await expect(row.locator('[data-setting="reasoning"]')).toHaveCount(0);
        await expect(row.locator("[data-model-profile-edit]")).toBeVisible();
        await expect(row.locator("[data-model-toggle]")).toBeChecked();
      }
      await expect(page.getByRole("dialog")).toHaveCount(0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath("models-without-levels.png"), animations: "disabled" });
      expect(await mutationCommands(page)).toEqual(before);
    });
  }
}

async function savedProfile(page: Page) {
  return page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { profile: unknown } }>;
  }).__TAURI_TEST_INVOKES__.findLast(call => call.command === "set_local_model_profile")?.args.profile);
}

test("an effort reference never invents token budgets, even on a Messages bridge", async ({ page }) => {
  const id = "deepseek-v4.1-flash-1214-uncensored";
  await page.setViewportSize({ width: 390, height: 844 });
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "ru", theme: "dark", serverModelOrder: [id],
    sourceProtocolBindings: [{ wireApi: "responses", adapter: "responses_to_messages", reasoningMode: "adaptive", modelIds: [id] }],
  });
  await openRules(page, "ru");
  const edit = page.locator(`[data-model-profile-edit="${id}"]`);
  await edit.click();
  const dialog = page.getByRole("dialog");
  const save = dialog.getByRole("button", { name: "Сохранить" });
  await expect(save).toBeDisabled();
  await expect(dialog.getByRole("button", { name: /^Источник:/ })).toHaveCount(0);
  await expect(dialog.getByText(/Веб-поиск|Группа в списке|инструмент|Вызов функций|Параллельные вызовы/i)).toHaveCount(0);
  const search = dialog.getByRole("searchbox");
  const hint = dialog.getByRole("button", { name: /DeepSeek V4.1 Flash 1214/ });
  await expect(hint).toBeVisible();
  await expect(search).toHaveValue("");
  await expect(save).toBeDisabled();
  await search.fill("lab");
  await expect(hint).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "lab/reasoner" })).toBeVisible();
  await search.clear();
  await expect(hint).toBeVisible();
  await search.press("ArrowDown");
  await expect(hint).toBeFocused();
  await hint.press("Enter");
  await expect(dialog.getByText("Низкое · Высокое · Максимальное")).toBeVisible();
  await expect(dialog.getByRole("searchbox")).toHaveCount(0);
  await expect(dialog.getByRole("spinbutton")).toHaveCount(0);
  expect(await dialog.evaluate(el => el.clientHeight)).toBeLessThan(360);
  await save.click();
  await expect(dialog).toHaveCount(0);
  expect(await savedProfile(page)).toEqual({
    publisher: "deepseek", api: { budgets: {} }, subscriptions: {},
    sources: { source_synthetic: { reference: "deepseek/deepseek-flash", budgets: {} } },
  });
  await edit.click();
  await expect(dialog.getByText("Низкое · Высокое · Максимальное")).toBeVisible();
  await expect(dialog.getByRole("checkbox")).toHaveCount(0);
  await expect(dialog.getByRole("spinbutton")).toHaveCount(0);
  await dialog.getByRole("button", { name: "Убрать привязку" }).click();
  await expect(hint).toBeVisible();
  await save.click();
  await expect(dialog).toHaveCount(0);
  expect(await savedProfile(page)).toMatchObject({ publisher: null, sources: {} });
});

test("one manual token value uses the reference range without inventing effort levels", async ({ page }) => {
  const id = "budget-alias";
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "ru", theme: "dark", serverModelOrder: [id],
    sourceProtocolBindings: [{ wireApi: "responses", adapter: "responses_to_messages", reasoningMode: "adaptive", modelIds: [id] }],
  });
  await openRules(page, "ru");
  const edit = page.locator(`[data-model-profile-edit="${id}"]`);
  const dialog = page.getByRole("dialog");
  const save = dialog.getByRole("button", { name: "Сохранить" });
  await edit.click();
  const input = dialog.getByRole("spinbutton", { name: "Токены на размышление" });
  await expect(input).toHaveCount(0);
  await dialog.getByRole("searchbox").fill("lab");
  await dialog.getByRole("button", { name: "lab/reasoner" }).click();
  await expect(input).toHaveValue("");
  await expect(input).toHaveAttribute("placeholder", "5657");
  await expect(input).toHaveAttribute("min", "1397");
  await expect(input).toHaveAttribute("max", "17431");
  await input.fill("1396");
  await expect(save).toBeDisabled();
  await expect(dialog.getByRole("alert")).toBeVisible();
  await input.fill("17432");
  await expect(save).toBeDisabled();
  await input.fill("5000.5");
  await expect(save).toBeDisabled();
  await input.fill("17431");
  await page.setViewportSize({ width: 320, height: 720 });
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await save.click();
  await expect(dialog).toHaveCount(0);
  expect(await savedProfile(page)).toEqual({
    publisher: "lab", api: { budgets: {} }, subscriptions: {},
    sources: { source_synthetic: { reference: "lab/reasoner", budgetTokens: 17431, budgets: {} } },
  });
  await edit.click();
  await expect(input).toHaveValue("17431");
  await input.fill("");
  await save.click();
  await expect(dialog).toHaveCount(0);
  expect(await savedProfile(page)).toMatchObject({
    sources: { source_synthetic: { reference: "lab/reasoner", budgetTokens: null } },
  });
});

test("direct model with no published maximum keeps an open upper bound", async ({ page }) => {
  const id = "budget-direct";
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "ru", serverModelOrder: [id],
    modelBudgets: { [id]: { messages: { min: 1739, max: null, default: null }, gemini: null } },
    sourceProtocolBindings: [{ wireApi: "responses", adapter: "responses_to_messages", reasoningMode: "adaptive", modelIds: [id] }],
  });
  await openRules(page, "ru");
  await page.locator(`[data-model-profile-edit="${id}"]`).click();
  const dialog = page.getByRole("dialog");
  const input = dialog.getByRole("spinbutton");
  await expect(input).toHaveAttribute("min", "1739");
  await expect(input).not.toHaveAttribute("max");
  await expect(input).toHaveAttribute("placeholder", "Авто");
  await input.fill("2271");
  await dialog.getByRole("searchbox").fill("deepseek");
  await dialog.getByRole("button", { name: /deepseek\/deepseek-flash/ }).click();
  await expect(input).toHaveCount(0);
  await dialog.getByRole("button", { name: "Убрать привязку" }).click();
  await expect(input).toHaveValue("");
});

test("Gemini zero is an explicit token choice, not an empty field", async ({ page }) => {
  const id = "budget-zero";
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "ru", serverModelOrder: [id],
    modelBudgets: { [id]: { gemini: { min: 0, max: 24576, default: null }, messages: null } },
    sourceProtocolBindings: [{ wireApi: "responses", adapter: "responses_to_gemini", modelIds: [id] }],
  });
  await openRules(page, "ru");
  const edit = page.locator(`[data-model-profile-edit="${id}"]`);
  await edit.click();
  const dialog = page.getByRole("dialog");
  const input = dialog.getByRole("spinbutton");
  await input.fill("0");
  await dialog.getByRole("button", { name: "Сохранить" }).click();
  await expect(dialog).toHaveCount(0);
  expect(await savedProfile(page)).toMatchObject({ sources: { source_synthetic: { budgetTokens: 0 } } });
  await edit.click();
  await expect(input).toHaveValue("0");
});

test("an API source can unlink and then restore the shared catalog model", async ({ page }) => {
  const id = "test-alias";
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "ru", theme: "light", sourceCount: 2, serverModelOrder: [id],
  });
  await openRules(page, "ru");
  await page.locator(`[data-model-profile-edit="${id}"]`).click();
  const dialog = page.getByRole("dialog");
  const search = dialog.getByRole("searchbox");
  await search.fill("deepseek");
  await expect(dialog.getByRole("button", { name: /deepseek\/deepseek-flash/ })).toBeVisible();
  await search.press("Enter");
  await expect(dialog.getByRole("checkbox", { name: /Бюджет/ })).toHaveCount(0);
  await dialog.getByRole("button", { name: /^Источник:/ }).click();
  await page.getByRole("option", { name: "Example compatible API", exact: true }).click();
  await dialog.getByRole("button", { name: "Убрать привязку" }).click();
  await expect(search).toBeVisible();
  await search.fill("lab");
  await expect(dialog.getByRole("button", { name: "lab/reasoner" })).toBeVisible();
  await dialog.getByRole("button", { name: "Сбросить" }).click();
  await expect(dialog.getByText("DeepSeek V4.1 Flash 1214", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Убрать привязку" }).click();
  await expect(search).toHaveValue("");
  await expect(dialog.getByRole("button", { name: "lab/reasoner" })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Сбросить" }).click();
  await dialog.getByRole("button", { name: "Сохранить" }).click();
  await expect(dialog).toHaveCount(0);
  expect(await savedProfile(page)).toEqual({
    publisher: "deepseek", api: { reference: "deepseek/deepseek-flash", budgets: {} }, sources: {}, subscriptions: {},
  });
});

test("subscription-only models offer just the published reasoning levels", async ({ page }) => {
  const id = "gpt-6.3-astra";
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "ru", accountModels: [id], serverModelOrder: [],
    modelReasoning: { [id]: ["low", "high"] },
  });
  await openRules(page, "ru");
  await page.locator(`[data-model-reasoning-edit="${id}"]`).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("checkbox")).toHaveCount(2);
  await expect(dialog.locator("[data-model-profile-edit]")).toHaveCount(0);
});

test("reasoning settings omit diagnostics and preserve a saved empty policy", async ({ page }, testInfo) => {
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "en", theme: "dark",
    serverModelOrder: ["synthetic-known", "gpt-image-synthetic"],
    modelReasoning: { "synthetic-known": ["low", "high"] },
    modelMetadata: {
      "synthetic-known": {
        catalogReasoning: true, catalogReasoningMethod: "effort", catalogSourceModelId: "synthetic/known",
        catalogReasoningEffortLevels: ["low", "high"],
        catalogCapabilities: { reasoningSource: "models_dev", reasoningEffortLevels: ["low", "high"], reasoningModes: [], serviceTiers: [], inputModalities: ["text"], outputModalities: ["text"] },
      },
    },
  });
  await openRules(page, "en");
  await expect(page.locator('[data-model-id="gpt-image-synthetic"] [data-setting="reasoning"]')).toHaveCount(0);
  const before = await mutationCommands(page);
  await page.locator('[data-model-id="synthetic-known"] [data-model-reasoning-edit]').click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("checkbox")).toHaveCount(2);
  await expect(dialog.locator("details, dl")).toHaveCount(0);
  await expect(dialog.getByText("Diagnostics", { exact: true })).toHaveCount(0);
  await expect(dialog.getByText("models_dev", { exact: true })).toHaveCount(0);
  await expect(dialog.getByText("synthetic/known", { exact: true })).toHaveCount(0);
  expect(await mutationCommands(page)).toEqual(before);
  await dialog.getByRole("checkbox", { name: "Low", exact: true }).click();
  await dialog.getByRole("checkbox", { name: "High", exact: true }).click();
  for (const option of await dialog.getByRole("checkbox").all()) await expect(option).not.toBeChecked();
  await dialog.screenshot({ path: testInfo.outputPath("policy.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await page.locator('[data-model-id="synthetic-known"] [data-model-reasoning-edit]').click();
  for (const option of await dialog.getByRole("checkbox").all()) await expect(option).not.toBeChecked();
});

test("Astra pool rules show and save only the five fixed efforts", async ({ page }, testInfo) => {
  const id = "gpt-6.3-astra";
  const fixed = ["low", "medium", "high", "xhigh", "max"];
  await installTauriMock(page, {
    mode: "local", populated: true, locale: "ru", theme: "dark",
    serverModelOrder: [id], modelReasoning: { [id]: fixed },
    modelMetadata: { [id]: { catalogName: "GPT-6.3 Astra" } },
  });
  await openRules(page, "ru");
  const open = page.locator(`[data-model-id="${id}"] [data-model-reasoning-edit]`);
  await open.click();
  const dialog = page.getByRole("dialog");
  const options = dialog.getByRole("checkbox");
  await expect(dialog.locator(".model-reasoning-model")).toHaveText("GPT-6.3 Astra");
  await expect(options).toHaveText(["Низкое", "Среднее", "Высокое", "Очень высокое", "Максимальное"]);
  const max = dialog.getByRole("checkbox", { name: "Максимальное", exact: true });
  await max.click();
  await expect(max).not.toBeChecked();
  await max.click();
  await expect.poll(() => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { allowedLevels?: string[] } } }>;
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === "set_local_model_reasoning")
    .map(call => call.args.input?.allowedLevels))).toEqual([fixed.slice(0, -1), fixed]);
  await page.keyboard.press("Escape");
  await open.click();
  for (const option of await options.all()) await expect(option).toBeChecked();
  await dialog.screenshot({ path: testInfo.outputPath("astra-pool.png"), animations: "disabled" });
});

test("open reasoning settings follow new metadata without reopening or saving policy", async ({ page }) => {
  await installTauriMock(page, { mode: "local", populated: true, locale: "en", serverModelOrder: ["synthetic-refresh"], modelReasoning: { "synthetic-refresh": ["low", "high"] } });
  await openRules(page, "en");
  await page.locator('[data-model-id="synthetic-refresh"] [data-model-reasoning-edit]').click();
  const dialog = page.getByRole("dialog");
  for (const option of await dialog.getByRole("checkbox").all()) await expect(option).toBeChecked();
  const before = await mutationCommands(page);
  // The mock IPC delivers a newer synthetic snapshot through the normal event path.
  await page.evaluate(() => {
    const tauri = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    tauri.invoke = async (command, args) => {
      const result = await invoke(command, args);
      if (command === "get_local_runtime_state") {
        const runtime = result as { gateway: { models: Array<{ id: string }> } };
        const model = runtime.gateway.models.find((model) => model.id === "synthetic-refresh");
        Object.assign(model!, {
          catalogReasoning: true, catalogReasoningMethod: "effort", catalogReasoningEffortLevels: ["low", "high"],
          catalogSourceModelId: "synthetic/refresh", reasoningSupportedLevels: ["low", "high"],
          reasoningAllowedLevels: ["high"], reasoningLevels: ["high"], reasoningConfigurable: false,
        });
      }
      return result;
    };
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(dialog.getByRole("checkbox")).toHaveCount(2);
  await expect(dialog.getByRole("checkbox", { name: "High", exact: true })).toBeChecked();
  await expect(dialog.getByRole("checkbox", { name: "Low", exact: true })).not.toBeChecked();
  for (const option of await dialog.getByRole("checkbox").all()) await expect(option).toBeDisabled();
  await expect(dialog.locator("details, dl")).toHaveCount(0);
  await expect(dialog.getByText("synthetic/refresh", { exact: true })).toHaveCount(0);
  expect(await mutationCommands(page)).toEqual(before);
});
