import { expect, test, type Page } from "../../support/bun-playwright";
import { checkUnavailableAutomation } from "@shared/test-fixtures/accountActions";
import { editSource } from "../source-actions";
import { installTauriMock } from "../tauri-mock";

function lastAutomationArgs(page: Page, command: string) {
  return page.evaluate((target) => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { taskId?: string; enabled?: boolean; input?: Record<string, unknown> } }>;
  }).__TAURI_TEST_INVOKES__.findLast((call) => call.command === target)?.args, command);
}

test("automation editor only saves executable local configurations", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, accountCount: 3 });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Automations" }).click();
  await page.getByRole("button", { name: "Edit" }).click();

  const dialog = page.getByRole("dialog", { name: "Edit automation" });
  const save = dialog.getByRole("button", { name: "Save" });
  await dialog.getByRole("button", { name: /^Accounts:/ }).click();
  await expect(page.locator('[role="option"][data-value="tags"]')).toHaveCount(0);
  await page.locator('[role="option"][data-value="account_ids"]').click();
  await expect(save).toBeDisabled();

  await dialog.getByLabel("Personal Plus").check();
  await dialog.getByLabel("Backup account").check();
  await dialog.getByRole("button", { name: /^Model:/ }).click();
  await expect(page.locator('[role="option"][data-value="gpt-5.4-mini"]')).toHaveCount(1);
  await expect(page.locator('[role="option"][data-value="gpt-5.4"]')).toHaveCount(0);
  await expect(page.locator('[role="option"][data-value="o3"]')).toHaveCount(0);
  await page.locator('[role="option"][data-value="gpt-5.4-mini"]').click();

  await expect(dialog.getByRole("button", { name: "Manual" })).toHaveCount(0);
  await save.click();

  const args = await lastAutomationArgs(page, "update_quota_wake_automation");
  expect(args?.input).toEqual({
    enabled: true,
    accountSelector: { kind: "account_ids", values: ["account_synthetic", "account_synthetic_3"] },
    modelPolicy: { kind: "explicit", value: "gpt-5.4-mini" },
    trigger: { kind: "quota_full" },
    weeklyResetRemainingBasisPoints: null,
    jitterSeconds: 0,
    maxAttemptsPerCycle: 1,
  });
});

test("changing a rule to weekly reset sends only editable settings", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Automations" }).click();
  await page.getByRole("button", { name: "Edit" }).click();

  const dialog = page.getByRole("dialog", { name: "Edit automation" });
  await dialog.getByText("Reset weekly quota", { exact: true }).click();
  await expect(dialog.getByRole("textbox")).toHaveCount(0);
  await expect(dialog.getByText("Automatic", { exact: true })).toHaveCount(0);
  await expect(dialog.getByRole("group", { name: "Run" })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: /^Model:/ })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Save", exact: true }).click();

  const args = await lastAutomationArgs(page, "update_quota_wake_automation");
  expect(args?.input).toEqual({
    enabled: true,
    accountSelector: { kind: "all_eligible" },
    trigger: { kind: "weekly" },
    modelPolicy: { kind: "lightest_supported" },
    weeklyResetRemainingBasisPoints: null,
    jitterSeconds: 0,
    maxAttemptsPerCycle: 1,
  });
  await expect(page.getByRole("table", { name: "Automations" }).getByText("Reset weekly quota", { exact: true })).toBeVisible();
});

test("automatic model selection without any usable model warns in both list and editor", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, accountModels: [] });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Automations" }).click();
  await checkUnavailableAutomation(page.getByRole("table", { name: "Automations" }), {
    edit: "Edit", save: "Save", warning: "No pool model is available.",
  }, expect);
});

test("automation rule keeps an unavailable model warning visible without hovering", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true,
    automation: { modelPolicy: { kind: "explicit", value: "missing-model" } },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Automations" }).click();
  const table = page.getByRole("table", { name: "Automations" });
  await expect(table.getByText("missing-model · unavailable", { exact: true })).toBeVisible();
});

