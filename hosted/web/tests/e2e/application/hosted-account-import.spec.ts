import { expect, test } from "@playwright/test";

test("Hosted account import distinguishes a rejected password, a lost write and a skipped duplicate", async ({ page }, info) => {
  const id = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
  const api = "**/api/hosted/v1";
  const accounts = `${api}/admin/local-accounts`;
  const envelope = (data: object) => ({ data, meta: { api_version: "1", request_id: id } });
  const rows = [
    { item_id: "import_0000000000000001", label: "Fixture A", method: "siwc", state: "sign_in_required" },
    { item_id: "import_0000000000000002", label: "Fixture B", method: "codex", state: "sign_in_required" },
    { item_id: "import_0000000000000003", label: "Fixture duplicate", method: "codex", state: "duplicate" },
  ];
  const prepareReply = Promise.withResolvers<void>();
  const batchReply = Promise.withResolvers<void>();
  const singleReply = Promise.withResolvers<void>();
  let reviews = 0, reads = 0, writes = 0;
  await page.route(`${api}/public/config`, route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route(`${api}/admin/overview`, route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: ["api_key"],
    runtime_workspace: true, local_account_workspace: true,
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route(accounts, route => {
    reads++;
    return route.fulfill({ json: envelope({ items: [] }) });
  });
  await page.route(`${accounts}/import`, async route => {
    if (++reviews === 1) {
      await prepareReply.promise;
      return route.fulfill({ status: 400, json: { error: { code: "local_import_password" } } });
    }
    return route.fulfill({ json: envelope({ id, rows }) });
  });
  await page.route(`${accounts}/import/${id}`, async route => {
    writes++;
    const { item_ids } = route.request().postDataJSON();
    if (item_ids.length === 2) {
      expect(item_ids).toEqual(rows.slice(0, 2).map(row => row.item_id));
      await batchReply.promise;
      return writes === 1 ? route.fulfill({ status: 500, json: {} }) : route.fulfill({ json: envelope({ imported: 1 }) });
    }
    expect(item_ids).toEqual([rows[0]!.item_id]);
    await singleReply.promise;
    return route.fulfill({ json: envelope({ imported: 1 }) });
  });

  await page.goto("/admin/connections?tab=accounts");
  const open = page.getByRole("button", { name: "Импорт", exact: true });
  await open.click();
  const dialog = page.getByRole("dialog", { name: "Импорт учётных записей" });
  const status = dialog.getByRole("status");
  const close = dialog.getByRole("button", { name: "Закрыть", exact: true });
  const password = dialog.getByLabel("Пароль файла", { exact: true });
  const review = dialog.getByRole("button", { name: "Просмотреть", exact: true });
  await dialog.locator('input[type="file"]').setInputFiles({
    name: "fixture.age", mimeType: "application/octet-stream", buffer: Buffer.from("synthetic archive"),
  });
  await expect(password).toBeFocused();
  await password.fill("wrong-fixture-password");
  await review.click();
  await expect(status).toHaveText("Подготавливаем импорт…");
  await expect(status).toBeFocused();
  await expect(close).toBeEnabled();
  await expect(password).toHaveCount(0);
  await expect(review).toHaveCount(0);
  await dialog.screenshot({ path: info.outputPath("account-import-preparing.png"), animations: "disabled" });
  prepareReply.resolve();
  await expect(password).toBeFocused();
  await expect(password).toHaveAccessibleDescription("Неверный пароль или файл повреждён.");
  await password.fill("correct-fixture-password");
  await password.press("Enter");

  const confirmBatch = dialog.getByRole("button", { name: "Импортировать: 2", exact: true });
  await confirmBatch.click();
  await expect(status).toHaveText("Импортируем аккаунты…");
  await expect(close).toBeDisabled();
  await expect(dialog.getByRole("checkbox")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();
  batchReply.resolve();
  await expect(dialog.getByRole("alert")).toHaveText("Импорт не подтверждён. Перед повтором проверьте, какие аккаунты уже добавлены.");
  await expect(confirmBatch).toHaveCount(0);
  const before = reads;
  await dialog.getByRole("button", { name: "Проверить подключения" }).press("Enter");
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => reads).toBeGreaterThan(before);
  expect(writes).toBe(1);
  const inspectAgain = async () => {
    await open.click();
    await dialog.locator('input[type="file"]').setInputFiles({
      name: "fixture.json", mimeType: "application/json", buffer: Buffer.from("[]"),
    });
  };
  await inspectAgain();
  await expect(confirmBatch).toBeEnabled();
  const all = dialog.getByRole("checkbox", { name: "Выбрать все", exact: true });
  const first = dialog.getByRole("checkbox", { name: "Выбрать: Fixture A", exact: true });
  await dialog.getByRole("checkbox", { name: "Выбрать: Fixture B", exact: true }).uncheck();
  await expect(all).toHaveAttribute("aria-checked", "mixed");
  await all.check();
  await expect(dialog.getByRole("checkbox", { name: "Выбрать: Fixture duplicate", exact: true })).toBeDisabled();
  await expect(confirmBatch).toBeEnabled();
  await all.uncheck();
  await expect(dialog.getByRole("button", { name: "Импортировать: 0", exact: true })).toBeDisabled();
  await first.check();
  await dialog.getByRole("button", { name: "Импортировать: 1", exact: true }).click();
  await expect(status).toHaveText("Импортируем аккаунт…");
  await expect(status).toBeFocused();
  await dialog.screenshot({ path: info.outputPath("account-import-applying.png"), animations: "disabled" });
  singleReply.resolve();
  await expect(dialog).toHaveCount(0);
  await expect(open).toBeFocused();
  await expect(page.locator(".global-feedback.success")).toHaveText("Импортировано: 1");
  await inspectAgain();
  await confirmBatch.click();
  await expect(dialog).toHaveCount(0);
  await expect(page.locator(".global-feedback.error")).toHaveText("Применено частично");
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("dialog").getByRole("alert")).toContainText("Импортировано: 1. Уже были в списке: 1");
  expect(writes).toBe(3);
});
