import { expect, test, type Page } from "../../support/bun-playwright";
import { exportOptions, openAllAccountsExport } from "../account-selection";
import { emitTauriEvent, installTauriMock as install, type MockOptions } from "../tauri-mock";
import type { AccountSummary } from "@/features/relay/api/types";

// This suite covers the optional legacy menu, formats and clipboard.
const installTauriMock = (page: Page, options: MockOptions) => install(page, { exportProtection: false, ...options });

async function openExportMenu(page: Page) {
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.locator(".account-card .account-row-menu summary").click();
  await page.getByRole("menuitem", { name: "Export", exact: true }).click();
  return page.getByRole("menu", { name: "Export accounts" });
}

async function openExport(page: Page) {
  const menu = await openExportMenu(page);
  await menu.getByRole("menuitem", { name: "Options", exact: true }).click();
  return page.getByRole("dialog", { name: "Export accounts" });
}

async function exports(page: Page) {
  return page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input: unknown } }>;
  }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "export_local_accounts").map((call) => call.args.input));
}

test("export starts with all saved methods and adapts formats to manual changes", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false,
    accountRouteKinds: ["codex", "excel_bps", "siwc"], accountRoutesGrouped: true });
  const dialog = await openExport(page);
  const methods = dialog.getByRole("region", { name: "Sign-in methods" });
  const selectAll = methods.getByRole("checkbox", { name: "Select all connections", exact: true });
  await expect(methods.getByRole("checkbox", { name: "Codex", exact: true })).toBeChecked();
  const excel = methods.getByRole("checkbox", { name: "Excel", exact: true });
  const siwc = methods.getByRole("checkbox", { name: "SIWC" });
  await expect(excel).toBeChecked();
  await expect(siwc).toBeChecked();
  await expect(selectAll).toBeChecked();
  const advanced = exportOptions(dialog);
  await expect(advanced.getByText("Zenith", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("checkbox", { name: "Include notes" })).toHaveCount(0);
  await advanced.press("Tab");
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(advanced).toBeFocused();
  await page.keyboard.press("Enter");
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("checkbox", { name: "Include notes" })).toBeFocused();
  await expect(dialog.getByRole("checkbox", { name: "Include notes" })).toBeVisible();
  await expect(advanced.locator("small")).toBeHidden();
  const format = dialog.getByRole("button", { name: "Export format: Zenith" });
  await expect(format).toHaveCount(0);
  await siwc.uncheck();
  await expect(selectAll).toHaveAttribute("aria-checked", "mixed");
  await excel.uncheck();
  await format.click();
  await expect(page.getByRole("option")).toHaveCount(8);
  await page.keyboard.press("Escape");
  await methods.getByRole("checkbox", { name: "Codex", exact: true }).uncheck();
  await expect(selectAll).toHaveAttribute("aria-checked", "false");
  await expect(dialog.getByRole("button", { name: "Download JSON" })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "Copy JSON" })).toBeDisabled();
  await excel.check();
  await format.click();
  await expect(page.getByRole("option")).toHaveCount(2);
  await page.keyboard.press("Escape");
  await siwc.check();
  await expect(format).toHaveCount(0);
  await expect(dialog.locator(".account-export-format").getByText("Zenith", { exact: true })).toBeVisible();
  await expect(dialog.locator("footer")).toHaveText(/^Cancel\s*Copy JSON\s*Download JSON$/);
  await expect(dialog.getByRole("button", { name: "Download JSON" }))
    .toHaveAccessibleDescription("This copy contains sign-in credentials.");
  await dialog.screenshot({ path: "output/playwright/export-sign-in-methods.png" });
  await dialog.getByRole("button", { name: "Download JSON" }).click();
  expect(await exports(page)).toEqual([{ accountIds: ["account_synthetic_2", "account_synthetic_3"], format: "zenith", destination: "download" }]);
});

