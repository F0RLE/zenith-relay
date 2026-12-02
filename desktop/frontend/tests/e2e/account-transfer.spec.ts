import { expect, test, type Locator, type Page } from "../bun-playwright";
import { emitTauriEvent, installTauriMock } from "./tauri-mock";
import type { AccountSummary, ConfirmAccountImportResponse, ImportSession } from "../../src/features/relay/api/types";

type Host = {
  __TAURI_INTERNALS__: { invoke(command: string, args?: unknown, options?: unknown): Promise<unknown> };
  __TAURI_TEST_INVOKES__: { command: string; args: { input?: { accountIds?: string[]; selectedItemIds?: string[] } } }[];
};
const calls = (page: Page, name: string) => page.evaluate((command) =>
  (window as unknown as Host).__TAURI_TEST_INVOKES__.filter((c) => c.command === command).map((c) => c.args.input), name);

async function checkLayout(dialog: Locator) {
  await expect.poll(() => dialog.evaluate((el) => {
    const footer = el.querySelector("footer")!.getBoundingClientRect();
    return footer.top >= 36 && footer.bottom <= innerHeight && footer.left >= 0 && footer.right <= innerWidth &&
      [...el.querySelectorAll<HTMLElement>(".relay-dialog-body,.transfer-list,footer")].every((node) => node.scrollWidth <= node.clientWidth + 1);
  })).toBe(true);
}

