import { expect, test } from "@playwright/test";
import type { BuilderCommand, CheckoutDraft } from "@/api/billing/paymentBuilder";

for (const lost of [false, true]) test(`a ${lost ? "lost" : "confirmed"} refund decision is not retried or described as a completed transfer after a failed read`, async ({ page }) => {
  const id = "01234567-89ab-4cde-8abc-0123456789ab";
  const envelope = (data: object) => ({ meta: { api_version: "1", request_id: id }, data });
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/admin/overview", route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: [], runtime_workspace: true,
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  let decisions = 0, failRead = true;
  await page.route(`**/api/hosted/v1/admin/payments/refunds/${id}/options`, route => {
    const { action, operation_id } = route.request().postDataJSON();
    expect(action).toBe("approve");
    decisions++;
    if (lost) return route.abort("failed");
    return route.fulfill({ json: envelope({ applied: true, operation_id }) });
  });
  await page.route(url => url.pathname === "/api/hosted/v1/admin/payments", route => {
    if (decisions && failRead) {
      failRead = false;
      return route.fulfill({ status: 503, json: {} });
    }
    return route.fulfill({ json: envelope({ items: [{ id, payment_id: id, workspace_id: id, label: "Fixture",
      state: decisions ? "queued" : "requested", amount_micro_usd: "120000", requested_at_s: 1780000000, receipt_id: null,
    }], next_before: null }) });
  });
  await page.goto("/admin/payments");
  await page.getByRole("button", { name: "Одобрить", exact: true }).click();
  await page.getByRole("button", { name: "Подтвердить возврат" }).click();
  const status = lost ? "Решение не подтверждено" : "Решение принято, но список не обновился";
  await expect(page.getByRole("alert")).toContainText(status);
  if (lost) {
    await page.getByRole("button", { name: "Обновить возвраты" }).click();
    await expect.poll(() => failRead).toBe(false);
    await expect(page.getByRole("alert")).toContainText(status);
  }
  await expect(page.getByRole("button", { name: /Одобрить|Подтвердить возврат/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Обновить возвраты" }).click();
  await expect(page.getByText("Одобрено · ожидает отправки")).toBeVisible();
  expect(decisions).toBe(1);
});

test("checkout draft adds methods by adapter and removes only the detached adapter's methods", async ({ page }) => {
  const first = "01234567-89ab-4cde-8abc-0123456789ab";
  const second = "11234567-89ab-4cde-8abc-0123456789ab";
  const envelope = (data: object) => ({ meta: { api_version: "1", request_id: first }, data });
  const method = { code: "card", label: "Card", fee_minor: 0 };
  const adapters = [
    { id: first, label: "Fixture A", methods: [{ ...method, merchant_pays: true, customer_pays: true }] },
    { id: second, label: "Fixture B", methods: [{ ...method, merchant_pays: false, customer_pays: true }] },
  ];
  let draft: CheckoutDraft = { connections: [], methods: [], minimum_credit_minor: 100,
    quick_amounts: [500], custom_amount: true, open_limit: 3 };
  let revision = 1;
  let loseRead = false;
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/admin/overview", route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: [], runtime_workspace: true,
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route("**/api/hosted/v1/admin/payment-methods", async route => {
    if (route.request().method() === "POST") {
      const { command, expected_revision, operation_id } = route.request().postDataJSON() as BuilderCommand;
      expect(expected_revision).toBe(String(revision));
      if (command.action !== "save") throw new Error("Unexpected checkout action");
      draft = command.draft;
      revision++;
      return route.fulfill({ json: envelope({ applied: true, operation_id }) });
    }
    if (loseRead) {
      loseRead = false;
      return route.fulfill({ status: 503, json: {} });
    }
    return route.fulfill({ json: envelope({
      editable: true, revision: String(revision), draft, adapters, published: [],
      methods_without_amounts: [], eligible_count: null, checked_until_s: null, published_open_limit: 3,
    }) });
  });
  await page.goto("/admin/payment-methods");

  const editor = page.getByRole("region", { name: "Черновик оплаты" });
  const button = (name: string) => editor.getByRole("button", { name, exact: true });
  const connection = editor.getByLabel("Установленный адаптер", { exact: true });
  const payment = editor.getByLabel("Способ оплаты", { exact: true });
  const addConnection = button("Добавить подключение"), addMethod = button("Добавить способ");
  await expect(addConnection).toBeDisabled();
  await connection.selectOption(first);
  await addConnection.click();
  await expect(connection).toHaveValue("");
  await expect(addConnection).toBeDisabled();
  await connection.selectOption(second);
  await addConnection.click();
  await expect(connection).toHaveCount(0);

  await expect(addMethod).toBeDisabled();
  await payment.selectOption({ label: "Fixture A · Card" });
  await addMethod.click();
  await expect(payment).toHaveValue("");
  await expect(addMethod).toBeDisabled();
  await payment.selectOption({ label: "Fixture B · Card" });
  await addMethod.click();
  const save = async () => {
    await button("Сохранить черновик").click();
    await expect(page.locator(".global-feedback.success")).toHaveText("Черновик сохранён.");
    await expect(editor.getByRole("status")).toHaveCount(0);
  };
  await save();
  const customerCard = { binding_id: second, code: "card", fee_payer: "customer" };
  expect(draft.methods).toEqual([{ binding_id: first, code: "card", fee_payer: "merchant" }, customerCard]);

  await button("Удалить «Fixture A»").click();
  await expect(connection).toHaveValue("");
  await save();
  expect(draft.connections).toEqual([second]);
  expect(draft.methods).toEqual([customerCard]);

  await connection.selectOption(first);
  await addConnection.click();
  loseRead = true;
  await button("Сохранить черновик").click();
  await expect(editor.getByRole("alert")).toContainText("Действие выполнено");
  await expect(button("Повторить")).toHaveCount(0);
  await expect(button("Удалить «Fixture A»")).toBeDisabled();
  await button("Перезагрузить черновик").click();
  await expect(button("Удалить «Fixture A»")).toBeEnabled();
  await expect(connection).toHaveCount(0);
  await expect(button("Проверить черновик")).toBeEnabled();
  await expect(editor.getByRole("alert")).toHaveCount(0);
  expect(revision).toBe(4);
});