test("toolbar export includes all available methods of only the selected card", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false,
    accountRouteKinds: ["siwc", "excel_bps", "siwc", "codex"],
    accountRouteGroups: [{ members: [0, 1, 2], selected: 1 }],
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const card = page.locator(".account-card").filter({ has: page.locator('.account-route-selector > button[data-value="excel_bps"]') });
  await card.getByRole("checkbox").check();
  const trigger = page.getByRole("button", { name: "Export selected (1)", exact: true });
  await trigger.click();
  const menu = page.getByRole("menu", { name: "Export accounts" });
  await expect(menu.getByRole("menuitem")).toHaveCount(3);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const download = menu.getByRole("menuitem", { name: "Download JSON" });
  await expect(download).toHaveAccessibleDescription("This copy contains sign-in credentials.");
  await expect(menu.getByRole("menuitem", { name: "Copy JSON" })).toHaveAccessibleDescription("This copy contains sign-in credentials.");
  expect(await exports(page)).toEqual([]);
  await download.click();
  await expect(menu).toBeHidden();
  await expect(trigger).toBeFocused();
  expect(await exports(page)).toEqual([{
    accountIds: ["account_synthetic_1", "account_synthetic_2", "account_synthetic_3"], format: "zenith", destination: "download",
  }]);
});

test("refresh cannot silently include a newly linked method", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false,
    accountRouteKinds: ["codex", "excel_bps"], accountRoutesGrouped: true });
  const menu = await openExportMenu(page);
  await expect(menu.getByRole("menuitem", { name: "Download JSON" })).toBeEnabled();
  await page.evaluate(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "get_local_runtime_state") {
        const state = result as { accounts: AccountSummary[] };
        state.accounts.push({ ...structuredClone(state.accounts[1]!), id: "account_new_siwc", oauthClientKind: "siwc" });
      }
      return result;
    };
  });
  await emitTauriEvent(page, "zenith-state-changed");
  await expect(menu.getByRole("menuitem", { name: "Download JSON" })).toBeDisabled();
  await expect(menu.getByRole("menuitem", { name: "Copy JSON" })).toBeDisabled();
  await menu.getByRole("menuitem", { name: "Options", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Export accounts" });
  await expect(dialog.getByRole("checkbox", { name: "SIWC" })).not.toBeChecked();
  await dialog.getByRole("button", { name: "Download JSON" }).click();
  expect(await exports(page)).toEqual([{ accountIds: ["account_synthetic_1", "account_synthetic_2"], format: "zenith", destination: "download" }]);
});

test("a card can copy Zenith JSON directly and return focus to its menu", async ({ page }) => {
  await installTauriMock(page, { populated: true, accountRouteKinds: ["excel_bps", "codex"], accountRoutesGrouped: true });
  await page.addInitScript(() => {
    document.execCommand = command => command === "copy" && document.activeElement instanceof HTMLTextAreaElement
      && document.activeElement.value.includes("synthetic-export-token");
  });
  const menu = await openExportMenu(page);
  await menu.getByRole("menuitem", { name: "Copy JSON" }).click();
  await expect(page.getByText("Account export copied.", { exact: true })).toBeVisible();
  await expect(page.locator(".account-card .account-row-menu summary")).toBeFocused();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await exports(page)).toEqual([{
    accountIds: ["account_synthetic_1", "account_synthetic_2"], format: "zenith", destination: "copy",
  }]);
});

test("an unavailable selected method does not prevent exporting another saved method", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false,
    accountRouteKinds: ["codex", "excel_bps"], accountRoutesGrouped: true });
  await page.addInitScript(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "get_local_runtime_state") (result as { accounts: AccountSummary[] }).accounts[0]!.secretAvailable = false;
      return result;
    };
  });
  const dialog = await openExport(page);
  await expect(dialog.getByRole("checkbox", { name: "Codex", exact: true })).toBeDisabled();
  await expect(dialog.getByRole("checkbox", { name: "Excel", exact: true })).toBeChecked();
  await expect(dialog.getByRole("button", { name: "Download JSON" })).toBeEnabled();
  await dialog.getByRole("button", { name: "Download JSON" }).click();
  expect(await exports(page)).toEqual([{ accountIds: ["account_synthetic_2"], format: "zenith", destination: "download" }]);
});

test("changing sign-in methods clears permission to export proxy credentials", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false,
    accountRouteKinds: ["codex", "excel_bps", "siwc"], accountRoutesGrouped: true });
  const dialog = await openExport(page);
  const advanced = exportOptions(dialog);
  await advanced.click();
  const proxy = dialog.getByRole("checkbox", { name: /Include account proxies/ });
  await proxy.check();
  await expect(dialog.getByText("The copy will include the proxy addresses, usernames and passwords in use.")).toBeVisible();
  await advanced.press("Space");
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  await expect(advanced.getByText("Zenith · Proxies", { exact: true })).toBeVisible();
  await dialog.getByRole("checkbox", { name: "SIWC", exact: true }).uncheck();
  await expect(advanced.getByText("Zenith", { exact: true })).toBeVisible();
  await advanced.click();
  await expect(proxy).not.toBeChecked();
  await dialog.getByRole("button", { name: "Download JSON" }).click();
  expect(await exports(page)).toEqual([{ accountIds: ["account_synthetic_1", "account_synthetic_2"], format: "zenith", destination: "download" }]);
});

