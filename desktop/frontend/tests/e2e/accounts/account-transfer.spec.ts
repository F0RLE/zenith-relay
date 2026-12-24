import { expect, test, type Locator, type Page } from "../../support/bun-playwright";
import { checkMoveCapacity, checkTransferSelection } from "@shared/test-fixtures/accountActions";
import { exportOptions, openAccountImport, openAllAccountsExport, selectAllAccounts } from "../account-selection";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";
import type { AccountSummary, ConfirmAccountImportResponse, ImportSession } from "@/features/relay/api/types";

type Host = {
  __TAURI_INTERNALS__: { invoke(command: string, args?: unknown, options?: unknown): Promise<unknown> };
  __TAURI_TEST_INVOKES__: { command: string; args: { input?: { accountIds?: string[]; selectedItemIds?: string[] } } }[];
};
const calls = (page: Page, name: string) => page.evaluate((command) =>
  (window as unknown as Host).__TAURI_TEST_INVOKES__.filter((c) => c.command === command).map((c) => c.args.input), name);

test("Desktop counts all saved methods before confirming a move", async ({ page }) => {
  const groups = Array.from({ length: 17 }, (_, index) => ({ members: [2 * index, 2 * index + 1], selected: 2 * index }));
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true,
    accountRouteGroups: groups, accountRouteKinds: groups.flatMap(() => ["codex", "siwc"] as const),
  });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const dispatch = host.invoke.bind(host);
    host.invoke = async (command, args, options) => command === "local_account_move_status"
      ? { target: { origin: "https://localhost:14742", workspace: "065ccf3b-6c7d-4469-a582-56de83547fc2" }, pending: null }
      : dispatch(command, args, options);
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const toolbar = await selectAllAccounts(page);
  await checkMoveCapacity(toolbar.getByRole("button", { name: "Move to server", exact: true }), page.locator(".account-card"), expect);
});

test("moving Desktop accounts requires a connected server and can resume with no cards left", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, accountRouteKinds: ["excel_bps"] });
  const target = { origin: "https://localhost:14742", workspace: "065ccf3b-6c7d-4469-a582-56de83547fc2" };
  await page.addInitScript(target => {
    let connected = false;
    let pending = false;
    let emptied = false;
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const dispatch = host.invoke.bind(host);
    window.addEventListener("fixture-connect-server", () => { connected = true; });
    host.invoke = async (command, args, options) => {
      if (command === "local_account_move_status") return { target: connected ? target : null, pending: pending ? target : null };
      if (command === "move_local_accounts") {
        const { target: destination, ids } = args as { target: typeof target; ids: string[] };
        if (JSON.stringify(destination) !== JSON.stringify(target)) throw new Error("Unexpected move target");
        if (ids.length) {
          if (ids.join() !== "account_synthetic_1") throw new Error("Unexpected selection");
          pending = true;
          emptied = true;
          throw "account_move_unavailable";
        }
        if (!pending) throw new Error("No pending move");
        pending = false;
        return;
      }
      const result = await dispatch(command, args, options);
      return command === "get_local_runtime_state" && emptied ? { ...result as object, accounts: [] } : result;
    };
  }, target);
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const toolbar = await selectAllAccounts(page);
  const move = toolbar.getByRole("button", { name: "Move to server", exact: true });
  await expect(move).toHaveCount(0);
  await page.evaluate(() => {
    window.dispatchEvent(new Event("fixture-connect-server"));
    window.dispatchEvent(new Event("focus"));
  });
  await move.click();
  const confirm = page.getByRole("dialog", { name: "Move to server" });
  await expect(confirm).toContainText(target.origin);
  await confirm.getByRole("button", { name: "Move", exact: true }).click();
  const resume = page.getByRole("button", { name: "Resume account move" });
  await expect(toolbar).toHaveCount(0);
  await resume.click();
  await expect(resume).toHaveCount(0);
  await expect(page.getByText("Account move completed.", { exact: true })).toBeVisible();
});

