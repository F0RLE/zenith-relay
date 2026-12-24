import { expect, test } from "@playwright/test";
import { address, referrals, requestPayout, url } from "../support/referrals";

const id = "7d8c0000-1b91-4c00-a000-000000000001";
const due = 1_895_457_600;
const csrf = "a".repeat(64);

test("Hosted handles invalid addresses, updated terms, and a receipt lost after submission", async ({ page }) => {
  const writes: unknown[] = [];
  let fee = 3_000_000;
  let operation: string | undefined;
  let payoutState: "requested" | "processing" | "paid" | undefined;
  let noticeRead = false;
  await page.route("**/api/hosted/v1/**", route => {
    const request = route.request();
    const endpoint = new URL(request.url()).pathname.split("/v1/")[1];
    const reply = (data: object) => route.fulfill({ json: { meta: { api_version: "1", request_id: id }, data } });
    const error = (status: number, code: string) => route.fulfill({ status, json: { error: { code } } });
    const revision = (fee === 3_000_000 ? "a" : "b").repeat(64);
    switch (endpoint) {
      case "public/config":
        return reply({ display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false });
      case "account":
        return reply({ workspace_id: id, csrf_token: csrf, service_mode: "qualification", api_enabled: true, display_name: null,
          wallet: { currency: "USD", precision: 6, available_micro_usd: "0", reserved_micro_usd: "0",
            inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" } });
      case "account/totp": return reply({ enabled: false });
      case "payments/methods": return reply({ items: [] });
      case "payments": return reply({ items: [], next_before: null });
      case "account/referrals":
        return reply({ code: id, reward_bps: 700, invited: 2, funded: 1, earned_micro_usd: "80000000",
          pending_micro_usd: "0", available_micro_usd: payoutState ? "30000000" : "80000000",
          reserved_micro_usd: payoutState && payoutState !== "paid" ? "50000000" : "0", offset_due_micro_usd: "0",
          volume_micro_usd: "1200000000", next_threshold_micro_usd: "2000000000", next_release_at_s: null,
          next_payout_at_s: due, can_redeem: true, promo: null, welcome: null,
          payout_methods: [{ code: "usdt-tron", asset: "USDT", network: "Tron (TRC20)", decimals: 6,
            usd_per_asset_micro_usd: "1000000", fee_micro_usd: String(fee), fee_payer: "recipient", revision }],
          payouts: payoutState ? [{ id, method: "usdt-tron", state: payoutState, due_at_s: due,
            amount_micro_usd: "50000000", fee_micro_usd: "4250000", requested_at_s: due - 86400,
            state_changed_at_s: payoutState === "requested" ? null : due + 3600,
            external_reference: payoutState === "paid" ? "fixture-transaction" : null,
            wallet: { asset: "USDT", network: "Tron (TRC20)", fee_payer: "recipient", decimals: 6,
              address, asset_amount_atomic: "45750000" } }] : [],
        });
      case "account/referrals/redeem": {
        const command = request.postDataJSON();
        writes.push(command);
        expect(request.headers()["x-relay-csrf"]).toBe(csrf);
        if (command.address !== address) return error(400, "referral_address");
        if (fee === 3_000_000) {
          fee = 4_250_000;
          return error(409, "referral_changed");
        }
        expect(command).toEqual({ operation_id: expect.any(String), amount_micro_usd: "50000000",
          method: "usdt-tron", terms_revision: revision, due_at_s: due, address });
        if (!operation) {
          operation = command.operation_id;
          payoutState = "requested";
          return error(503, "unavailable");
        }
        expect(command.operation_id).toBe(operation);
        return reply({ applied: true });
      }
      case "notifications":
        return reply({ items: payoutState === "processing" || payoutState === "paid" ? [
          { id, referral_event: payoutState, read: noticeRead, published_at_ms: due * 1000 },
        ] : [] });
      case "notifications/read":
        expect(request.postDataJSON()).toEqual({ ids: [id] });
        noticeRead = true;
        return reply({ applied: true });
      default: return error(404, "not_found");
    }
  });

  await page.goto(url);
  await referrals(page).getByRole("button", { name: "Вывести", exact: true }).click();
  const form = requestPayout(page);
  const submit = form.getByRole("button", { name: "Запросить выплату" });
  const wallet = form.getByRole("textbox", { name: "Адрес кошелька" });
  await form.locator(".profile-referral-input input").fill("50");
  await wallet.fill("Fixture-invalid-address");
  await submit.click();
  await expect(wallet).toHaveAttribute("aria-invalid", "true");
  await expect(form.getByRole("alert")).toHaveText("Проверьте адрес для выбранной сети.");
  await wallet.fill(address);
  await submit.click();
  await expect(form.getByRole("alert")).toContainText("Условия или статус изменились");
  await expect(form.getByText("45,75 USDT", { exact: true })).toBeVisible();
  await submit.click();
  const retry = form.getByRole("button", { name: "Проверить результат" });
  await expect(retry).toBeEnabled();
  await expect(wallet).toHaveAttribute("readonly", "");
  await retry.click();
  await expect(form).toHaveCount(0);
  await expect(page.locator(".global-feedback.success")).toHaveText("Заявка на выплату подана");
  await expect(referrals(page).getByText("45,75 USDT", { exact: true })).toBeVisible();
  expect(writes).toHaveLength(4);
  expect(writes[2]).toEqual(writes[3]);

  payoutState = "processing";
  await page.getByRole("button", { name: /Уведомления/ }).click();
  const inbox = page.getByRole("dialog", { name: "Уведомления" });
  await expect(inbox.getByText("Выплата: В обработке")).toBeVisible();
  await expect(inbox.getByText(address)).toHaveCount(0);
  await expect(inbox.getByRole("link", { name: "Открыть выплаты" })).toHaveAttribute("href", url);
  await inbox.getByRole("button", { name: "Отметить прочитанным" }).click();
  await expect(inbox.getByRole("button", { name: "Отметить прочитанным" })).toHaveCount(0);
  payoutState = "paid";
  noticeRead = false;
  await page.reload();
  await expect(referrals(page).getByRole("button", { name: "На баланс API" })).toBeVisible();
  await expect(referrals(page).getByRole("button", { name: /^(Текущие|Выплаченные)$/ })).toHaveCount(0);
  await expect(referrals(page).getByText("fixture-transaction")).toHaveCount(0);
  await expect(referrals(page).getByText("45,75 USDT", { exact: true })).toHaveCount(0);
  await page.getByRole("button", { name: "Уведомления: непрочитанных 1" }).click();
  await expect(inbox.getByText("Выплата: Выплачено")).toBeVisible();
});

test("a lost API credit receipt is retried with the same operation after reload", async ({ page }) => {
  const writes: object[] = [];
  let failRefresh = true;
  const credited = new Set<string>();
  await page.route("**/api/hosted/v1/**", route => {
    const request = route.request();
    const endpoint = new URL(request.url()).pathname.split("/v1/")[1];
    const reply = (data: object) => route.fulfill({ json: { meta: { api_version: "1", request_id: id }, data } });
    switch (endpoint) {
      case "public/config":
        return reply({ display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false });
      case "account":
        return reply({ workspace_id: id, csrf_token: csrf, service_mode: "qualification", api_enabled: true, display_name: null,
          wallet: { currency: "USD", precision: 6, available_micro_usd: String(credited.size * 10_000_000), reserved_micro_usd: "0",
            inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" } });
      case "account/referrals":
        if (writes.length === 2 && failRefresh) return route.fulfill({ status: 503 });
        return reply({ code: id, reward_bps: 500, invited: 1, funded: 1, earned_micro_usd: "80000000",
          pending_micro_usd: "0", available_micro_usd: String((8 - credited.size) * 10_000_000), reserved_micro_usd: "0",
          offset_due_micro_usd: "0", volume_micro_usd: "100000000", next_threshold_micro_usd: "500000000",
          next_release_at_s: null, next_payout_at_s: due, can_redeem: true, promo: null, welcome: null,
          payout_methods: [], payouts: [] });
      case "account/referrals/redeem": {
        const action = request.postDataJSON();
        writes.push(action);
        expect(action).toEqual({ operation_id: expect.any(String), method: "api", amount_micro_usd: "10000000",
          due_at_s: 0, fee_micro_usd: "0" });
        credited.add(action.operation_id);
        return writes.length === 1 ? route.abort("failed") : reply({ applied: true });
      }
      case "account/totp": return reply({ enabled: false });
      case "payments/methods":
      case "payments":
      case "notifications": return reply({ items: [], next_before: null });
      default: return route.fulfill({ status: 404, json: { error: { code: "not_found" } } });
    }
  });

  await page.goto(url);
  const open = referrals(page).getByRole("button", { name: "На баланс API", exact: true });
  const dialog = page.getByRole("dialog", { name: "Перевести на API", exact: true });
  const amount = dialog.getByRole("textbox", { name: "Сумма, USD" });
  const retry = dialog.getByRole("button", { name: "Проверить результат", exact: true });
  await expect(open).toBeEnabled();
  await open.click();
  await amount.fill("10");
  await dialog.getByRole("button", { name: "Перевести на API", exact: true }).click();
  await expect(retry).toBeEnabled();

  await page.reload();
  await open.click();
  expect(writes).toHaveLength(1);
  await expect(amount).toHaveValue("10");
  await expect(amount).toBeDisabled();
  await retry.click();
  await expect(dialog).toHaveCount(0);
  expect(writes).toHaveLength(2);
  expect(writes[1]).toEqual(writes[0]);
  expect(credited.size).toBe(1);
  await expect(referrals(page).getByRole("alert")).toContainText("Изменение сохранено");
  await expect(open).toBeDisabled();
  failRefresh = false;
  await referrals(page).getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(open).toBeEnabled();
  expect(writes).toHaveLength(2);

  await page.reload();
  await open.click();
  await expect(amount).toHaveValue("");
  await expect(retry).toHaveCount(0);
});