test("CLIProxyAPI export requires fresh consent to include the proxy", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false,
    accountRouteKinds: ["codex", "excel_bps"], accountRoutesGrouped: true });
  const dialog = await openExport(page);
  await dialog.getByRole("checkbox", { name: "Excel", exact: true }).uncheck();
  await exportOptions(dialog).click();
  const proxy = dialog.getByRole("checkbox", { name: "Include account proxies" });
  await proxy.check();
  await dialog.getByRole("button", { name: "Export format: Zenith" }).click();
  await page.getByRole("option", { name: "CLIProxyAPI", exact: true }).click();
  await expect(proxy).not.toBeChecked();
  await proxy.check();
  await exportOptions(dialog).click();
  await expect(exportOptions(dialog).getByText("CLIProxyAPI · Proxies", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Download JSON" }).click();
  expect(await exports(page)).toEqual([{ accountIds: ["account_synthetic_1"], format: "cpa", destination: "download", includeProxies: true }]);
});

for (const width of [860, 320]) {
  test(`protected export fits with linked methods at ${width}px`, async ({ page }, info) => {
    await installTauriMock(page, { populated: true, usageActive: false, theme: "dark", locale: "ru",
      accountRouteKinds: ["excel_bps", "siwc"], accountRoutesGrouped: true });
    await page.setViewportSize({ width, height: width === 320 ? 560 : 700 });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await openAllAccountsExport(page, "ru");
    const dialog = page.getByRole("dialog", { name: "Экспорт аккаунтов" });
    await expect(dialog.getByRole("checkbox", { name: "Выбрать все подключения", exact: true })).toBeChecked();
    const advanced = exportOptions(dialog, "ru");
    await advanced.click();
    await dialog.getByRole("checkbox", { name: "Защитить файл паролем" }).check();
    await dialog.getByLabel("Пароль файла (от 12 символов)").fill("synthetic-file-password");
    await expect(dialog.getByRole("button", { name: "Скачать .age", exact: true })).toBeEnabled();
    await expect(dialog.getByRole("button", { name: "Копировать JSON" })).toHaveCount(0);
    await expect(dialog.getByRole("searchbox")).toHaveCount(0);
    await expect(dialog.locator("footer")).toHaveText(/^Отмена\s*Скачать \.age$/);
    await expect.poll(() => dialog.evaluate(el => {
      const footer = el.querySelector("footer")!.getBoundingClientRect();
      const body = el.querySelector(".relay-dialog-body")!;
      const strip = el.querySelector(".account-export-methods")!;
      const middle = (node: Element) => {
        const rect = node.getBoundingClientRect();
        return rect.top + rect.height / 2;
      };
      const nameMiddle = middle(el.querySelector(".account-export-item-name")!);
      const methods = Array.from(strip.querySelectorAll("label"));
      return footer.width > 0 && footer.left >= 0 && footer.right <= innerWidth && footer.bottom <= innerHeight
        && body.scrollWidth <= body.clientWidth + 1 && strip.scrollWidth <= strip.clientWidth + 1
        && methods.length === 2 && methods.every(method => Math.abs(middle(method) - nameMiddle) < 1);
    })).toBe(true);
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: info.outputPath(`desktop-account-export-${width}.png`), animations: "disabled" });
    await dialog.getByRole("checkbox", { name: "Включить заметки" }).check();
    await dialog.getByRole("checkbox", { name: "Включить прокси" }).check();
    await dialog.getByText("Описание пакета", { exact: true }).click();
    await dialog.getByLabel("Описание в Markdown").fill("Тестовый пакет");
    await advanced.click();
    const preview = advanced.locator("small");
    await expect(preview).toHaveText("Zenith · Заметки · Прокси · Пароль · Описание");
    await expect(preview).toBeVisible();
    await expect.poll(() => advanced.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await expect(dialog.getByRole("button", { name: "Скачать .age" })).toBeEnabled();
    await advanced.click();
    await expect(dialog.getByLabel("Описание в Markdown")).toHaveValue("Тестовый пакет");
    await expect(dialog.getByLabel("Пароль файла (от 12 символов)")).toHaveValue("synthetic-file-password");
  });
}