async function checkLayout(dialog: Locator) {
  await expect.poll(() => dialog.evaluate((el) => {
    const footer = el.querySelector("footer")!.getBoundingClientRect();
    return footer.top >= 36 && footer.bottom <= innerHeight && footer.left >= 0 && footer.right <= innerWidth &&
      [...el.querySelectorAll<HTMLElement>(".relay-dialog-body,.import-preview,.transfer-list,.account-export-list,footer,footer button")]
        .every((node) => node.scrollWidth <= node.clientWidth + 1);
  })).toBe(true);
}

test("import menu is keyboard accessible and cancelling the file picker does not create a session", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      return command === "preview_local_account_import_files" ? null : result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const trigger = page.getByRole("button", { name: "Import", exact: true });
  const menu = page.getByRole("menu", { name: "Import accounts" });
  await trigger.press("Enter");
  await expect(menu.getByRole("menuitem")).toHaveCount(2);
  await expect(menu.getByRole("menuitem", { name: "Choose account files" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Paste text" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
  await trigger.click();
  await expect(menu).toBeVisible();
  await trigger.click();
  await expect(menu).toBeHidden();
  const paste = await openAccountImport(page, "paste");
  await expect(paste.getByLabel("Account data or tokens")).toBeFocused();
  await expect(paste.getByRole("button", { name: "Preview import" })).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
  expect(await calls(page, "preview_local_account_import_files")).toHaveLength(0);
  expect(await calls(page, "preview_local_account_import_text")).toHaveLength(0);
  const dialog = await openAccountImport(page, "files");
  await expect.poll(() => calls(page, "preview_local_account_import_files")).toHaveLength(1);
  await expect(dialog).toHaveCount(0);
  await expect(trigger).toBeFocused();
  expect(await calls(page, "confirm_local_account_import")).toHaveLength(0);
  expect(await calls(page, "cancel_local_account_import")).toHaveLength(0);
});

test("dropped Zenith file replaces the export menu and counts linked methods as one account", async ({ page }) => {
  await installTauriMock(page, { exportProtection: false, locale: "en", populated: true, proxyCount: 0 });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "preview_local_account_import_files") {
        const { preview } = result as ImportSession;
        preview.rows = preview.rows.slice(0, 2).map((row, i) => ({
          ...row, sourceName: "zenith", label: "Studio", bundleRoute: { group: 0, selected: i === 0 },
          oauthClientKind: i === 0 ? "codex" : "siwc",
        }));
      }
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const toolbar = await selectAllAccounts(page);
  await toolbar.getByRole("button", { name: /^Export selected/ }).click();
  await expect(page.getByRole("menu", { name: "Export accounts" })).toBeVisible();
  await emitTauriEvent(page, "tauri://drag-drop", { paths: ["C:\\Temp\\synthetic.json"], position: { x: 250, y: 180 } });
  const dialog = page.getByRole("dialog", { name: "Import accounts" });
  const add = dialog.getByRole("button", { name: "Add 1 account", exact: true });
  await expect(dialog.getByRole("button", { name: "Import and link" })).toBeEnabled();
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Options" })).toHaveCount(0);
  const method = dialog.getByRole("checkbox", { name: "Select SIWC for import" });
  await expect(method).toHaveAccessibleDescription(/Sign-in required/);
  await method.uncheck();
  await expect(method).not.toBeChecked();
  await expect(add).toBeEnabled();
  expect(await calls(page, "confirm_local_account_import")).toHaveLength(0);
  expect(await calls(page, "export_local_accounts")).toHaveLength(0);
  await add.click();
  await expect(dialog).toHaveCount(0);
  const [confirmed] = await calls(page, "confirm_local_account_import");
  expect(confirmed?.selectedItemIds).toEqual(["import_0123456789abcdef"]);
  expect(confirmed).not.toHaveProperty("linkBundleMethods");
  expect(confirmed).not.toHaveProperty("useBundleProxies");
});

test("import selects accounts in place, keeps sign-in status on the right row and confirms only the selection", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 560 });
  await installTauriMock(page, { locale: "ru", theme: "light", populated: true, importBundleProxy: true });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "preview_local_account_import_files") {
        const { preview } = result as ImportSession;
        preview.rows = preview.rows.slice(0, 2).map((row, i) => ({
          ...row, label: i ? "Редакция" : "Студия", oauthClientKind: i ? "excel_bps" : "siwc",
        }));
      }
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const dialog = await openAccountImport(page, "files", "ru");
  const studio = dialog.getByLabel("Выбрать Студия для импорта");
  const editorial = dialog.getByLabel("Выбрать Редакция для импорта");
  const add = dialog.locator("footer .primary");
  await expect(add).toHaveText("Добавить 2 аккаунта");
  await expect(dialog.getByRole("button", { name: /Изменить|Готово/ })).toHaveCount(0);
  await expect(dialog.getByRole("listitem")).toHaveCount(2);
  await expect(studio).toBeChecked();
  await expect(studio).toHaveAccessibleDescription(/Нужен вход/);
  await expect(editorial).not.toHaveAccessibleDescription(/Нужен вход/);
  await expect(dialog.getByRole("listitem").filter({ hasText: "Студия" }).getByText("Нужен вход")).toBeVisible();
  await expect(dialog.getByLabel("Импортировать прокси вместе с аккаунтами")).not.toBeChecked();
  await checkLayout(dialog);
  await dialog.getByText("Студия", { exact: true }).click();
  await expect(studio).not.toBeChecked();
  await expect(add).toHaveText("Добавить 1 аккаунт");
  await editorial.press("Space");
  await expect(add).toBeDisabled();
  await expect(add).toHaveText("Добавить");
  await editorial.press("Space");
  await expect(add).toBeEnabled();
  expect(await calls(page, "confirm_local_account_import")).toHaveLength(0);
  await add.click();
  await expect(dialog).toHaveCount(0);
  expect(await calls(page, "confirm_local_account_import")).toEqual([
    expect.objectContaining({ selectedItemIds: ["import_1111222233334444"] }),
  ]);
});

