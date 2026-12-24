import { expect, test, type Page } from "@playwright/test";
import { checkMoveCapacity, checkTransferMotion, checkTransferSelection } from "@shared/test-fixtures/accountActions";

const revision = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
const csrf = "a".repeat(64);
const envelope = (data: object) => ({ data, meta: { api_version: "1", request_id: revision } });
const accounts = Array.from({ length: 8 }, (_, n) => ({
  id: `01234567-89ab-4cde-8abc-0123456789a${n}`, revision,
  label: n === 0 ? "relay-account-export-layout-fixture@example.test" : `Тестовый аккаунт ${n}`,
  method: n === 0 ? "siwc" : (n % 2 ? "excel_bps" : "codex"), state: "connected", note: "",
  exportable: true, enabled: true, in_pool: false, pool_eligible: false, models_ready: false, health: "unknown",
  quota: { primary: null, secondary: null, updatedAtMs: null, error: null, limitReached: false },
  plan: null, expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
}));

test("Hosted account export keeps the full list and includes notes only on request", async ({ page }, info) => {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/admin/overview", route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: csrf, connection_methods: ["api_key"],
    runtime_workspace: true, local_account_workspace: true,
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: accounts }) }));
  let requests = 0;
  const testPassword = "synthetic-file-password";
  await page.route("**/api/hosted/v1/admin/local-accounts/export", route => {
    const request = route.request();
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(request.postDataJSON()).toEqual({
      ids: [accounts[0]!.id], password: testPassword, ...(requests === 1 ? { include_notes: true } : {}),
    });
    requests++;
    return requests === 1 ? route.fulfill({ status: 500, json: {} })
      : route.fulfill({ status: 200, contentType: "application/octet-stream", body: "synthetic encrypted export" });
  });
  await page.goto("/admin/connections?tab=accounts");
  await page.getByRole("checkbox", { name: "Выбрать все показанные подключения", exact: true }).check();
  await expect(page.getByRole("button", { name: "Перенести в Desktop", exact: true })).toHaveCount(0);
  const open = page.getByRole("button", { name: "Экспорт", exact: true });
  await open.click();
  const dialog = page.getByRole("dialog", { name: "Экспорт аккаунтов" });
  const selectAll = dialog.getByRole("checkbox", { name: "Выбрать все", exact: true });
  await expect(selectAll).toBeFocused();
  await expect(dialog.getByText("Выбрано 8 из 8")).toBeVisible();
  await checkTransferSelection(dialog.locator(".account-export-item-choice").first(), selectAll, expect);
  await page.keyboard.press("Escape");
  await expect(open).toBeFocused();
  await open.click();
  const save = dialog.getByRole("button", { name: "Скачать .age", exact: true });
  const password = dialog.getByLabel("Пароль файла", { exact: true });
  const notes = dialog.getByRole("checkbox", { name: "Включить заметки", exact: true });
  const notesHint = "В экспорт попадут почта, телефон, пароль и секрет 2FA.";
  await expect(notes).not.toBeChecked();
  await expect(notes).toHaveAccessibleDescription(notesHint);
  await checkTransferMotion(notes, expect);
  await checkTransferMotion(notes, expect);
  await expect(notes).not.toBeChecked();
  await expect(password).toHaveAttribute("type", "password");
  await expect(password).toHaveAccessibleDescription("Не менее 12 символов.");
  await expect(dialog.getByText("Проверка файла")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: /JSON/ })).toHaveCount(0);
  await expect(dialog.getByRole("searchbox")).toHaveCount(0);
  await expect(dialog.getByRole("group")).toHaveCount(accounts.length);
  await expect(dialog.locator("footer")).toHaveText(/^Отмена\s*Скачать \.age$/);
  await selectAll.uncheck();
  await password.fill("short");
  await expect(save).toBeDisabled();
  const last = dialog.getByRole("group", { name: accounts.at(-1)!.label, exact: true }).getByRole("checkbox");
  await last.check();
  await expect(dialog.getByText("Выбрано 1 из 8")).toBeVisible();
  await expect(selectAll).toHaveAttribute("aria-checked", "mixed");
  await last.uncheck();
  await dialog.getByRole("group", { name: accounts[0]!.label, exact: true }).getByRole("checkbox").check();
  await expect(dialog.getByText("Выбрано 1 из 8")).toBeVisible();
  await expect(save).toBeDisabled();
  expect(requests).toBe(0);
  await password.fill(testPassword);
  await expect(save).toBeEnabled();
  await expect.poll(() => dialog.evaluate(el => {
    const { top, right, bottom, left } = el.getBoundingClientRect();
    const footer = el.querySelector("footer")!.getBoundingClientRect();
    const contents = Array.from(el.querySelectorAll(".dialog-body, .account-export-list, footer"));
    const names = Array.from(el.querySelectorAll(".account-export-item-name"));
    const middle = (node: Element) => {
      const rect = node.getBoundingClientRect();
      return rect.top + rect.height / 2;
    };
    return top >= 0 && left >= 0 && right <= innerWidth && bottom <= innerHeight
      && footer.bottom <= bottom && contents.every(node => node.scrollWidth <= node.clientWidth + 1)
      && names.every(name => {
        const method = name.parentElement!.querySelector(".account-export-item-method")!;
        return getComputedStyle(name).whiteSpace === "nowrap" && Math.abs(middle(name) - middle(method)) < 1;
      });
  })).toBe(true);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: info.outputPath("hosted-account-export.png"), animations: "disabled" });
  await save.click();
  await expect(dialog.getByRole("alert")).toHaveText("Не удалось экспортировать. Обновите список и попробуйте ещё раз.");
  await expect(dialog.getByText("Выбрано 1 из 8")).toBeVisible();
  await notes.check();
  await expect(dialog.getByText(notesHint, { exact: true })).toBeVisible();
  await dialog.screenshot({ path: info.outputPath("hosted-account-export-with-notes.png"), animations: "disabled" });
  await expect(save).toBeEnabled();
  const download = page.waitForEvent("download");
  await password.press("Enter");
  expect((await download).suggestedFilename()).toBe("zenith.json.age");
  await expect(dialog).toHaveCount(0);
  expect(requests).toBe(2);
});

