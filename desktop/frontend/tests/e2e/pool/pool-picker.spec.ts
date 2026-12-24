import { expect, test } from "../../support/bun-playwright";
import type { RuntimeSnapshot } from "@/features/relay/api/types";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";
import { checkPickerHealth, checkPickerSelection } from "@shared/test-fixtures/poolPicker";

test("shared picker resets an empty status filter without widening selection", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true,
    accountCount: 1, accountOAuthClientKind: "siwc", sourceCount: 1, poolMembers: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Add member", exact: true }).first().click();
  await checkPickerHealth(page.getByRole("dialog", { name: "Add connections to pool" }), {
    group: "Status", working: /^Working/, all: /^All/, ready: "Example compatible API", other: "Personal Plus", selectShown: "Select shown",
  }, expect);
});

test("shared pool picker keeps hidden choices and only toggles matching rows", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, poolMembers: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Add member", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Add connections to pool" });
  await checkPickerSelection(dialog, {
    first: "Personal Plus", second: "Example compatible API", selectShown: "Select shown", selected: /^Selected/,
  }, expect);
});

test("the empty Desktop pool opens the source editor directly from the toolbar", async ({ page }, info) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const trigger = page.locator(".pool-header-actions").getByRole("button", { name: "New provider", exact: true });
  const picker = page.getByRole("dialog", { name: "Add connections to pool", exact: true });
  const source = page.getByRole("dialog", { name: "Add API source", exact: true });
  for (const width of [1160, 390]) {
    await page.setViewportSize({ width, height: 760 });
    await expect(trigger).toBeInViewport({ ratio: 1 });
    await page.screenshot({ path: info.outputPath(`desktop-pool-empty-${width}.png`) });
    await trigger.click();
    await expect(picker).toHaveCount(0);
    await expect(source).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(source).toBeHidden();
    await expect(trigger).toBeFocused();
  }
});

for (const mode of ["local"] as const) {
  test(`${mode} pool picker preserves selections across sections and searches only visible connections`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true, accountCount: 4, accountOAuthClientKind: "siwc", sourceCount: 3, poolMembers: false });
    await page.goto("/");
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await page.getByRole("button", { name: "Add member", exact: true }).first().click();
    const dialog = page.getByRole("dialog", { name: "Add connections to pool" });
    const search = dialog.getByRole("searchbox", { name: "Find a connection" });
    const selectShown = dialog.getByRole("checkbox", { name: "Select shown", exact: true });
    const status = dialog.getByRole("group", { name: "Status" });
    await status.getByRole("button", { name: /^Cooldown/ }).click();
    await expect(dialog.getByText("Backup account", { exact: true })).toBeVisible();
    await expect(dialog.getByText("Personal Plus", { exact: true })).toBeVisible();
    await expect(dialog.getByText("Example compatible API", { exact: true })).toHaveCount(0);
    await status.getByRole("button", { name: /^Working/ }).click();
    const readySource = dialog.getByRole("checkbox", { name: "Example compatible API", exact: true });
    await expect(readySource).toBeVisible();
    await expect(readySource).toHaveAccessibleDescription(/^Ready for requests · https:/);
    await expect(dialog.getByText("Backup account", { exact: true })).toHaveCount(0);
    await status.getByRole("button", { name: /^All/ }).click();
    await dialog.getByText("Personal Plus", { exact: true }).click();
    await expect(selectShown).toHaveJSProperty("indeterminate", true);
    await dialog.getByRole("navigation").getByRole("button", { name: "Sources", exact: true }).click();
    await search.fill("Backup API");
    await expect(dialog.locator('.pool-member-options > label')).toHaveCount(2);
    await selectShown.check();
    await expect(dialog.getByRole("button", { name: "Add selected (3)" })).toBeEnabled();
    await selectShown.uncheck();
    await expect(dialog.getByRole("button", { name: "Add selected (1)" })).toBeEnabled();
    await selectShown.check();
    await expect(dialog.getByRole("button", { name: "Add selected (3)" })).toBeEnabled();
    await search.fill("no-such-connection");
    await expect(dialog.getByText("No connections found", { exact: true })).toBeVisible();
    await expect(dialog.getByRole("button", { name: "Add selected (3)" })).toBeEnabled();
    await search.fill("");
    await dialog.getByRole("navigation").getByRole("button", { name: "All connections", exact: true }).click();
    await expect(dialog.locator(".pool-picker-option input:checked")).toHaveCount(3);
    await dialog.getByRole("navigation").getByRole("button", { name: "Selected 3", exact: true }).click();
    await expect(dialog.locator(".pool-picker-option")).toHaveCount(3);
    await dialog.getByRole("button", { name: "Add selected (3)" }).click();
    await expect(page.getByRole("dialog", { name: "Add a regular account to the pool?", exact: true })).toHaveCount(0);
    await expect(dialog).toHaveCount(0);
    await expect(page.locator(".pool-member-card")).toHaveCount(3);
    await expect(page.locator(".pool-member-card").filter({ hasText: "Example compatible API" })).toHaveCount(0);
  });
}