test("automation uses the action label and keeps its identity and enabled state after edits", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Automations" }).click();
  await page.getByRole("button", { name: "Add automation", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Add automation" });
  await expect(dialog.getByRole("textbox")).toHaveCount(0);
  await expect(dialog.getByRole("radio", { name: "Start quota countdown", exact: true })).toBeChecked();
  await dialog.getByRole("radio", { name: "Start quota countdown", exact: true }).press("ArrowRight");
  const weeklyAction = dialog.getByRole("radio", { name: "Reset weekly quota", exact: true });
  await expect(weeklyAction).toBeChecked();
  await expect(weeklyAction).toHaveAccessibleDescription(/saved reset credit/);
  await expect(dialog.getByRole("button", { name: /^Model:/ })).toHaveCount(0);
  await dialog.getByText("Start quota countdown", { exact: true }).click();
  await expect(dialog.getByRole("button", { name: /^Model:/ })).toBeVisible();
  await dialog.getByText("Reset weekly quota", { exact: true }).click();
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  const created = await lastAutomationArgs(page, "create_quota_wake_automation");
  expect(created?.input).toMatchObject({ trigger: { kind: "weekly" } });
  expect(created?.input).not.toHaveProperty("name");

  const table = page.getByRole("table", { name: "Automations" });
  const row = table.getByRole("row").filter({ hasText: "Reset weekly quota" });
  const label = row.getByText("Reset weekly quota", { exact: true });
  await label.hover();
  await expect(page.getByRole("tooltip")).toContainText("saved reset credit");
  await expect(page.getByPlaceholder("Search", { exact: true })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Refresh", exact: true })).toHaveCount(0);
  const enabled = row.getByRole("checkbox", { name: "Enabled · Reset weekly quota", exact: true });
  await enabled.uncheck();
  await expect(enabled).not.toBeChecked();
  await expect(enabled).toHaveAttribute("aria-busy", "false");
  expect(await lastAutomationArgs(page, "set_quota_wake_automation_enabled")).toMatchObject({
    taskId: "wake_created_1", enabled: false,
  });
  await row.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "Edit automation" });
  await editor.getByText("Start quota countdown", { exact: true }).click();
  await expect(editor.getByRole("textbox")).toHaveCount(0);
  await editor.getByRole("button", { name: "Save", exact: true }).click();
  const updated = await lastAutomationArgs(page, "update_quota_wake_automation");
  expect(updated).toMatchObject({
    taskId: "wake_created_1", input: { enabled: false, trigger: { kind: "quota_full" } },
  });
  expect(updated?.input).not.toHaveProperty("name");
  const countdownRows = table.getByText("Start quota countdown", { exact: true });
  await expect(countdownRows).toHaveCount(2);
  const toggles = table.getByRole("checkbox", { name: "Enabled · Start quota countdown", exact: true });
  await expect(toggles.first()).toBeChecked();
  await expect(toggles.last()).not.toBeChecked();
});

