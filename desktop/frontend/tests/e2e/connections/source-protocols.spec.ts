import { expect, test } from "../../support/bun-playwright";
import { editSource, sourceMenu } from "../source-actions";
import { installTauriMock } from "../tauri-mock";

test("source editor keeps discovery and routing controls internal", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true,
    sourceProtocolConfig: { revision: 2, capabilities: [] } });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await editSource(page.locator(".source-card"));
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await expect(dialog.getByRole("tab", { name: "General", exact: true })).toBeVisible();
  await expect(dialog.locator(".source-protocol-availability")).toHaveCount(0);
  await expect(dialog.locator(".source-probe-controls")).toHaveCount(0);
  await expect(dialog.locator(".source-add-adapters")).toHaveCount(0);
  await expect(dialog.getByLabel("API address", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("heading", { name: "Example compatible API", exact: true })).toBeVisible();
  const proxy = dialog.getByRole("button", { name: /^Proxy:/ });
  const key = dialog.getByLabel("New API key", { exact: true });
  for (const control of [proxy, key]) {
    const hint = await control.getAttribute("data-relay-tooltip");
    expect(hint).toBeTruthy();
    await expect(dialog.getByText(hint!, { exact: true })).toHaveCount(0);
    await control.hover();
    await expect(page.getByRole("tooltip")).toHaveText(hint!);
    await page.mouse.move(0, 0);
  }
});