test("filtered import selects matches only and keeps the full account count on the action", async ({ page }) => {
  await installTauriMock(page, { locale: "ru", populated: true });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "preview_local_account_import_files") {
        const { preview } = result as ImportSession;
        preview.rows = Array.from({ length: 8 }, (_, i) => ({
          ...preview.rows[0]!, itemId: `item_${i}`, label: `${i < 3 ? "Студия" : "Редакция"} ${i}`,
        }));
      }
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const dialog = await openAccountImport(page, "files", "ru");
  const search = dialog.getByRole("searchbox");
  const add = dialog.locator("footer .primary");
  await expect(add).toHaveText("Добавить 8 аккаунтов");
  const before = await search.boundingBox();
  await search.fill("Студия");
  await expect(dialog.getByRole("listitem")).toHaveCount(3);
  await checkTransferSelection(dialog.locator(".transfer-import-row").first(), dialog.getByLabel("Выбрать найденные"), expect);
  await dialog.getByLabel("Выбрать найденные").uncheck();
  await expect(add).toHaveText("Добавить 5 аккаунтов");
  await expect.poll(() => search.boundingBox()).toEqual(before);
  await search.fill("Нет совпадений");
  await expect(dialog.getByLabel("Выбрать найденные")).toBeDisabled();
  await search.clear();
  await expect(dialog.getByLabel("Выбрать все записи")).toHaveJSProperty("indeterminate", true);
  await checkLayout(dialog);
  await add.click();
  await expect(dialog).toHaveCount(0);
  const [confirmed] = await calls(page, "confirm_local_account_import");
  expect(confirmed?.selectedItemIds).toEqual(["item_3", "item_4", "item_5", "item_6", "item_7"]);
});