for (const mode of ["local"] as const) {
  test(`automation rules and editor stay consistent without a toolbar in ${mode} mode`, async ({ page }) => {
    await installTauriMock(page, {
      mode, locale: "ru", populated: true,
      automation: { trigger: { kind: "weekly" }, windowKinds: ["secondary"] },
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("tab", { name: "Источники API", exact: true }).click();
    await page.getByPlaceholder("Поиск", { exact: true }).fill("no matching source");
    await page.getByRole("tab", { name: "Автоматизация", exact: true }).click();
    const table = page.getByRole("table", { name: "Автоматизация" });
    const rule = table.getByText("Сбросить недельную квоту", { exact: true });
    await expect(rule).toBeVisible();
    await rule.hover();
    await expect(page.getByRole("tooltip")).toContainText("Лимит на 5 часов сброс не запускает.");
    await expect(table.locator("time")).toHaveCount(0);
    await expect(page.getByPlaceholder("Поиск", { exact: true })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Обновить", exact: true })).toHaveCount(0);
    await expect(table.locator("tbody").getByRole("row")).toHaveCount(1);
    await page.getByRole("button", { name: "Изменить", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Изменить автоматизацию" });
    await expect(dialog.getByRole("textbox")).toHaveCount(0);
    await expect(dialog.getByRole("radio", { name: "Сбросить недельную квоту", exact: true })).toBeChecked();
    await dialog.getByRole("button", { name: "Сохранить", exact: true }).click();
    const saved = await lastAutomationArgs(page, "update_quota_wake_automation");
    expect(saved?.input).toMatchObject({ trigger: { kind: "weekly" } });
    expect(saved?.input).not.toHaveProperty("name");
    await expect(table.getByText("Сбросить недельную квоту", { exact: true })).toBeVisible();
  });
}


for (const mode of ["local"] as const) {
  test(`API source usage keeps source diagnostics in ${mode} mode`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true, usageCandidateKind: "source", diagnosticDebug: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Usage", exact: true }).click();
    await page.getByRole("button", { name: new RegExp(`Request details: req_synthetic_${mode}`) }).click();
    const dialog = page.getByRole("dialog", { name: "Request details" });
    await expect(dialog).toContainText("Example compatible API");
    await dialog.locator(".request-technical-details > summary").click();
    await expect(dialog.getByRole("button", { name: "Copy request ID", exact: true })).toBeVisible();
    await expect(dialog.getByText("Quota at selection", { exact: true })).toHaveCount(0);
  });

  const model = "provider/model";
  for (const routed of [model, `zenith/${Buffer.from(model).toString("base64url")}`]) {
    test(`usage distinguishes the client alias from ${routed} in ${mode} mode`, async ({ page }) => {
      await installTauriMock(page, {
        mode, locale: "en", populated: true,
        usageRequestedModel: "public-alias", usageResolvedModel: routed,
      });
      await page.goto("/");
      await page.getByRole("button", { name: "Usage", exact: true }).click();
      await page.getByRole("button", { name: `Request details: req_synthetic_${mode}`, exact: true }).click();
      const dialog = page.getByRole("dialog", { name: "Request details" });
      await expect(dialog.getByRole("heading", { name: model, exact: true })).toBeVisible();
      const details = dialog.locator(".request-technical-details");
      await details.locator("summary").click();
      await expect(details.getByText("Requested model", { exact: true })).toBeVisible();
      await expect(details.getByText("public-alias", { exact: true })).toBeVisible();
      const sent = details.getByText("Sent to source", { exact: true });
      if (routed === model) {
        await expect(sent).toHaveCount(0);
        await expect(details.getByText(routed, { exact: true })).toHaveCount(0);
      } else {
        await expect(sent).toBeVisible();
        await expect(details.getByText(routed, { exact: true })).toBeVisible();
      }
    });
  }
}

for (const mode of ["local"] as const) {
  test(`${mode} keeps transport tied to sign-in and reports it in usage`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true, basisPointsAvailable: true, usageEndpointKind: "excel_basis_points" });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await expect(page.getByRole("tab", { name: "Accounts", exact: true })).toHaveAttribute("aria-selected", "true");
    await expect(page.locator(".account-transport-badge")).toHaveCount(0);
    const transport = page.getByRole("checkbox", { name: "Use Basis Points" });
    await expect(transport).toHaveCount(0);

    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.locator('.pool-member-card .account-transport-badge')).toHaveCount(0);
    await expect(page.locator(".pool-controls").getByRole("checkbox")).toHaveAccessibleName("Select all pool members");
    await expect(transport).toHaveCount(0);
    await page.getByRole("radio", { name: "Fast", exact: true }).click();
    await expect(page.getByRole("radio", { name: "Fast", exact: true })).toBeEnabled();
    await page.getByRole("button", { name: "Access", exact: true }).click();
    await expect(transport).toHaveCount(0);
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.getByRole("radio", { name: "Fast", exact: true })).toBeChecked();
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await expect(page.getByRole("tab", { name: "Accounts", exact: true })).toHaveAttribute("aria-selected", "true");
    await expect(transport).toHaveCount(0);
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    await expect(transport).toHaveCount(0);
    await page.getByRole("button", { name: "Access", exact: true }).click();
    await expect(transport).toHaveCount(0);
    const updates = await page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { basisPointsEnabled?: boolean; payload?: Record<string, unknown> } } }>;
    }).__TAURI_TEST_INVOKES__.flatMap(({ command, args }) => {
      const input = command === "update_local_routing" ? args.input : undefined;
      return typeof input?.basisPointsEnabled === "boolean" ? [input] : [];
    }));
    expect(updates).toEqual([]);

    await page.getByRole("button", { name: "Usage", exact: true }).click();
    await page.getByRole("button", { name: new RegExp(`Request details: req_synthetic_${mode}`) }).click();
    const details = page.getByRole("dialog", { name: "Request details" });
    await details.locator(".request-technical-details > summary").click();
    await expect(details.locator(".request-details-parameters")).toContainText("HTTP");
    await expect(details).not.toContainText("excel_basis_points");
  });
}

