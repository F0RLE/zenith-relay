import { expect, test } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { changedPoolFields } from "@shared/test-fixtures/poolSelection";

test("catalog refresh updates only the changed model in a large inventory", async ({ page }) => {
  const models = Array.from({ length: 200 }, (_, index) => `gpt-test-${index}`);
  await page.clock.install();
  await installTauriMock(page, { locale: "en", populated: true, serverModelOrder: models, accountModels: [models[0]!] });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("tab", { name: "Model Rules", exact: true }).click();
  const switches = "tr[data-model-id] input[data-model-toggle]";
  await expect(page.locator(switches)).toHaveCount(models.length);
  const reads = () => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: { command: string }[];
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === "get_local_runtime_state").length);
  const before = await reads();
  expect(await changedPoolFields(page, switches, async () => {
    await page.clock.fastForward(60_000);
    await expect.poll(reads).toBe(before + 1);
  })).toEqual([]);
  const modelId = models[100]!;
  const target = page.locator(`input[data-model-toggle="${modelId}"]`);
  await expect(target).toBeChecked();
  await page.evaluate(modelId => (window as unknown as {
    __TAURI_INTERNALS__: { invoke: (command: string, args: unknown) => Promise<unknown> };
  }).__TAURI_INTERNALS__.invoke("set_local_model_enabled", { input: { modelId, enabled: false } }), modelId);
  expect(await changedPoolFields(page, `${switches}:not([data-model-toggle="${modelId}"])`, async () => {
    await page.clock.fastForward(60_000);
    await expect(target).not.toBeChecked();
  })).toEqual([]);
  await target.click();
  await expect(target).toBeChecked();
});

for (const mode of ["local"] as const) {
  test(`${mode} unavailable pool inventory retains names, groups and editable reasoning`, async ({ page }) => {
    await installTauriMock(page, {
      mode, locale: "en", populated: true, sourceEnabled: false,
      gatewayRunning: false, accountHealth: "disabled",
      serverModelOrder: ["gpt-5.4", "claude-opus-4-8", "gemini-3.1-pro-preview"],
      accountModels: ["gpt-5.4"],
      modelReasoning: { "claude-opus-4-8": ["low", "medium", "high"] },
      modelProtocolRoutes: { "claude-opus-4-8": [] },
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await page.getByRole("tab", { name: "Model Rules", exact: true }).click();
    const rows = page.locator(".model-rules tr[data-model-id]");
    await expect(rows).toHaveCount(3);
    await expect(page.locator(".model-group-content strong")).toHaveText(["OpenAI", "Anthropic", "Google"]);
    const claude = page.locator('[data-model-id="claude-opus-4-8"]');
    await expect(claude.locator(".model-rule-identity strong")).toHaveText("Claude Opus 4.8");
    await claude.locator("[data-model-reasoning-edit]").click();
    const dialog = page.getByRole("dialog", { name: "Reasoning modes" });
    await expect(dialog.getByRole("checkbox")).toHaveText(["Low", "Medium", "High"]);
    await dialog.getByRole("checkbox", { name: "High", exact: true }).click();
    await expect(dialog.getByRole("checkbox", { name: "High", exact: true })).toHaveAttribute("aria-checked", "false");
    await dialog.getByRole("button", { name: "Close", exact: true }).last().click();
    await claude.locator("[data-model-toggle]").click();
    await expect(claude).toHaveAttribute("data-enabled", "false");
    await expect(claude.locator(".model-rule-identity strong")).toHaveText("Claude Opus 4.8");
    await page.getByRole("tab", { name: "Members", exact: true }).click();
    await page.getByRole("tab", { name: "Model Rules", exact: true }).click();
    await expect(rows).toHaveCount(3);
    await expect(claude).toHaveAttribute("data-enabled", "false");
    await claude.locator("[data-model-reasoning-edit]").click();
    await expect(dialog.getByRole("checkbox", { name: "High", exact: true })).toHaveAttribute("aria-checked", "false");
    await dialog.getByRole("button", { name: "Close", exact: true }).last().click();
    await page.screenshot({ path: `output/playwright/pool-inventory-${mode}.png` });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(claude).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  });
}