for (const { width, theme } of [{ width: 1160, theme: "dark" }, { width: 390, theme: "light" }] as const) {
  test(`per-group generation choice saves, cancels and resets at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 390 ? 844 : 760 });
    await installTauriMock(page, { locale: "ru", theme, populated: true,
      serverModelOrder: ["gpt-5.4", "gpt-5.4-mini", "claude-opus-4-8", "gemini-3.1-pro-preview"] });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("tab", { name: "Источники API", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Изменить источник" });
    const open = async () => {
      await editSource(page.locator(".source-card").first(), "Изменить");
      const rail = dialog.getByRole("tablist");
      await expect(rail).toHaveAttribute("aria-orientation", width === 390 ? "horizontal" : "vertical");
      const main = rail.getByRole("tab", { name: "Основное" });
      await main.press(width === 390 ? "ArrowRight" : "ArrowDown");
      await expect(rail.getByRole("tab", { name: "Генерация" })).toBeFocused();
    };
    const anthropic = dialog.getByRole("button", { name: /^Протокол для Anthropic:/ });
    await open();
    await dialog.getByRole("tab", { name: "Основное" }).click();
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: `output/playwright/source-sheet-general-${theme}-${width}.png`, animations: "disabled" });
    await dialog.getByRole("tab", { name: "Генерация" }).click();
    await expect(anthropic).toHaveText("Автовыбор");
    await expect(dialog.getByText("claude-opus-4-8", { exact: true })).toHaveCount(0);
    await expect(dialog.getByText("Выбор действует на текущие и новые модели группы.", { exact: true })).toHaveCount(0);
    await anthropic.press("Shift+Tab");
    await page.keyboard.press("Tab");
    await expect(anthropic).toBeFocused();
    await expect(page.getByRole("tooltip")).toContainText("Выбор действует на текущие и новые модели группы.");
    await page.keyboard.press("ArrowDown");
    await page.getByRole("option", { name: "Messages", exact: true }).click();
    await dialog.getByRole("tab", { name: "Цены" }).click();
    await dialog.locator(".source-price-group > summary").filter({ hasText: "OpenAI" }).click();
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: `output/playwright/source-sheet-prices-${theme}-${width}.png`, animations: "disabled" });
    await dialog.getByRole("tab", { name: "Генерация" }).click();
    await expect(anthropic).toHaveText("Messages");
    await expect(dialog.getByRole("button", { name: /^Протокол для OpenAI:/ })).toHaveText("Автовыбор");
    await expect(dialog.getByRole("button", { name: /^Протокол для Google:/ })).toHaveText("Автовыбор");
    expect(await dialog.evaluate((el) => [el, ...el.querySelectorAll(".source-sheet-workspace, .source-sheet-panel, .source-generation-list li")].every((node) => node.scrollWidth <= node.clientWidth + 1))).toBe(true);
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: `output/playwright/source-generation-${theme}-${width}.png`, animations: "disabled" });
    await dialog.getByRole("button", { name: "Сохранить" }).click();
    await expect(dialog).toBeHidden();
    await open();
    await expect(anthropic).toHaveText("Messages");
    await anthropic.click();
    await page.getByRole("option", { name: "Автовыбор" }).click();
    await dialog.getByRole("button", { name: "Отмена" }).click();
    await open();
    await expect(anthropic).toHaveText("Messages");
    await anthropic.click();
    await page.getByRole("option", { name: "Автовыбор" }).click();
    await dialog.getByRole("button", { name: "Сохранить" }).click();
    await expect(dialog).toBeHidden();
    await open();
    await expect(anthropic).toHaveText("Автовыбор");
  });
}

test("empty catalogs keep saved group rules removable and pinned addresses restrict choices", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, serverModelOrder: [],
    sourceProtocolConfig: { revision: 0, capabilities: [], endpointHint: "messages", groupOverrides: { anthropic: "responses" } } });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await editSource(page.locator(".source-card").first());
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Generation" }).click();
  const picker = dialog.getByRole("button", { name: /^Protocol for Anthropic:/ });
  await expect(dialog.getByText("The source address specifies Messages.")).toHaveCount(0);
  await picker.hover();
  await expect(page.getByRole("tooltip")).toHaveText("The source address specifies Messages.");
  await picker.click();
  await expect(page.getByRole("option", { name: "Chat Completions", exact: true })).toHaveCount(0);
  await page.getByRole("option", { name: "Automatic" }).click();
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog).toBeHidden();
});

test("a source without models has a short empty state and contextual help", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, serverModelOrder: [], sourceProtocolConfig: { revision: 1, capabilities: [] } });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await editSource(page.locator(".source-card").first());
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Generation" }).click();
  const panel = dialog.getByRole("tabpanel", { name: "Generation" });
  await expect(panel).toHaveText("No models");
  await expect(panel.getByRole("button")).toHaveCount(0);
  await panel.getByRole("note").hover();
  await expect(page.getByRole("tooltip")).toContainText("Refresh the source catalog");
});

test("a long group list scrolls without moving the navigation or the footer", async ({ page }) => {
  const catalog = Array.from({ length: 18 }, (_, n) => [`model-${n}`, { catalogProvider: `publisher-${n}` }] as const);
  await page.setViewportSize({ width: 790, height: 480 });
  await installTauriMock(page, { locale: "en", populated: true, serverModelOrder: catalog.map(([id]) => id), modelMetadata: Object.fromEntries(catalog) });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await editSource(page.locator(".source-card").first());
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Generation" }).click();
  const panel = dialog.getByRole("tabpanel");
  const footer = dialog.locator("footer");
  const top = (await footer.boundingBox())!.y;
  await panel.getByRole("button").last().scrollIntoViewIfNeeded();
  expect(await panel.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
  expect((await footer.boundingBox())!.y).toBe(top);
  await expect(dialog.getByRole("tablist")).toBeInViewport();
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeInViewport();
  await page.setViewportSize({ width: 320, height: 500 });
  await expect(dialog.getByRole("tablist")).toHaveAttribute("aria-orientation", "horizontal");
  expect(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeInViewport();
});

test("route warnings stay visible as icons and explain themselves on hover or focus", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, sourceResolvedProtocolBindings: [],
    sourceProtocolConfig: { revision: 1, capabilities: [
      { modelId: "gpt-5.4", upstreamWireApi: "responses", status: "declared", origin: "catalog", checkedAtMs: 1, features: {}, reasoningEfforts: [] },
    ] } });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await editSource(page.locator(".source-card").first());
  const dialog = page.getByRole("dialog", { name: "Edit source" });
  await dialog.getByRole("tab", { name: "Generation" }).click();
  const warning = dialog.getByRole("img", { name: "No compatible protocol found automatically." });
  await expect(warning).toBeVisible();
  await expect(dialog.getByText("No compatible protocol found automatically.")).toHaveCount(0);
  await warning.hover();
  await expect(page.getByRole("tooltip")).toHaveText("No compatible protocol found automatically.");
  await dialog.getByRole("button", { name: /^Protocol for OpenAI:/ }).click();
  await page.getByRole("option", { name: "Chat Completions", exact: true }).click();
  const partial = dialog.getByRole("img", { name: "Models without a route on this protocol: 1" });
  await page.keyboard.press("Shift+Tab");
  await expect(partial).toBeFocused();
  await expect(page.getByRole("tooltip")).toHaveText("Models without a route on this protocol: 1");
});

test("deleting one API source preserves the other sources", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, sourceCount: 3 });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await expect(page.locator(".source-card")).toHaveCount(3);
  const source = page.locator(".source-card[data-source-id='source_synthetic']");
  await source.locator('summary[aria-haspopup="menu"]').click();
  await source.getByRole("menuitem", { name: "Delete", exact: true }).click();
  await page.getByRole("dialog", { name: "Confirm action" }).getByRole("button", { name: "Confirm", exact: true }).click();
  await expect(source).toHaveCount(0);
  await expect(page.locator(".source-card")).toHaveCount(2);
  await expect(page.locator(".source-card[data-source-id='source_synthetic_2']")).toContainText("Backup API 1");
  await expect(page.locator(".source-card[data-source-id='source_synthetic_3']")).toContainText("Backup API 2");
  const deletions = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { sourceId?: string } }>;
  }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "delete_local_source"));
  expect(deletions).toHaveLength(1);
  expect(deletions[0]?.args.sourceId).toBe("source_synthetic");
});

test("native Messages source can launch OpenCode while direct ChatGPT is disabled", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true,
    sourceProtocolBindings: [{ wireApi: "messages", adapter: "native", modelIds: ["gpt-5.4", "gpt-5.4-mini"] }] });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  const sourceRow = page.locator(".source-card").filter({ hasText: "Example compatible API" });
  await sourceRow.getByRole("button", { name: "Launch", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Where do you want to launch this source?" });
  await expect(dialog.getByRole("button", { name: "ChatGPT", exact: true })).toBeDisabled();
  await dialog.getByRole("button", { name: "OpenCode", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string }> }).__TAURI_TEST_INVOKES__.some((call) => call.command === "launch_opencode_source"))).toBe(true);
});

for (const resolvedRoutes of [[], [{ wireApi: "responses", adapter: "native", modelIds: [] }]] as const) {
  test(`source launch respects empty backend routes (${resolvedRoutes.length} bindings)`, async ({ page }) => {
    await installTauriMock(page, { locale: "en", populated: true,
      sourceResolvedProtocolBindings: resolvedRoutes.map(binding => ({ ...binding, modelIds: [...binding.modelIds] })),
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    const source = page.locator(".source-card[data-source-id='source_synthetic']");
    await expect(source.getByRole("button", { name: "Launch", exact: true })).toBeDisabled();
    await sourceMenu(source).click();
    await expect(source.getByRole("menuitem", { name: "Edit", exact: true })).toBeEnabled();
  });
}

test("adding an unknown source to the pool completes without format selection", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "New provider", exact: true }).click();
  const add = page.getByRole("dialog", { name: "Add API source" });
  await add.getByRole("radio", { name: /Custom API/ }).click();
  await add.getByLabel("Name", { exact: true }).fill("Manual API");
  await add.getByLabel("API address").fill("https://manual.example.test/v1");
  await add.getByLabel("Upstream API key", { exact: true }).fill("synthetic-key");
  await add.getByRole("button", { name: "Add source", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Add API source" })).toBeHidden();
  await expect(page.locator(".pool-member-card").filter({ hasText: "Manual API" })).toBeVisible();
  const calls = await page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string }> }).__TAURI_TEST_INVOKES__);
  expect(calls.filter((call) => call.command === "set_local_pool_membership")).toHaveLength(1);
  expect(calls.filter((call) => call.command === "probe_local_source")).toHaveLength(0);
});

for (const width of [1160, 390]) {
  test(`model rules render the backend catalog without legacy route controls at ${width}px`, async ({ page }) => {
    await installTauriMock(page, { locale: "en", populated: true, modelProtocolRoutes: {
      "gpt-5.4": [{ clientWireApi: "responses", upstreamWireApi: "messages", features: { text: "confirmed", function_tools: "unsupported" }, reasoningEfforts: ["low", "high"] }],
    } });
    await page.setViewportSize({ width, height: 844 });
    await page.goto("/");
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await page.getByRole("tab", { name: "Model Rules", exact: true }).click();
    const modelRow = page.locator("[data-model-id='gpt-5.4']");
    await expect(modelRow).toBeVisible();
    await expect(modelRow).toContainText("GPT-5.4");
    await expect(modelRow.locator(".model-rule-actions")).toBeVisible();
    await expect(page.getByRole("dialog", { name: "Model compatibility" })).toHaveCount(0);
    await expect(page.locator(".source-protocol-availability")).toHaveCount(0);
    await expect(page.locator(".source-add-adapters")).toHaveCount(0);
    await page.screenshot({ path: `output/playwright/model-rules-${width}.png` });
  });
}