test("API pricing shows cache-write TTL fields for Messages routes without inventing other prices", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local",
    locale: "en",
    populated: true,
    mixedModels: true,
    sourceProtocolBindings: [
      { wireApi: "responses", adapter: "native", reasoningMode: "disabled", modelIds: ["gpt-5.4", "gemini-3.1-pro-preview", "grok-4.5", "glm-5.2", "private-model"] },
      { wireApi: "messages", adapter: "native", reasoningMode: "disabled", modelIds: ["claude-opus-4-8"] },
    ],
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources" }).click();
  await editSource(page.locator(".source-card").filter({ hasText: "Example compatible API" }));
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Pricing" }).click();
  await expect(dialog.locator(".source-price-group > summary")).toHaveText([
    "OpenAIModels: 1",
    "AnthropicModels: 1",
    "GoogleModels: 1",
    "xAIModels: 1",
    "Z.aiModels: 1",
    "OtherModels: 1",
  ]);

  await dialog.locator(".source-price-group > summary").filter({ hasText: "OpenAI" }).click();
  await expect(dialog.getByRole("textbox", { name: /cache write price for gpt-5.4/i })).toHaveCount(0);
  await dialog.locator(".source-price-group > summary").filter({ hasText: "Anthropic" }).click();
  await dialog.getByRole("textbox", { name: "Input token price for claude-opus-4-8", exact: true }).fill("1.4");
  await dialog.getByRole("textbox", { name: "Output token price for claude-opus-4-8", exact: true }).fill("7");
  await dialog.getByRole("textbox", { name: "Cached input token price for claude-opus-4-8", exact: true }).fill("1.6");
  await dialog.getByRole("textbox", { name: "5-minute cache write price for claude-opus-4-8" }).fill("2.1");
  await dialog.getByRole("textbox", { name: "1-hour cache write price for claude-opus-4-8" }).fill("4.2");
  await dialog.getByRole("button", { name: "Save" }).click();

  await expect.poll(() => page.evaluate(() => {
    const call = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { modelPriceOverrides?: Record<string, unknown> } } }> }).__TAURI_TEST_INVOKES__.findLast((item) => item.command === "update_local_source");
    return call?.args.input?.modelPriceOverrides?.["claude-opus-4-8"];
  })).toEqual({ inputMicroUsdPerMillion: 1_400_000, outputMicroUsdPerMillion: 7_000_000, cachedInputMicroUsdPerMillion: 1_600_000, cacheWrite5mMicroUsdPerMillion: 2_100_000, cacheWrite1hMicroUsdPerMillion: 4_200_000 });
});