for (const width of [1160, 390]) {
  test(`Russian account transfers keep their selections and actions at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 390 ? 650 : 840 });
    await installTauriMock(page, {
      mode: "local", locale: "ru", theme: width === 390 ? "light" : "dark", populated: true, importBundleProxy: true,
      accountRouteKinds: ["codex", "siwc", "siwc", "excel_bps", "codex", "siwc", "codex", "siwc", "excel_bps", "codex", "siwc"],
      accountRouteGroups: [{ members: [0, 1, 2], selected: 0 }], importPreviewError: true,
    });
    await page.addInitScript(() => {
      const host = (window as unknown as Host).__TAURI_INTERNALS__;
      const invoke = host.invoke.bind(host);
      host.invoke = async (command, args, options) => {
        const result = await invoke(command, args, options);
        if (command === "get_local_runtime_state") {
          const labels = ["Студия", "Студия", "Студия", "Редакция", "Дизайн", "Разработка", "Архив", "Лаборатория", "Мастерская", "Резерв", "Длинное-условное-название-подключения-для-проверки-переноса"];
          for (const a of (result as { accounts: AccountSummary[] }).accounts) {
            a.label = labels[Number(a.id.split("_").at(-1)) - 1]!;
            a.identityHint = a.label;
          }
        }
        if (command === "preview_local_account_import_files") {
          const labels = ["Студия", "Редакция", "Архив", "Мастерская"];
          (result as ImportSession).preview.rows.forEach((row, i) => {
            row.label = labels[i]!;
            row.oauthClientKind = i === 1 ? "excel_bps" : "codex";
          });
        }
        return result;
      };
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.locator(".account-bulk-menu summary").click();
    await page.getByRole("menuitem", { name: "Экспортировать все", exact: true }).click();
    const exp = page.getByRole("dialog", { name: "Экспорт аккаунтов" });
    const first = exp.getByRole("group", { name: "Студия", exact: true });
    const group = exp.getByRole("checkbox", { name: "Выбрать Студия", exact: true });
    await expect(group).toHaveJSProperty("indeterminate", true);
    await group.check();
    await expect(first.getByLabel("SIWC 1", { exact: true })).toBeChecked();
    await group.uncheck();
    await first.getByLabel("Codex", { exact: true }).check();
    await expect(first.getByLabel("SIWC 1", { exact: true })).not.toBeChecked();
    const method = first.getByLabel("SIWC 2", { exact: true });
    await method.focus();
    await page.keyboard.press("Space");
    await expect(method).toBeChecked();
    await expect(exp.getByText("Выбрано 10 из 11")).toBeVisible();
    await page.mouse.move(0, 0);
    await checkLayout(exp);
    await exp.screenshot({ path: `output/playwright/transfer-export-ru-${width}.png` });
    const search = exp.getByRole("searchbox", { name: "Найти аккаунт" });
    const searchField = exp.locator(".transfer-search");
    await search.click();
    await search.fill("без совпадений");
    await expect(exp.getByText("Аккаунты не найдены")).toBeVisible();
    await expect(exp.getByLabel("Выбрать найденные подключения")).toBeDisabled();
    await expect(search).toHaveCSS("outline-style", "none");
    await expect(searchField).toHaveCSS("outline-style", "none");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Shift+Tab");
    await expect(search).toBeFocused();
    await expect(searchField).toHaveCSS("outline-width", "2px");
    await expect(search).toHaveCSS("outline-style", "none");
    await search.fill("Студия");
    await exp.getByLabel("Выбрать найденные подключения").check();
    await exp.getByLabel("Выбрать найденные подключения").uncheck();
    await expect(exp.getByText("Выбрано 8 из 11")).toBeVisible();
    await method.check();
    await exp.getByRole("button", { name: "Скачать JSON" }).click();
    const [saved] = await calls(page, "export_local_accounts");
    expect(saved?.accountIds).toHaveLength(9);
    expect(saved?.accountIds).toContain("account_synthetic_3");
    expect(saved?.accountIds).not.toContain("account_synthetic_2");
    await page.getByRole("button", { name: "Импорт", exact: true }).click();
    const imp = page.getByRole("dialog", { name: "Импорт аккаунтов" });
    await imp.getByRole("button", { name: "Выбрать файлы" }).click();
    await expect(imp.getByLabel("Выбрать Мастерская для импорта")).toBeDisabled();
    const submit = imp.getByRole("button", { name: "Импортировать: 2" });
    await expect(submit).toBeDisabled();
    await imp.getByRole("radio", { name: "Настройки Relay" }).check();
    await expect(submit).toBeEnabled();
    await checkLayout(imp);
    await imp.screenshot({ path: `output/playwright/transfer-import-ru-${width}.png` });
    await imp.getByRole("button", { name: "Другой источник" }).click();
    await expect(imp.getByRole("button", { name: "Выбрать файлы" })).toBeVisible();
    expect(await calls(page, "cancel_local_account_import")).toHaveLength(1);
    expect(await calls(page, "confirm_local_account_import")).toHaveLength(0);
  });
}

test("password-protected export is download-only and a dropped file needs its password before review", async ({ page }) => {
  await installTauriMock(page, { mode: "local", populated: true, locale: "en" });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.locator(".account-bulk-menu summary").click();
  await page.getByRole("menuitem", { name: "Export all", exact: true }).click();
  const exp = page.getByRole("dialog", { name: "Export accounts" });
  await exp.getByRole("checkbox", { name: "Protect file with a password" }).check();
  const download = exp.getByRole("button", { name: "Download .age" });
  await expect(download).toBeDisabled();
  await expect(exp.getByRole("button", { name: "Copy JSON" })).toBeDisabled();
  const pass = "synthetic file passphrase";
  const password = exp.getByLabel("File password (at least 12 characters)");
  await expect(password).toHaveAttribute("type", "password");
  await password.fill(pass);
  await download.click();
  await expect(exp).toHaveCount(0);
  expect(await calls(page, "export_local_accounts")).toEqual([expect.objectContaining({ format: "zenith", destination: "download", filePassword: pass })]);

  const path = "C:\\Temp\\synthetic-zenith.json.age";
  await page.evaluate(({ path, pass }) => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      if (command === "preview_local_account_import_files") {
        const input = args as { paths?: string[]; filePassword?: string };
        if (input.paths?.[0] !== path) throw new Error("Unexpected file");
        if (input.filePassword === undefined) return { passwordFile: path };
        if (input.filePassword !== pass) throw new Error("Invalid file password");
      }
      return invoke(command, args, options);
    };
  }, { path, pass });
  await emitTauriEvent(page, "tauri://drag-drop", { paths: [path], position: { x: 250, y: 180 } });
  const imp = page.getByRole("dialog", { name: "Import accounts" });
  const unlock = imp.getByRole("button", { name: "Preview import" });
  const secret = imp.getByLabel("File password", { exact: true });
  await expect(secret).toHaveAttribute("type", "password");
  await expect(unlock).toBeDisabled();
  await secret.fill("incorrect");
  await unlock.click();
  await expect(imp.getByRole("alert")).toContainText("Could not open the file");
  await expect(imp.getByRole("checkbox")).toHaveCount(0);
  await secret.fill(pass);
  await unlock.click();
  await expect(imp.getByRole("button", { name: "Import 2", exact: true })).toBeEnabled();
  await expect(secret).toHaveCount(0);
  expect(await calls(page, "confirm_local_account_import")).toHaveLength(0);
});

test("proxy retry does not resubmit credentials or change an account discovered at confirmation", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 1, locale: "en", importConfirmDelayMs: 500 });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    let firstAssignment = true;
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "confirm_local_account_import") (result as ConfirmAccountImportResponse).results[1]!.created = false;
      if (command === "assign_free_local_account_proxies" && firstAssignment) {
        firstAssignment = false;
        throw new Error("Synthetic assignment failure");
      }
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("button", { name: "Import", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Import accounts" });
  await dialog.getByRole("button", { name: "Choose account files" }).click();
  await dialog.getByLabel("Assign a stored proxy").check();
  await dialog.getByRole("button", { name: "Import 2", exact: true }).click();
  await emitTauriEvent(page, "tauri://drag-drop", { paths: ["C:\\Temp\\other-synthetic.json"], position: { x: 260, y: 160 } });
  await expect(dialog.getByRole("alert")).toContainText("Proxy assignment failed");
  await dialog.getByRole("button", { name: "Assign proxies", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(await calls(page, "confirm_local_account_import")).toHaveLength(1);
  expect(await calls(page, "preview_local_account_import_files")).toHaveLength(1);
  expect(await calls(page, "assign_free_local_account_proxies")).toEqual([
    { accountIds: ["account_imported_1"] }, { accountIds: ["account_imported_1"] },
  ]);
});

test("Zenith import groups methods without conflating the selection and authorization", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 650 });
  await installTauriMock(page, { populated: true, locale: "ru", theme: "dark", importBundleProxy: true });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "preview_local_account_import_files") {
        const preview = (result as ImportSession).preview;
        const first = preview.rows[0]!;
        preview.rows = [
          { ...first, itemId: "bps", label: "Студия", sourceName: "zenith", oauthClientKind: "excel_bps",
            bundleRoute: { group: 0, selected: true } },
          { ...first, itemId: "siwc", label: "Студия", sourceName: "zenith", oauthClientKind: "siwc",
            bundleRoute: { group: 0, selected: false } },
          { ...first, itemId: "notes", label: "Редакция", sourceName: "zenith", oauthClientKind: "siwc",
            existing: true, status: "existing", restoreNotes: true },
          { ...first, itemId: "duplicate", label: "Резерв", sourceName: "zenith", oauthClientKind: "excel_bps",
            existing: true, status: "existing" },
        ];
      }
      if (command === "confirm_local_account_import") (result as ConfirmAccountImportResponse).unlinkedGroups = 1;
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("button", { name: "Импорт", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Импорт аккаунтов" });
  await dialog.getByRole("button", { name: "Выбрать файлы" }).click();
  const group = dialog.getByRole("group", { name: "Студия" });
  await expect(group.getByText("Студия", { exact: true })).toHaveCount(1);
  await expect(group.getByText("Выбран в файле")).toBeVisible();
  await expect(group.getByText("Нужен вход")).toBeVisible();
  await expect(dialog.getByText("Дополнить заметки")).toHaveCount(1);
  await expect(dialog.getByRole("checkbox", { name: "Выбрать Редакция для импорта" })).toBeChecked();
  await expect(dialog.getByRole("checkbox", { name: "Выбрать Резерв для импорта" })).toBeDisabled();
  const method = group.getByRole("checkbox", { name: "Выбрать SIWC для импорта" });
  await method.focus();
  await page.keyboard.press("Space");
  await expect(group.getByRole("checkbox", { name: "Выбрать Студия для импорта" })).toHaveJSProperty("indeterminate", true);
  await expect(dialog.getByText("Выбрано 2 из 3")).toBeVisible();
  await page.keyboard.press("Space");
  await expect(dialog.getByText("Выбрано 3 из 3")).toBeVisible();
  const excel = group.getByRole("checkbox", { name: "Выбрать Excel / BPS для импорта", exact: true });
  const pool = dialog.getByRole("checkbox", { name: "Добавить в пул", exact: true });
  await expect(pool).toBeVisible();
  await excel.uncheck();
  await expect(pool).toHaveCount(0);
  await excel.check();
  await dialog.getByRole("radio", { name: "Настройки Relay" }).check();
  await checkLayout(dialog);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: "output/playwright/transfer-import-grouped-ru-390.png" });
  await page.setViewportSize({ width: 1160, height: 760 });
  await checkLayout(dialog);
  await dialog.screenshot({ path: "output/playwright/transfer-import-grouped-ru-1160.png" });
  await dialog.getByRole("button", { name: "Импортировать: 3", exact: true }).click();
  await expect(dialog.getByRole("status")).toContainText("Способы входа сохранены отдельно");
  const [confirmed] = await calls(page, "confirm_local_account_import");
  expect(confirmed?.selectedItemIds).toEqual(["bps", "siwc", "notes"]);
});

test("a bundle with no importable connections shows statuses without a zero-count action", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "preview_local_account_import_files") {
        (result as ImportSession).preview.rows = (result as ImportSession).preview.rows.slice(0, 2).map((row, index) => ({
          ...row,
          label: "Studio",
          oauthClientKind: index === 0 ? "excel_bps" : "siwc",
          sourceName: "zenith",
          existing: true,
          status: "existing",
          bundleRoute: { group: 0, selected: index === 0 },
        }));
      }
      return result;
    };
  });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("button", { name: "Import", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Import accounts" });
  await dialog.getByRole("button", { name: "Choose account files" }).click();
  const group = dialog.getByRole("group", { name: "Studio" });
  await expect(group.getByText("Already added", { exact: true })).toHaveCount(2);
  await expect(dialog.getByRole("button", { name: /^Import/ })).toHaveCount(0);
  await expect(dialog.getByText("0 of 0 selected")).toHaveCount(0);
  await expect(dialog.locator("footer").getByRole("button", { name: "Close" })).toBeEnabled();
});