async function mountEmbeddedMove(page: Page, items: object[], onMove: (selection: { id: string; revision: string }[]) => void) {
  let inventory = items;
  await page.exposeFunction("fixtureMove", (selection: { id: string; revision: string }[]) => {
    onMove(selection);
    inventory = [];
  });
  await page.addInitScript(() => {
    type Command = { kind: string; id: string; selection?: unknown };
    const host = new EventTarget();
    let pending = false;
    Object.assign(globalThis, {
      __RELAY_HOSTED_DESKTOP__: { integrated: true, locale: "ru", nativeAccountMove: 1 },
      chrome: { ...Reflect.get(globalThis, "chrome"), webview: Object.assign(host, {
        async postMessage(command: Command) {
          let error = null;
          if (command.kind === "account-move") {
            await Reflect.get(globalThis, "fixtureMove")(command.selection);
            pending = true;
            error = "account_move_unavailable";
          } else if (command.kind === "account-move-resume") {
            if (!pending) throw new Error("No pending move");
            pending = false;
          } else if (command.kind !== "account-move-status") return;
          host.dispatchEvent(new MessageEvent("message", {
            data: { kind: "account-move-result", id: command.id, pending, error },
          }));
        },
      }) },
    });
  });
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/admin/overview", route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: csrf, runtime_workspace: true, local_account_workspace: true,
    connection_methods: ["api_key"], session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: inventory }) }));
  await page.goto("/admin/connections?tab=accounts");
  await page.getByRole("checkbox", { name: "Выбрать все показанные подключения", exact: true }).check();
}

test("embedded Hosted counts all saved methods before confirming a move", async ({ page }) => {
  const items = Array.from({ length: 17 }, (_, i) => ({
    ...accounts[0]!, id: `01234567-89ab-4cde-8abc-${String(i + 1).padStart(12, "0")}`,
    label: `Fixture ${i}`, methods: ["siwc", "codex"],
  }));
  await mountEmbeddedMove(page, items, () => { throw new Error("Unexpected move without confirmation"); });
  await checkMoveCapacity(page.getByRole("button", { name: "Перенести в Desktop", exact: true }), page.locator(".local-account-card"), expect);
});

test("embedded Hosted moves the selected sign-in and resumes after the card disappears", async ({ page }) => {
  const account = { ...accounts[1]!, card_id: accounts[0]!.id, trash_revision: "fb7cb0a1-da1e-4f6f-af27-cb7bdbdbdf27" };
  await mountEmbeddedMove(page, [account], selection => {
    expect(selection).toEqual([{ id: account.id, revision: account.trash_revision }]);
  });
  await page.getByRole("button", { name: "Перенести в Desktop", exact: true }).click();
  const confirmation = page.getByRole("dialog", { name: "Перенести в Desktop", exact: true });
  await confirmation.getByRole("button", { name: "Перенести", exact: true }).click();
  await expect(page.getByText(account.label, { exact: true })).toHaveCount(0);
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  const moveError = page.getByRole("alert").filter({ hasText: "Доверенное подключение недоступно." });
  await expect(moveError).toBeVisible();
  await page.keyboard.press("Escape");
  const resume = page.getByRole("button", { name: "Продолжить перенос", exact: true });
  await resume.click();
  await expect(resume).toHaveCount(0);
  await expect(moveError).toHaveCount(0);
  await expect(page.locator(".global-feedback.success")).toHaveText("Перенос завершён.");
});