test("explicit cache-write prices remain visible without a Messages route", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local",
    locale: "en",
    populated: true,
    serverModelOrder: ["gpt-5.4", "claude-opus-4-8", "claude-no-cache"],
    modelMetadata: {
      "claude-no-cache": { catalogProvider: "anthropic", catalogFamily: "claude", catalogName: "Claude no cache" },
    },
    sourceProtocolBindings: [{ wireApi: "responses", adapter: "native", reasoningMode: "disabled", modelIds: ["gpt-5.4", "claude-opus-4-8", "claude-no-cache"] }],
    sourceDetectedModelPrices: {
      "gpt-5.4": {
        inputMicroUsdPerMillion: 1_000_000,
        outputMicroUsdPerMillion: 3_000_000,
        cacheWrite30mMicroUsdPerMillion: 0,
        cacheWrite12hMicroUsdPerMillion: 2_750_000,
      },
      "claude-opus-4-8": {
        inputMicroUsdPerMillion: 1_400_000,
        outputMicroUsdPerMillion: 7_000_000,
        cacheWrite5mMicroUsdPerMillion: 2_100_000,
        cacheWrite1hMicroUsdPerMillion: 4_200_000,
      },
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources" }).click();
  await editSource(page.locator(".source-card").filter({ hasText: "Example compatible API" }));
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Pricing" }).click();
  await dialog.locator(".source-price-group > summary").filter({ hasText: "Anthropic" }).click();
  const group = dialog.locator(".source-price-group").filter({ hasText: "Anthropic" });
  await expect(group.getByRole("textbox", { name: "5-minute cache write price for claude-opus-4-8" })).toHaveAttribute("placeholder", "2.1");
  await expect(group.getByRole("textbox", { name: "1-hour cache write price for claude-opus-4-8" })).toHaveAttribute("placeholder", "4.2");
  await expect(group.getByRole("textbox", { name: "Cached input token price for claude-opus-4-8" })).toHaveAttribute("placeholder", "—");
  await expect(group.getByRole("textbox", { name: /cache write price for claude-no-cache/i })).toHaveCount(0);
  await expect(group.locator(".source-price-row").filter({ hasText: "claude-no-cache" }).locator(".source-price-empty")).toHaveCount(2);
  const openai = dialog.locator(".source-price-group").filter({ hasText: "OpenAI" });
  await openai.locator("summary").click();
  await expect(openai.getByRole("textbox", { name: "30-minute cache write price for gpt-5.4" })).toHaveAttribute("placeholder", "0");
  await expect(openai.getByRole("textbox", { name: "12-hour cache write price for gpt-5.4" })).toHaveAttribute("placeholder", "2.75");
  await expect(openai.getByRole("textbox", { name: /^(5-minute|1-hour) cache write/ })).toHaveCount(0);
  await dialog.screenshot({ path: "output/playwright/source-cache-write-prices-light.png" });
  await page.setViewportSize({ width: 390, height: 844 });
  expect(await dialog.locator(".relay-dialog-body").evaluate((body) => body.scrollWidth <= body.clientWidth)).toBe(true);
});

test("generic cache-write price does not invent a retention window", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local",
    locale: "en",
    populated: true,
    serverModelOrder: ["gpt-5.4", "gpt-5.6-luna", "claude-opus-4-8"],
    modelMetadata: {
      "gpt-5.6-luna": { catalogProvider: "openai", catalogFamily: "gpt", catalogName: "GPT-5.6 Luna" },
    },
    sourceDetectedModelPrices: {
      "gpt-5.6-luna": {
        inputMicroUsdPerMillion: 200_000,
        outputMicroUsdPerMillion: 1_200_000,
        cachedInputMicroUsdPerMillion: 20_000,
        cacheWriteMicroUsdPerMillion: 250_000,
      },
      "claude-opus-4-8": {
        inputMicroUsdPerMillion: 1_400_000,
        outputMicroUsdPerMillion: 7_000_000,
        cacheWrite5mMicroUsdPerMillion: 2_100_000,
        cacheWrite1hMicroUsdPerMillion: 4_200_000,
      },
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources" }).click();
  await editSource(page.locator(".source-card").filter({ hasText: "Example compatible API" }));
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Pricing" }).click();

  const openai = dialog.locator(".source-price-group").filter({ hasText: "OpenAI" });
  await openai.locator("summary").click();
  await expect(openai.locator(".member-price-grid-head")).toContainText("Cache write");
  await expect(openai.locator(".member-price-grid-head")).not.toContainText("30 min");
  await expect(openai.locator(".member-price-grid-head")).not.toContainText("5 min");
  await expect(openai.locator(".member-price-grid-head")).not.toContainText("1 hr");
  await expect(openai.getByRole("textbox", { name: "Cache write price for gpt-5.6-luna", exact: true })).toHaveAttribute("placeholder", "0.25");
  await expect(openai.getByRole("textbox", { name: /(?:5-minute|30-minute|1-hour) cache write price/i })).toHaveCount(0);
  await expect(openai.getByRole("textbox", { name: /cache write price for gpt-5.4/i })).toHaveCount(0);
  await expect(openai.locator(".source-price-row").filter({ hasText: "gpt-5.4" }).locator(".source-price-empty")).toHaveCount(1);

  const anthropic = dialog.locator(".source-price-group").filter({ hasText: "Anthropic" });
  await anthropic.locator("summary").click();
  await expect(anthropic.getByRole("textbox", { name: "5-minute cache write price for claude-opus-4-8" })).toHaveCount(1);
  await expect(anthropic.getByRole("textbox", { name: "1-hour cache write price for claude-opus-4-8" })).toHaveCount(1);
  await expect(anthropic.getByRole("textbox", { name: /30-minute cache write price/i })).toHaveCount(0);
});