test("the picker submits only members still available after a runtime refresh", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, accountCount: 1, accountOAuthClientKind: "siwc", sourceCount: 2, poolMembers: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Add member", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Add connections to pool" });
  await dialog.getByRole("checkbox", { name: "Select shown", exact: true }).check();
  await expect(dialog.getByRole("button", { name: "Add selected (3)" })).toBeEnabled();
  const remaining = await page.evaluate(async () => {
    const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const runtime = await host.invoke("get_local_runtime_state") as RuntimeSnapshot;
    const [removed, remaining] = runtime.sources;
    await host.invoke("delete_local_source", { sourceId: removed!.id });
    await host.invoke("set_local_pool_membership", { input: { accountIds: [runtime.accounts[0]!.id], sourceIds: [], inPool: true } });
    return remaining!.id;
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  const add = dialog.getByRole("button", { name: "Add selected (1)" });
  await expect(add).toBeEnabled();
  await add.click();
  await expect(dialog).toHaveCount(0);
  const submission = await page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: unknown }> })
    .__TAURI_TEST_INVOKES__.findLast(call => call.command === "set_local_pool_membership")?.args);
  expect(submission).toEqual({ input: { accountIds: [], sourceIds: [remaining], inPool: true } });
});

test("the pool picker keeps the error in the state cell and supports keyboard selection", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, poolMembers: false, sourceErrorCode: "upstream_unavailable" });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Add member", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Add connections to pool" });
  await dialog.getByRole("navigation").getByRole("button", { name: "Sources", exact: true }).click();
  const row = dialog.locator(".pool-picker-option");
  const checkbox = row.getByRole("checkbox", { name: "Example compatible API", exact: true });
  const error = "API temporarily unavailable";
  await expect(row).not.toContainText(error);
  await expect(checkbox).toHaveAccessibleDescription(new RegExp(`^${error} · https:`));
  const state = row.locator(".pool-picker-state");
  await expect(state).toHaveAttribute("data-status", "error");
  await state.hover();
  await expect(page.getByRole("tooltip")).toHaveText(error);

  await dialog.getByRole("checkbox", { name: "Select shown", exact: true }).focus();
  await page.keyboard.press("Tab");
  await expect(checkbox).toBeFocused();
  await expect(page.getByRole("tooltip")).toContainText(error);
  await page.keyboard.press("Space");
  await expect(checkbox).toBeChecked();
  await expect(row).toHaveAttribute("data-selected", "true");
  await expect(dialog.getByRole("button", { name: "Add selected (1)" })).toBeEnabled();
  await page.keyboard.press("Space");
  await expect(checkbox).not.toBeChecked();
  await page.emulateMedia({ forcedColors: "active" });
  await expect(checkbox).toHaveCSS("appearance", "auto");
});

test("the pool picker finds a SIWC connection by its linked plan", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true, poolMembers: false, accountLabel: "Synthetic account",
    accountRouteKinds: ["excel_bps", "siwc", "siwc"],
    accountRouteGroups: [{ members: [0, 1], selected: 1 }],
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Add member", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Add connections to pool" });
  await dialog.getByRole("navigation").getByRole("button", { name: "Accounts", exact: true }).click();
  const rows = dialog.locator(".pool-picker-option");
  await expect(rows).toHaveCount(2);
  const planFilter = dialog.getByRole("button", { name: /^Filter by plan:/ });
  await planFilter.click();
  await page.getByRole("option", { name: "Plus", exact: true }).click();
  await expect(rows).toHaveCount(1);
  await expect(rows.locator(".account-plan-badge")).toHaveText("Plus");
  await expect(rows.locator(".account-client-badge")).toHaveText("SIWC");
  await planFilter.click();
  await page.getByRole("option", { name: "All", exact: true }).click();
  await dialog.getByRole("searchbox", { name: "Find a connection" }).fill("plus");
  await expect(rows).toHaveCount(1);
  await expect(rows.locator(".account-plan-badge")).toHaveText("Plus");
  await expect(rows.locator(".account-client-badge")).toHaveText("SIWC");
});