for (const width of [1160, 390]) {
  test(`Russian account transfers keep their selections and actions at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 390 ? 650 : 840 });
    await installTauriMock(page, {
      exportProtection: false, mode: "local", locale: "ru", theme: width === 390 ? "light" : "dark", populated: true, importBundleProxy: true,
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
    await openAllAccountsExport(page, "ru");
    const exp = page.getByRole("dialog", { name: "Экспорт аккаунтов" });
    const selection = exp.getByRole("region", { name: "Способы входа", exact: true });
    const first = selection.getByRole("group", { name: "Студия", exact: true });
    const group = exp.getByRole("checkbox", { name: "Выбрать Студия", exact: true });
    await checkTransferSelection(first.locator(".account-export-item-choice"), exp.getByLabel("Выбрать все подключения"), expect);
    await expect(exp.getByText("Аккаунтов: 9 · Способов входа: 11 из 11")).toBeVisible();
    await expect(first.getByLabel("SIWC 1", { exact: true })).toBeChecked();
    await group.uncheck();
    await first.getByLabel("Codex", { exact: true }).check();
    await expect(first.getByLabel("SIWC 1", { exact: true })).not.toBeChecked();
    const method = first.getByLabel("SIWC 2", { exact: true });
    const pill = first.locator(".account-export-method").filter({ hasText: "SIWC 2" });
    const widthBefore = await pill.evaluate(el => el.getBoundingClientRect().width);
    await expect(pill.locator(".relay-selection-mark")).toBeHidden();
    await method.focus();
    await page.keyboard.press("Space");
    await expect(method).toBeChecked();
    await expect(pill.locator(".relay-selection-mark")).toBeVisible();
    expect(await pill.evaluate(el => el.getBoundingClientRect().width)).toBe(widthBefore);
    await expect(exp.getByText("Аккаунтов: 9 · Способов входа: 10 из 11")).toBeVisible();
    await expect(exp.getByRole("searchbox")).toHaveCount(0);
    await expect(selection.getByRole("group")).toHaveCount(9);
    await expect.poll(() => first.evaluate(row => {
      const methods = Array.from(row.querySelectorAll(".account-export-method"), pill => pill.getBoundingClientRect());
      return methods.length === 3 && methods.every(pill => pill.top === methods[0]!.top);
    })).toBe(true);
    await page.mouse.move(0, 0);
    await checkLayout(exp);
    await exp.screenshot({ path: `output/playwright/transfer-export-ru-${width}.png` });
    await group.check();
    await group.uncheck();
    await expect(exp.getByText("Аккаунтов: 8 · Способов входа: 8 из 11")).toBeVisible();
    await method.check();
    await exp.getByRole("button", { name: "Скачать JSON" }).click();
    const [saved] = await calls(page, "export_local_accounts");
    expect(saved?.accountIds).toHaveLength(9);
    expect(saved?.accountIds).toContain("account_synthetic_3");
    expect(saved?.accountIds).not.toContain("account_synthetic_2");
    const imp = await openAccountImport(page, "files", "ru");
    await expect(imp.getByRole("heading", { name: "Импорт аккаунтов" })).toBeVisible();
    await expect(imp.getByLabel("Выбрать Студия для импорта")).toBeChecked();
    await expect(imp.getByLabel("Выбрать Редакция для импорта")).toBeChecked();
    await expect(imp.getByLabel("Выбрать Архив для импорта")).not.toBeChecked();
    await expect(imp.getByLabel("Выбрать все записи")).toHaveJSProperty("indeterminate", true);
    await expect(imp.getByRole("listitem").filter({ hasText: "Мастерская" })).toContainText("Некорректно");
    await expect(imp.getByLabel("Выбрать Мастерская для импорта")).toBeDisabled();
    const submit = imp.getByRole("button", { name: "Добавить 2 аккаунта", exact: true });
    await expect(imp.getByRole("radio")).toHaveCount(0);
    await expect(imp.getByRole("checkbox", { name: "Импортировать прокси вместе с аккаунтами", exact: true })).not.toBeChecked();
    await expect(submit).toBeEnabled();
    await checkLayout(imp);
    await imp.screenshot({ path: `output/playwright/transfer-import-ru-${width}.png` });
    await imp.getByRole("button", { name: "Другой источник" }).click();
    await expect(page.getByRole("menuitem", { name: "Выбрать файлы" })).toBeFocused();
    expect(await calls(page, "cancel_local_account_import")).toHaveLength(1);
    expect(await calls(page, "confirm_local_account_import")).toHaveLength(0);
  });
}

test("password-protected export is download-only and a dropped file needs its password before review", async ({ page }) => {
  await installTauriMock(page, { exportProtection: false, mode: "local", populated: true, locale: "en" });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await openAllAccountsExport(page);
  const exp = page.getByRole("dialog", { name: "Export accounts" });
  const advanced = exportOptions(exp);
  await advanced.click();
  const notes = exp.getByRole("checkbox", { name: "Include notes", exact: true });
  await expect(notes).not.toBeChecked();
  await notes.check();
  await exp.getByRole("checkbox", { name: "Protect file with a password" }).check();
  const download = exp.getByRole("button", { name: "Download .age" });
  await expect(download).toBeDisabled();
  await expect(exp.getByRole("button", { name: "Copy JSON" })).toHaveCount(0);
  await advanced.click();
  await expect(advanced.getByText("Zenith · Notes · Password required", { exact: true })).toBeVisible();
  await expect(download).toHaveAccessibleDescription("Password required");
  await advanced.click();
  const pass = "synthetic file passphrase";
  const password = exp.getByLabel("File password (at least 12 characters)");
  await expect(password).toHaveAttribute("type", "password");
  await password.fill("short");
  await advanced.click();
  await expect(advanced.getByText("Zenith · Notes · Check password", { exact: true })).toBeVisible();
  await expect(download).toBeDisabled();
  await advanced.click();
  await password.fill(pass);
  const all = exp.getByRole("checkbox", { name: "Select all connections" });
  await all.uncheck();
  await expect(download).toBeDisabled();
  await all.check();
  await expect(password).toHaveValue(pass);
  await advanced.click();
  await expect(advanced.getByText("Zenith · Notes · Password", { exact: true })).toBeVisible();
  await expect(exp.getByRole("button", { name: "Copy JSON" })).toHaveCount(0);
  await download.click();
  await expect(exp).toHaveCount(0);
  expect(await calls(page, "export_local_accounts")).toEqual([
    expect.objectContaining({ format: "zenith", destination: "download", filePassword: pass, includeNotes: true }),
  ]);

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
  await expect(imp.getByRole("heading", { name: "Import accounts" })).toBeVisible();
  await expect(imp.getByRole("button", { name: "Add 2 accounts", exact: true })).toBeEnabled();
  await expect(secret).toHaveCount(0);
  expect(await calls(page, "confirm_local_account_import")).toHaveLength(0);
});

test("an incomplete import receipt cannot be mistaken for success or replayed", async ({ page }) => {
  await installTauriMock(page, { populated: true, locale: "en" });
  await page.addInitScript(() => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "confirm_local_account_import") (result as ConfirmAccountImportResponse).results.pop();
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const dialog = await openAccountImport(page, "files");
  await dialog.getByRole("button", { name: "Add 2 accounts", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("Some records may have been saved");
  await expect(dialog.getByRole("button", { name: "Add 2 accounts" })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Close", exact: true }).last().click();
  await expect(dialog).toHaveCount(0);
  expect(await calls(page, "confirm_local_account_import")).toHaveLength(1);
});

for (const partial of [false, true]) test(`proxy retry does not resubmit credentials or change an account discovered at confirmation, partial=${partial}`, async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 1, locale: "en", importConfirmDelayMs: 500 });
  await page.addInitScript(partial => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    let firstAssignment = true;
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "confirm_local_account_import") (result as ConfirmAccountImportResponse).results[1]!.created = false;
      if (command === "assign_free_local_account_proxies" && firstAssignment) {
        firstAssignment = false;
        if (partial) return { assigned: 0, unchanged: 0, unavailable: 1 };
        throw new Error("Synthetic assignment failure");
      }
      return result;
    };
  }, partial);
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const dialog = await openAccountImport(page, "files");
  await dialog.getByRole("button", { name: "Options" }).click();
  await dialog.getByLabel("Assign a stored proxy").check();
  await dialog.getByRole("button", { name: "Add 2 accounts", exact: true }).click();
  await emitTauriEvent(page, "tauri://drag-drop", { paths: ["C:\\Temp\\other-synthetic.json"], position: { x: 260, y: 160 } });
  await expect(dialog.getByRole("alert")).toContainText(partial ? "Accounts without a proxy: 1" : "Proxy assignment was not confirmed");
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
  const dialog = await openAccountImport(page, "files", "ru");
  await expect(dialog.getByRole("button", { name: "Импортировать и связать" })).toBeEnabled();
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
  await expect(dialog.getByRole("button", { name: "Импортировать: 2" })).toBeEnabled();
  await page.keyboard.press("Space");
  await expect(dialog.getByRole("button", { name: "Импортировать и связать" })).toBeEnabled();
  const excel = group.getByRole("checkbox", { name: "Выбрать Excel для импорта", exact: true });
  const pool = dialog.getByRole("checkbox", { name: "Добавить в пул", exact: true });
  await dialog.getByRole("button", { name: "Параметры" }).click();
  await expect(pool).toBeVisible();
  await excel.uncheck();
  await expect(pool).toHaveCount(0);
  await excel.check();
  await expect(dialog.getByRole("checkbox", { name: "Импортировать прокси вместе с аккаунтами", exact: true })).not.toBeChecked();
  await checkLayout(dialog);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: "output/playwright/transfer-import-grouped-ru-390.png" });
  await page.setViewportSize({ width: 1160, height: 760 });
  await checkLayout(dialog);
  await dialog.screenshot({ path: "output/playwright/transfer-import-grouped-ru-1160.png" });
  await dialog.getByRole("button", { name: "Импортировать и связать", exact: true }).click();
  await expect(dialog.getByRole("status")).toContainText("Способы входа сохранены отдельно");
  const [confirmed] = await calls(page, "confirm_local_account_import");
  expect(confirmed?.selectedItemIds).toEqual(["bps", "siwc", "notes"]);
  expect(confirmed).toMatchObject({ linkBundleMethods: true });
  expect(confirmed).toMatchObject({ useBundleProxies: false });
});

for (const retry of [true, false]) test(`Zenith links only the saved sibling on ${retry ? "retry" : "reopen"}`, async ({ page }) => {
  await installTauriMock(page, { populated: true, locale: "en" });
  await page.addInitScript(retry => {
    const host = (window as unknown as Host).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "preview_local_account_import_files") {
        const preview = (result as ImportSession).preview;
        const row = { ...preview.rows[0]!, sourceName: "zenith", label: "Studio" };
        preview.rows = [
          { ...row, itemId: "excel", oauthClientKind: "excel_bps", bundleRoute: { group: 0, selected: true } },
          { ...row, itemId: "siwc", oauthClientKind: "siwc", bundleRoute: { group: 0, selected: false },
            existing: !retry, defaultSelected: retry, status: retry ? "ready" : "existing" },
          { ...row, itemId: "codex", oauthClientKind: "codex", bundleRoute: { group: 0, selected: false }, defaultSelected: false },
        ];
      }
      if (command === "confirm_local_account_import" && retry) {
        const reply = result as ConfirmAccountImportResponse;
        if (reply.results.length === 2) reply.results[0] = { itemId: "excel", status: "failed", created: false };
      }
      return result;
    };
  }, retry);
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const dialog = await openAccountImport(page, "files");
  const link = dialog.getByRole("button", { name: "Import and link", exact: true });
  if (retry) {
    await link.click();
    await expect(dialog.getByRole("alert")).toContainText("Some accounts were not imported");
  }
  await link.click();
  await expect(dialog).toHaveCount(0);
  const requests = await calls(page, "confirm_local_account_import");
  expect(requests).toHaveLength(retry ? 2 : 1);
  if (retry) expect(requests[0]).not.toHaveProperty("linkSavedItemIds");
  expect(requests.at(-1)).toMatchObject({
    selectedItemIds: ["excel"], linkBundleMethods: true, linkSavedItemIds: ["siwc"],
  });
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
  const dialog = await openAccountImport(page, "files");
  const group = dialog.getByRole("group", { name: "Studio" });
  await expect(group.getByText("Already added", { exact: true })).toHaveCount(2);
  await expect(dialog.getByRole("button", { name: /^Import/ })).toHaveCount(0);
  await expect(dialog.getByText("0 of 0 selected")).toHaveCount(0);
  await expect(dialog.locator("footer").getByRole("button", { name: "Close" })).toBeEnabled();
});