test("API-reported source prices are hints, not manual overrides", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local",
    locale: "en",
    populated: true,
    sourceDetectedModelPrices: {
      "gpt-5.4": {
        inputMicroUsdPerMillion: 2_500_000,
        cachedInputMicroUsdPerMillion: 250_000,
        outputMicroUsdPerMillion: 15_000_000,
      },
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources" }).click();
  await editSource(page.locator(".source-card").filter({ hasText: "Example compatible API" }));
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Pricing" }).click();
  await expect(dialog.locator(".source-price-group")).toHaveAttribute("open", "");

  const input = dialog.getByRole("textbox", { name: "Input token price for gpt-5.4", exact: true });
  const cached = dialog.getByRole("textbox", { name: "Cached input token price for gpt-5.4", exact: true });
  const output = dialog.getByRole("textbox", { name: "Output token price for gpt-5.4", exact: true });
  await expect(input).toHaveValue("");
  await expect(input).toHaveAttribute("placeholder", "2.5");
  await expect(cached).toHaveAttribute("placeholder", "0.25");
  await expect(output).toHaveAttribute("placeholder", "15");

  await dialog.getByRole("button", { name: "Save" }).click();
  const sourceUpdate = await page.evaluate(() => {
    const calls = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { modelPriceOverrides?: Record<string, unknown> } } }> }).__TAURI_TEST_INVOKES__;
    return calls.findLast((item) => item.command === "update_local_source")?.args.input?.modelPriceOverrides;
  });
  expect(sourceUpdate).toEqual({});
});

test("pool API source preserves model and price drafts across tabs", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Pool member policy: Example compatible API" }).click();

  const dialog = page.getByRole("dialog", { name: "Pool member policy", exact: true });
  await expect(dialog.locator(".member-model-heading")).toContainText("2 / 2");
  await dialog.getByRole("switch", { name: "Allow gpt-5.4", exact: true }).uncheck();
  await dialog.getByRole("tab", { name: "Pricing", exact: true }).click();
  await dialog.getByRole("textbox", { name: "Input token price for gpt-5.4", exact: true }).fill("1.75");
  await dialog.getByRole("textbox", { name: "Output token price for gpt-5.4", exact: true }).fill("4.5");
  await dialog.getByRole("tab", { name: "Models", exact: true }).click();
  await expect(dialog.locator(".member-model-heading")).toContainText("1 / 2");
  await expect(dialog.getByRole("switch", { name: "Allow gpt-5.4", exact: true })).not.toBeChecked();
  await dialog.getByRole("button", { name: "Save policy" }).click();

  const update = await page.evaluate(() => {
    const calls = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: Record<string, unknown> } }> }).__TAURI_TEST_INVOKES__;
    return calls.findLast((call) => call.command === "update_local_source")?.args.input;
  });
  expect(update).toMatchObject({
    allowedModels: [],
    excludedModels: ["gpt-5.4"],
    modelPriceOverrides: {
      "gpt-5.4": {
        inputMicroUsdPerMillion: 1_750_000,
        outputMicroUsdPerMillion: 4_500_000,
      },
    },
  });
});