for (const theme of ["light", "dark"] as const) {
  for (const viewport of [{ width: 1160, height: 900 }, { width: 840, height: 560 }, { width: 390, height: 700 }]) {
    test(`pool picker layout ${theme} ${viewport.width}x${viewport.height}`, async ({ page }) => {
      const captureSources = theme === "dark" && viewport.width === 840;
      await installTauriMock(page, { mode: "local", locale: "ru", theme, populated: true, accountCount: 6, sourceCount: captureSources ? 2 : 8, poolMembers: false });
      await page.setViewportSize(viewport);
      await page.goto("/");
      await page.getByRole("button", { name: "Пул", exact: true }).click();
      await page.getByRole("button", { name: "Добавить участника", exact: true }).first().click();
      const dialog = page.getByRole("dialog", { name: "Добавить подключения в пул" });
      const checkbox = dialog.locator(".pool-picker-option").first().getByRole("checkbox");
      await page.mouse.move(0, 0);
      await expect(checkbox).not.toBeChecked();
      await expect(checkbox).toHaveCSS("opacity", "1");
      await expect(checkbox).not.toHaveCSS("border-top-color", "rgba(0, 0, 0, 0)");
      const field = (await dialog.getByRole("searchbox").boundingBox())!;
      const bulk = (await dialog.locator(".pool-picker-selection > label").boundingBox())!;
      if (viewport.width > 640) {
        expect(field.x + field.width).toBeLessThan(bulk.x);
        expect(Math.abs(field.y + field.height / 2 - bulk.y - bulk.height / 2)).toBeLessThanOrEqual(3);
      } else {
        expect(bulk.y).toBeGreaterThanOrEqual(field.y + field.height);
      }
      const selectedTab = dialog.getByRole("navigation").getByRole("button", { name: /^Выбранные/ });
      const selectionStatus = dialog.getByRole("status");
      await checkbox.check();
      await expect(selectedTab).toHaveAccessibleName("Выбранные 1");
      const footer = dialog.locator("footer");
      await expect(footer).toHaveCSS("border-top-width", "1px");
      await expect(footer).not.toContainText("Выбрано:");
      await expect(selectionStatus).toHaveText("Выбрано: 1");
      await expect(selectionStatus).toHaveCSS("width", "1px");
      const list = dialog.locator(".pool-picker-list");
      expect(await list.evaluate((element) => element.scrollHeight > element.clientHeight)).toBe(true);
      expect(await dialog.evaluate((element) => {
        const bounds = element.getBoundingClientRect();
        const body = element.querySelector(".relay-dialog-body")!;
        const footer = element.querySelector("footer")!.getBoundingClientRect();
        return bounds.left >= 0 && bounds.right <= innerWidth && bounds.top >= 36 && bounds.bottom <= innerHeight
          && element.scrollWidth <= element.clientWidth && body.scrollHeight <= body.clientHeight + 1
          && footer.bottom <= bounds.bottom && footer.left === bounds.left && footer.right === bounds.right
          && body.getBoundingClientRect().bottom === footer.top;
      })).toBe(true);
      const sourceRow = dialog.getByRole("region", { name: "Источники API" }).locator(".pool-picker-option").first();
      expect(await sourceRow.evaluate((row) => {
        const bounds = row.getBoundingClientRect();
        const state = row.querySelector(".pool-picker-state")!.getBoundingClientRect();
        const name = row.querySelector("strong")!.getBoundingClientRect();
        const address = row.querySelector("small")!.getBoundingClientRect();
        const check = row.querySelector("input")!.getBoundingClientRect();
        const middle = (rect: DOMRect) => rect.top + rect.height / 2;
        return bounds.height <= 46 && state.height >= bounds.height - 2 && state.right <= name.left
          && name.right < address.left && address.width > 0 && address.right < check.left
          && Math.abs(middle(name) - middle(address)) <= 2;
      })).toBe(true);
      await expect(dialog.getByText("В ротации", { exact: true })).toHaveCount(0);
      await expect(dialog.getByRole("button", { name: "Добавить выбранные (1)" })).toBeInViewport();
      await page.mouse.move(0, 0);
      await dialog.screenshot({ path: `output/playwright/pool-picker-rows-${theme}-${viewport.width}.png` });
      await list.evaluate((element) => { element.scrollTop = element.scrollHeight; });
      await expect(list.locator(".pool-picker-option").last()).toBeInViewport();
      await expect(dialog.getByRole("searchbox")).toBeInViewport();
      await expect(dialog.getByRole("button", { name: "Добавить выбранные (1)" })).toBeInViewport();

      if (captureSources) {
        await dialog.getByRole("button", { name: "Снять выделение", exact: true }).click();
        await expect(selectedTab).toHaveAccessibleName("Выбранные");
        await expect(selectionStatus).toHaveText("Выбрано: 0");
        await expect(dialog.getByRole("button", { name: "Добавить выбранные (0)" })).toBeDisabled();
        await dialog.getByRole("navigation").getByRole("button", { name: "Источники API", exact: true }).click();
        await sourceRow.getByRole("checkbox").check();
        const nextRow = dialog.getByRole("region", { name: "Источники API" }).locator(".pool-picker-option").nth(1);
        await nextRow.locator(".pool-picker-action").hover({ position: { x: 5, y: 8 } });
        await dialog.screenshot({ path: "output/playwright/pool-picker-source-rows-dark-840.png" });
      }
    });
  }
}
