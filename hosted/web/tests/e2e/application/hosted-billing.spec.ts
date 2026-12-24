import { expect, test, type Page } from "@playwright/test";

const id = (index: number) => `01234567-89ab-4cde-8abc-${index.toString(16).padStart(12, "0")}`;
const workspace = id(1);
const paymentReceipt = id(91);
const emailProvider = id(96);
const linkConfirmation = id(97);
const csrf = "a".repeat(64);
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: workspace }, data });
const payment = (n: number, paid = false) => ({
  id: id(n), operation_id: id(n + 20), quote_id: id(n + 40),
  label: `Расчёт ${n}`, created_at_s: 1796205000 - n, currency: "USD",
  state: paid ? "paid" : n === 2 ? "awaiting_payment" : "closed", receipt_id: paid ? paymentReceipt : null,
  can_resume: n === 2,
  credit_micro_usd: "25000000", payable_minor: "2500", refundable_micro_usd: "0", refund: null,
});

async function useHostedBilling(page: Page, {
  empty = false, emptyWallet = false, noCheckoutMethods = empty, failMethods = false, failHistory = false, invitations = "new",
  failReferrals = false, withReceipt = false, methods = ["google"], email, passwordResetUrl, paused = false, initialName = null,
}: { empty?: boolean; emptyWallet?: boolean; noCheckoutMethods?: boolean; failMethods?: boolean; failHistory?: boolean;
  invitations?: "new" | "invited-only" | "disabled" | "disabled-with-rewards"; failReferrals?: boolean; withReceipt?: boolean;
  methods?: string[]; email?: string; passwordResetUrl?: string; paused?: boolean; initialName?: string | null } = {}) {
  const cursors: Array<string | null> = [];
  const writes: unknown[] = [];
  const walletReads: (string | null)[] = [];
  const loginReads: (string | null)[] = [];
  let checkoutReads = 0, referralReads = 0;
  let displayName = initialName;
  const hasRewards = invitations === "disabled-with-rewards";
  const canShare = invitations === "new" || invitations === "invited-only";
  await page.route("**/api/hosted/v1/**", route => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.split("/v1/")[1];
    const reply = (data: object) => route.fulfill({ json: envelope(data) });
    if (request.method() === "POST") writes.push([path, request.postDataJSON(), request.headers()["x-relay-csrf"]]);
    switch (path) {
      case "public/config":
        return reply({ display_name: "Relay", login_methods: methods, email_login_method: email,
          registration_open: false, studio_enabled: false });
      case "account":
        return reply({ workspace_id: workspace, csrf_token: csrf, api_enabled: true, email_name: "alice.fixture",
          service_mode: paused ? "maintenance" : "qualification", password_reset_url: passwordResetUrl,
          display_name: displayName, wallet: { currency: "USD", precision: 6,
            available_micro_usd: emptyWallet ? "0" : "42800000", reserved_micro_usd: emptyWallet ? "0" : "1750000",
            inference_reserved_micro_usd: emptyWallet ? "0" : "1000000", refund_reserved_micro_usd: emptyWallet ? "0" : "750000" } });
      case "account/profile":
        displayName = request.postDataJSON().display_name || null;
        return reply({ display_name: displayName });
      case "account/login-methods":
        loginReads.push(url.searchParams.get("confirmation"));
        return reply({ linked: ["google"], recent_login: true, pending: null });
      case "account/totp":
        return reply({ enabled: false });
      case "account/referrals":
        if (failReferrals && referralReads++ === 0) return route.fulfill({ status: 503 });
        return reply({
          code: canShare ? id(93) : null, reward_bps: canShare ? 500 : 0,
          invited: hasRewards ? 3 : invitations === "invited-only" ? 1 : 0, funded: hasRewards ? 2 : 0,
          earned_micro_usd: hasRewards ? "130000000" : "0", pending_micro_usd: hasRewards ? "5000000" : "0",
          available_micro_usd: hasRewards ? "15000000" : "0", reserved_micro_usd: hasRewards ? "60000000" : "0",
          offset_due_micro_usd: "0",
          volume_micro_usd: hasRewards ? "800000000" : "0", next_threshold_micro_usd: "500000000",
          next_release_at_s: null, next_payout_at_s: 1796205120, can_redeem: true, promo: null,
          welcome: hasRewards ? { bonus_bps: 500, used: true } : null,
          payout_methods: canShare ? [{ code: "usdt-tron", asset: "USDT", network: "Tron (TRC20)", decimals: 6,
            usd_per_asset_micro_usd: "1000000", fee_micro_usd: "3000000", fee_payer: "recipient", revision: "a".repeat(64) }] : [],
          payouts: hasRewards ? [
            { id: id(96), method: "usdt", state: "processing",
              amount_micro_usd: "60000000", fee_micro_usd: "0", due_at_s: 1796205120,
              requested_at_s: 1796105120, state_changed_at_s: 1796205120, wallet: null, external_reference: null },
            { id: id(95), method: "usdt", state: "paid",
              amount_micro_usd: "50000000", fee_micro_usd: "0", due_at_s: 1796205120,
              requested_at_s: 1796105120, state_changed_at_s: null, wallet: null, external_reference: id(94) },
          ] : [],
        });
      case "payments/methods":
        if (failMethods && checkoutReads++ === 0) return route.fulfill({ status: 503 });
        return reply({ items: noCheckoutMethods ? [] : [{
          id: id(20), label: "Банковская карта", custom_amount: true, min_credit_micro_usd: "1000000",
          max_credit_micro_usd: "200000000", quick_credit_micro_usd: ["5000000", "25000000", "50000000"],
        }] });
      case "payments": {
        const before = url.searchParams.get("before");
        cursors.push(before);
        if (failHistory && cursors.length === 1) return route.fulfill({ status: 503 });
        return reply(empty ? { items: [], next_before: null } : before === id(9)
          ? { items: [payment(10), payment(11)], next_before: null }
          : { items: Array.from({ length: 8 }, (_, i) => payment(i + 2, withReceipt && i === 1)), next_before: id(9) });
      }
      case "payments/quotes":
        return reply({ quote: { id: id(21), method_id: id(20), currency: "USD", expires_at_s: 1796205120,
          credit_micro_usd: "25000000", fee_minor: "50", payable_minor: "2550" } });
      case "wallet/entries":
        walletReads.push(url.searchParams.get("id"));
        return reply({ items: url.searchParams.get("id") === paymentReceipt ? [{ id: paymentReceipt, kind: "payment_credit",
          amount_micro_usd: "25000000", posted_at_s: 1796205120, request_id: null, refund_id: null }] : [], next_before: null });
      default:
        return route.fulfill({ status: 404, json: { error: { code: "not_found" } } });
    }
  });
  return { cursors, writes, walletReads, loginReads };
}

test("a confirmed refund request with a broken payment response only refreshes status", async ({ page }) => {
  await useHostedBilling(page);
  const original = payment(3, true);
  const detail = `**/api/hosted/v1/payments/${original.id}`;
  const refund = { id: id(98), payment_id: original.id, state: "requested", amount_micro_usd: "2000000",
    requested_at_s: original.created_at_s, receipt_id: null };
  let writes = 0, reads = 0;
  const item = { ...original, refundable_micro_usd: "25000000" };
  await page.route("**/api/hosted/v1/payments", route =>
    route.fulfill({ json: envelope({ items: [item], next_before: null }) }));
  await page.route(`${detail}/refund-requests`, route => {
    writes++;
    return route.fulfill({ json: envelope({ refund }) });
  });
  await page.route(detail, route => ++reads === 1 ? route.fulfill({ contentType: "application/json", body: "{" })
    : route.fulfill({ json: envelope({ payment: { ...item, refund } }) }));
  await page.goto("/app/billing");
  const history = page.locator("#top-up-history");
  await history.getByRole("button", { name: "Запросить возврат", exact: true }).click();
  await history.getByLabel("Сумма возврата, USD").fill("2.00");
  await history.getByRole("button", { name: "Отправить запрос" }).click();
  await expect(history.getByRole("alert")).toContainText("Сервер подтвердил заявку");
  await expect(history.locator(".refund-state")).toContainText("Возврат запрошен");
  await expect(history.getByRole("button", { name: "Повторить" })).toHaveCount(0);
  await history.getByRole("button", { name: "Проверить статус" }).click();
  await expect(history.getByRole("alert")).toHaveCount(0);
  expect([writes, reads]).toEqual([1, 2]);
});

test("a refund acknowledged after reload keeps the same operation", async ({ page }) => {
  await useHostedBilling(page);
  const original = payment(3, true);
  const detail = `**/api/hosted/v1/payments/${original.id}`;
  const writes: object[] = [];
  let settled = false;
  const refund = () => ({ id: id(98), payment_id: original.id,
    state: settled ? "succeeded" : "requested", amount_micro_usd: "2000000",
    requested_at_s: original.created_at_s, receipt_id: settled ? id(99) : null });
  const latest = () => ({ ...original, refundable_micro_usd: settled ? "23000000" : "25000000",
    refund: writes.length ? refund() : null });
  await page.route("**/api/hosted/v1/payments", route =>
    route.fulfill({ json: envelope({ items: [latest()], next_before: null }) }));
  await page.route(detail, route => route.fulfill({ json: envelope({ payment: latest() }) }));
  await page.route(`${detail}/refund-requests`, route => {
    writes.push(route.request().postDataJSON());
    return writes.length === 1 ? route.abort("failed") : route.fulfill({ json: envelope({ refund: refund() }) });
  });

  await page.goto("/app/billing");
  const history = page.locator("#top-up-history");
  const open = history.getByRole("button", { name: "Запросить возврат", exact: true });
  const amount = history.getByLabel("Сумма возврата, USD");
  const retry = history.getByRole("button", { name: "Повторить", exact: true });
  await open.click();
  await amount.fill("2.00");
  await history.getByRole("button", { name: "Отправить запрос", exact: true }).click();
  await expect(retry).toBeEnabled();
  await expect(history.getByRole("alert")).toContainText("ту же заявку");

  // The first request was accepted and settled while its response was lost.
  settled = true;
  await page.reload();
  await expect(history.getByText("Возвращено · $2,00", { exact: true })).toBeVisible();
  await expect(amount).toHaveValue("2.00");
  await expect(amount).toBeDisabled();
  expect(writes).toHaveLength(1);
  await retry.click();
  expect(writes).toHaveLength(2);
  expect(writes[1]).toEqual(writes[0]);
  await expect(history.locator(".refund-state")).toBeFocused();
  await expect(amount).toHaveCount(0);

  await page.reload();
  await open.click();
  await expect(amount).toHaveValue("");
  await expect(retry).toHaveCount(0);
});

test("Hosted uses the balance and history cards with server payment rows", async ({ page }, testInfo) => {
  const { cursors, writes } = await useHostedBilling(page);
  await page.goto("/app/profile");
  const balance = page.locator(".billing-layout .balance-panel");
  const history = page.getByRole("region", { name: "История платежей", exact: true });
  const rows = history.locator(".checkout-payment-row");
  const form = balance.getByRole("form", { name: "Пополнение баланса" });
  const review = form.getByRole("button", { name: "Проверить сумму" });
  const pager = history.getByRole("navigation", { name: "Страницы платежей" });
  await expect(balance.locator(".topup-balance-row dd")).toHaveText("$42,80");
  await expect(balance.locator(".wallet-reserve-breakdown dd")).toHaveText(["$1,75", "$1,00", "$0,75"]);
  await expect(rows).toHaveCount(8);
  await expect(history.getByText("Ожидает оплаты", { exact: true })).toHaveCount(1);
  await expect(pager.getByRole("status")).toHaveText("1–8");

  const [left, right] = await Promise.all([balance.boundingBox(), history.boundingBox()]);
  expect(left).not.toBeNull();
  expect(right).not.toBeNull();
  if (page.viewportSize()!.width >= 1440) {
    expect(right!.x).toBeGreaterThan(left!.x + left!.width);
    expect(right!.y).toBeCloseTo(left!.y, 0);
    expect(right!.height).toBeCloseTo(left!.height, 0);
    const inset = await balance.locator(":scope > div").evaluate(el => parseFloat(getComputedStyle(el).paddingBlockEnd));
    const button = (await review.boundingBox())!;
    expect(left!.y + left!.height - button.y - button.height).toBeCloseTo(inset, 0);
  } else {
    expect(right!.y).toBeGreaterThanOrEqual(left!.y + left!.height);
  }
  expect(await balance.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  expect(await history.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await page.locator(".billing-layout").screenshot({ path: testInfo.outputPath("hosted-balance.png") });

  await pager.getByRole("button", { name: "Следующая страница" }).click();
  await expect(rows).toHaveCount(2);
  await expect(pager.getByRole("status")).toHaveText("9–10");
  await expect(pager.getByRole("button", { name: "Следующая страница" })).toBeDisabled();
  expect(cursors).toEqual([null, id(9)]);
  await pager.getByRole("button", { name: "Предыдущая страница" }).click();
  await expect(rows).toHaveCount(8);
  expect(cursors).toEqual([null, id(9)]);

  await expect(review).toBeDisabled();
  await form.getByRole("button", { name: "25,00 USD", exact: true }).click();
  await review.click();
  await expect(balance.getByRole("heading", { name: "Подтверждение пополнения" })).toBeFocused();
  await expect(balance.locator(".checkout-payable dd")).toHaveText("$25,50");
  await expect(balance.locator(".topup-balance-row dd")).toHaveText("$42,80");
  expect(writes).toEqual([["payments/quotes", { method_id: id(20), credit_micro_usd: "25000000" }, csrf]]);
});

test("checkout methods can be retried without showing a placeholder for an empty list", async ({ page }) => {
  const { cursors, writes } = await useHostedBilling(page, { noCheckoutMethods: true, failMethods: true, invitations: "disabled" });
  await page.goto("/app/profile");
  const balance = page.locator(".billing-layout .balance-panel");
  const history = page.getByRole("region", { name: "История платежей", exact: true });
  const referrals = page.getByRole("region", { name: "Приглашения", exact: true });
  await expect(history.locator(".checkout-payment-row")).toHaveCount(8);
  await expect(balance.getByRole("alert")).toHaveText("Не удалось загрузить способы оплаты.");
  await expect(balance.getByRole("form")).toHaveCount(0);
  await balance.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(balance.getByRole("alert")).toHaveCount(0);
  await expect(balance.locator(".topup-balance-row dd")).toHaveText("$42,80");
  await expect(balance.getByText("Способ оплаты", { exact: true })).toHaveCount(0);
  await expect(balance.getByRole("form")).toHaveCount(0);
  await expect(balance.getByRole("button")).toHaveCount(0);
  await expect(history.locator(".checkout-payment-row")).toHaveCount(8);
  await expect(referrals.getByText("Ссылка для приглашения", { exact: true })).toHaveCount(0);
  await expect(referrals.getByRole("status")).toHaveText("Приглашения отключены");
  await expect(referrals.getByRole("button")).toHaveCount(0);
  await expect(referrals.getByRole("textbox")).toHaveCount(0);
  expect(cursors).toEqual([null]);
  expect(writes).toEqual([]);
  expect(await page.locator(".customer-profile").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("a new account sees its zero balance and can invite before checkout methods are configured", async ({ page }, testInfo) => {
  const { writes } = await useHostedBilling(page, { empty: true, emptyWallet: true });
  const methods = page.waitForResponse("**/payments/methods");
  await page.goto("/app/profile");
  expect((await methods).ok()).toBe(true);
  const balance = page.locator(".billing-layout .balance-panel");
  await expect(balance.locator(".topup-balance-row dd")).toHaveText("$0,00");
  await expect(balance.locator(".topup-balance-row")).toHaveCSS("border-bottom-width", "0px");
  await expect(balance.getByText("Способ оплаты", { exact: true })).toHaveCount(0);
  await expect(balance.getByRole("form")).toHaveCount(0);
  await expect(balance.getByRole("button")).toHaveCount(0);
  await expect(page.getByRole("region", { name: "История платежей", exact: true }).getByText("Платежей пока нет")).toBeVisible();
  expect(await balance.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await balance.screenshot({ path: testInfo.outputPath("balance-only.png"), animations: "disabled" });
  const referrals = page.getByRole("region", { name: "Приглашения", exact: true });
  await expect(referrals.getByText("Ссылка для приглашения", { exact: true })).toHaveCount(0);
  await expect(referrals.getByText(/^Другу \+/)).toHaveCount(0);
  const copy = referrals.getByRole("button", { name: "Скопировать ссылку" });
  await expect(copy).toBeEnabled();
  await expect(referrals.getByRole("textbox")).toHaveCount(0);
  await expect(referrals.getByRole("group", { name: "Действие с бонусами" })).toHaveCount(0);
  await expect(referrals.getByText("Доступно", { exact: true })).toHaveCount(0);
  await expect(referrals.getByRole("button", { name: "Как работают приглашения" })).toHaveText("5%");
  await page.evaluate(() => {
    let copied = "";
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
      writeText: async (text: string) => { copied = text; }, readText: async () => copied,
    } });
  });
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(new URL(`/login?ref=${id(93)}`, page.url()).href);
  expect(writes).toEqual([]);
});

test("an invitation without rewards appears only in the help", async ({ page }) => {
  await useHostedBilling(page, { invitations: "invited-only" });
  await page.goto("/app/profile#referrals");
  const referrals = page.getByRole("region", { name: "Приглашения", exact: true });
  const help = referrals.getByRole("button", { name: "Как работают приглашения", exact: true });
  await expect(help).toBeVisible();
  await expect(referrals.getByText("Приглашено: 1", { exact: false })).toBeHidden();
  await expect(referrals.getByRole("group", { name: "Действие с бонусами" })).toHaveCount(0);
  await help.click();
  await expect(referrals.getByRole("group", { name: "Как работают приглашения", exact: true })).toContainText("Приглашено: 1");
});

test("configured checkout offers quick amounts even with a zero balance", async ({ page }) => {
  const { writes } = await useHostedBilling(page, { emptyWallet: true });
  await page.goto("/app/profile");
  const balance = page.locator(".billing-layout .balance-panel");
  const form = balance.getByRole("form", { name: "Пополнение баланса" });
  await expect(balance.locator(".topup-balance-row dd")).toHaveText("$0,00");
  await expect(form.getByRole("combobox", { name: "Способ оплаты" })).toHaveText("Банковская карта");
  await form.getByRole("button", { name: "25,00 USD", exact: true }).click();
  await expect(form.getByRole("button", { name: "Проверить сумму" })).toBeEnabled();
  expect(writes).toEqual([]);
});

test("a payment-history failure does not hide configured checkout or the new account's invitation", async ({ page }, testInfo) => {
  await useHostedBilling(page, { failHistory: true, failReferrals: true });
  await page.goto("/app/profile");
  const history = page.getByRole("region", { name: "История платежей", exact: true });
  const referrals = page.getByRole("region", { name: "Приглашения", exact: true });
  await expect(page.getByRole("form", { name: "Пополнение баланса" })).toBeVisible();
  await expect(history.getByRole("alert")).toContainText("Сервер не смог вернуть данные. Обновите их чуть позже.");
  await expect(history.getByText("Платежей пока нет")).toHaveCount(0);
  await expect(referrals.getByRole("alert")).toHaveText("Не удалось загрузить ссылку");
  await referrals.getByRole("button", { name: "Повторить" }).click();
  await expect(referrals.getByRole("button", { name: "Скопировать ссылку" })).toBeEnabled();
  await expect(referrals.getByRole("textbox")).toHaveCount(0);
  await expect(referrals.getByRole("button", { name: "Вывести" })).toHaveCount(0);
  await expect(referrals.getByRole("progressbar")).toHaveCount(0);
  await referrals.screenshot({ path: testInfo.outputPath("profile-first-invite.png") });
  await history.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(history.locator(".checkout-payment-row")).toHaveCount(8);
});

test("turning off invitations keeps earned bonuses and the active payout visible", async ({ page }) => {
  await useHostedBilling(page, { empty: true, invitations: "disabled-with-rewards" });
  await page.goto("/app/profile");
  const referrals = page.getByRole("region", { name: "Приглашения", exact: true });
  await expect(referrals.locator(".profile-referral-ledger dd")).toHaveText(["$15,00", "+$5,00"]);
  await expect(referrals.getByText("Приглашения отключены", { exact: true })).toBeVisible();
  await expect(referrals.getByText(/Ставка/)).toHaveCount(0);
  await expect(referrals.getByRole("button", { name: "Скопировать ссылку" })).toHaveCount(0);
  await expect(referrals.getByText("Бонус за первое пополнение уже получен")).toBeVisible();
  await expect(referrals.getByRole("button", { name: "На баланс API", exact: true })).toBeEnabled();
  await expect(referrals.getByText("В резерве: $60,00", { exact: true })).toBeVisible();
  await expect(referrals.getByText("В обработке · USDT", { exact: true })).toBeVisible();
  await expect(referrals.getByRole("button", { name: /^(Текущие|Выплаченные)$/ })).toHaveCount(0);
  await expect(referrals.getByText("$50,00", { exact: true })).toHaveCount(0);
});

test("payment history has no header controls and keeps individual receipts", async ({ page }) => {
  const { walletReads } = await useHostedBilling(page, { withReceipt: true });
  await page.goto("/app/profile");
  const history = page.getByRole("region", { name: "История платежей", exact: true });
  const header = history.locator("header");
  const paymentLink = history.getByRole("link", { name: "Операция по балансу", exact: true });
  await expect(paymentLink).toBeVisible();
  await expect(header.getByRole("heading")).toHaveText("История платежей");
  await expect(header.getByRole("link")).toHaveCount(0);
  await expect(header.getByRole("button")).toHaveCount(0);
  expect(walletReads).toEqual([]);
  await paymentLink.click();
  await expect(page).toHaveURL(new URL(`/app/profile?id=${paymentReceipt}`, page.url()).href);
  const receipt = page.getByRole("region", { name: "Операция по балансу", exact: true });
  await expect(receipt.getByRole("listitem")).toContainText("$25,00");
  expect(walletReads).toEqual([paymentReceipt]);
  await receipt.getByRole("link", { name: "История платежей" }).click();
  await expect(paymentLink).toBeVisible();

  await page.goto("/app/profile?wallet=1");
  await expect(paymentLink).toBeVisible();
  expect(walletReads).toEqual([paymentReceipt]);
});

test("a custom name takes precedence until it is cleared", async ({ page }) => {
  await useHostedBilling(page, { empty: true });
  await page.goto("/app/profile#security");
  const security = page.getByRole("region", { name: "Аккаунт и безопасность", exact: true });
  const name = security.locator(".profile-account-name");
  await expect(name).toHaveText("alice.fixture");
  const edit = security.getByRole("button", { name: "Изменить имя" });
  for (const [value, shown] of [["Алиса", "Алиса"], ["", "alice.fixture"]] as const) {
    await edit.click();
    const dialog = page.getByRole("dialog", { name: "Изменить имя" });
    const input = dialog.getByRole("textbox", { name: "Имя", exact: true });
    await expect(input).toHaveAttribute("placeholder", "alice.fixture");
    await input.fill(value);
    await dialog.getByRole("button", { name: "Сохранить" }).click();
    await expect(name).toHaveText(shown);
  }
  await page.reload();
  await expect(name).toHaveText("alice.fixture");
  await expect(page.getByRole("region", { name: /сеансы|сессии браузера/i })).toHaveCount(0);
});

const accountSecurity = (page: Page) => page.getByRole("region", { name: "Аккаунт и безопасность", exact: true });
const signInMethods = (page: Page) => accountSecurity(page).getByRole("region", { name: "Способы входа", exact: true });
const linkStatusPath = "/api/hosted/v1/account/login-methods";
const linkReturn = `/app/profile?login_link=finish&link_confirmation=${linkConfirmation}&from=fixture#security`;

test("Google-only profile shows the link state in the account card without fake methods", async ({ page }, testInfo) => {
  const name = "Алиса Соколова";
  const { loginReads, writes } = await useHostedBilling(page, { empty: true, initialName: name });
  await page.goto("/app/profile#security");
  const security = accountSecurity(page);
  const row = signInMethods(page).getByRole("listitem");
  const status = row.getByRole("status");
  await expect(row).toHaveCount(1);
  await expect(row.getByText("Google", { exact: true })).toBeVisible();
  await expect(status).toHaveText("Подключён");
  await expect(security.getByRole("button", { name: "Настроить 2FA", exact: true })).toBeVisible();
  await expect(security.getByRole("button", { name: "Выйти", exact: true })).toBeVisible();
  await expect(security.getByRole("button", { name: /Сменить пароль|Подключить|Управлять способами входа/ })).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(loginReads).toEqual([null]);
  expect(writes).toEqual([]);
  await page.evaluate(() => document.fonts.ready);
  expect(await security.getByText(name, { exact: true }).evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  expect(await status.evaluate(el => el.getBoundingClientRect().height <= parseFloat(getComputedStyle(el).lineHeight) + .5)).toBe(true);
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await security.screenshot({ path: testInfo.outputPath("account-google.png"), animations: "disabled" });
});

test("a failed methods read reports the error without guessing link state, and can be retried", async ({ page }, testInfo) => {
  const { loginReads, writes } = await useHostedBilling(page, { empty: true });
  let failRead!: () => void;
  const delayed = new Promise<void>(resolve => { failRead = resolve; });
  await page.route(`**${linkStatusPath}`, async route => {
    await delayed;
    return route.fulfill({ status: 503 });
  }, { times: 1 });
  await page.goto("/app/profile#security");
  const methods = signInMethods(page);
  await expect(methods.getByText("Google", { exact: true })).toBeVisible();
  await expect(methods.getByText("Загрузка…", { exact: true })).toBeVisible();
  await expect(methods.getByText("Подключён", { exact: true })).toHaveCount(0);
  await expect(methods.getByRole("button", { name: "Подключить Google" })).toHaveCount(0);
  failRead();
  await expect(methods.getByRole("alert")).toHaveText("Не удалось загрузить способы входа.");
  await accountSecurity(page).screenshot({ path: testInfo.outputPath("account-methods-error.png"), animations: "disabled" });
  await methods.getByRole("button", { name: "Повторить", exact: true }).press("Enter");
  await expect(methods.getByRole("status")).toHaveText("Подключён");
  await expect(methods.getByRole("heading")).toBeFocused();
  expect(loginReads).toEqual([null]);
  expect(writes).toEqual([]);
});

test("a configured provider starts once and is linked only after explicit callback confirmation", async ({ page }, testInfo) => {
  const recovery = "https://identity.example/reset";
  const { loginReads } = await useHostedBilling(page, { empty: true, methods: ["google", "telegram", emailProvider],
    email: emailProvider, passwordResetUrl: recovery });
  const beginCalls: string[] = [], finishCalls: string[] = [];
  let allowBegin!: () => void;
  const begin = new Promise<void>(resolve => { allowBegin = resolve; });
  await page.route("**/auth/customer/telegram/begin?purpose=link", async route => {
    expect(route.request().method()).toBe("POST");
    beginCalls.push(route.request().headers()["x-relay-csrf"] ?? "");
    await begin;
    return route.fulfill({ json: envelope({ authorization_url: new URL("/fixture-login", route.request().url()).href }) });
  });
  await page.route("**/fixture-login", route => route.fulfill({ status: 303, headers: { Location: linkReturn } }));
  await page.route(`**${linkStatusPath}?confirmation=${linkConfirmation}`, route =>
    route.fulfill({ json: envelope({ linked: ["google"], recent_login: true, pending: "telegram" }) }));
  await page.route(`**${linkStatusPath}/finish?confirmation=${linkConfirmation}`, route => {
    expect(route.request().method()).toBe("POST");
    finishCalls.push(route.request().headers()["x-relay-csrf"] ?? "");
    return route.fulfill({ json: envelope({ linked: "telegram" }) });
  });
  await page.goto("/app/profile#security");
  const security = accountSecurity(page);
  const methods = signInMethods(page);
  const telegram = methods.getByRole("button", { name: "Подключить Telegram", exact: true });
  await expect(telegram).toBeEnabled();
  await expect(methods.getByRole("button", { name: "Подключить почту", exact: true })).toBeEnabled();
  await security.getByRole("button", { name: "Сменить пароль", exact: true }).click();
  const password = page.getByRole("dialog", { name: "Сменить пароль", exact: true });
  await expect(password.getByRole("link", { name: "Восстановить пароль" })).toHaveAttribute("href", recovery);
  await password.press("Escape");
  await expect(password).toHaveCount(0);
  await security.screenshot({ path: testInfo.outputPath("account-all-methods.png"), animations: "disabled" });

  await telegram.press("Enter");
  await expect(telegram).toHaveAttribute("aria-busy", "true");
  await telegram.press("Enter");
  await expect.poll(() => beginCalls).toEqual([csrf]);
  allowBegin();
  const confirm = page.getByRole("dialog", { name: "Подтвердить привязку", exact: true });
  await expect(confirm).toContainText("Новый способ входа: Telegram.");
  await expect(page).toHaveURL(/\/app\/profile\?from=fixture#security$/);
  expect(finishCalls).toEqual([]);
  await expect(confirm).toBeInViewport({ ratio: 1 });
  await confirm.getByRole("button", { name: "Подтвердить привязку", exact: true }).click();
  await expect(confirm.getByRole("status")).toHaveText("Способ входа подключён: Telegram.");
  await confirm.getByRole("button", { name: "Готово", exact: true }).click();
  await expect(confirm).toHaveCount(0);
  await expect(methods.getByRole("listitem").filter({ hasText: "Telegram" }).getByRole("status")).toHaveText("Подключён");
  await expect(telegram).toHaveCount(0);
  expect(beginCalls).toEqual([csrf]);
  expect(finishCalls).toEqual([csrf]);
  expect(loginReads).toEqual([null]);
});

test("a lost linking reply offers a list refresh instead of a second confirmation", async ({ page }) => {
  await useHostedBilling(page, { empty: true, methods: ["google", "telegram"] });
  let submissions = 0;
  await page.route(`**${linkStatusPath}?confirmation=${linkConfirmation}`, route =>
    route.fulfill({ json: envelope({ linked: ["google"], recent_login: true, pending: "telegram" }) }));
  await page.route(`**${linkStatusPath}/finish?confirmation=${linkConfirmation}`, route => {
    submissions++;
    return route.abort("failed");
  });
  await page.route(`**${linkStatusPath}`, route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({ linked: ["google", "telegram"], recent_login: true, pending: null }) });
  });
  await page.goto(linkReturn);
  const dialog = page.getByRole("dialog", { name: "Подтвердить привязку", exact: true });
  await dialog.getByRole("button", { name: "Подтвердить привязку", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("Изменение не подтверждено");
  await expect(dialog.getByRole("button", { name: /Подтвердить привязку|Начать заново/ })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Обновить способы входа" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(signInMethods(page).getByRole("listitem").filter({ hasText: "Telegram" }).getByRole("status")).toHaveText("Подключён");
  expect(submissions).toBe(1);
});

test("an expired proof offers a new provider attempt, not re-submission of the same proof", async ({ page }) => {
  await useHostedBilling(page, { empty: true, methods: ["google", "telegram"] });
  await page.route(`**${linkStatusPath}?confirmation=${linkConfirmation}`, route =>
    route.fulfill({ json: envelope({ linked: ["google"], recent_login: true, pending: "telegram" }) }));
  await page.route(`**${linkStatusPath}/finish?confirmation=${linkConfirmation}`, route =>
    route.fulfill({ status: 409, json: { error: { code: "customer_login_link_expired" } } }));
  await page.route("**/auth/customer/telegram/begin?purpose=link", route => route.fulfill({ status: 503 }));
  await page.goto(linkReturn);
  const dialog = page.getByRole("dialog", { name: "Подтвердить привязку", exact: true });
  await dialog.getByRole("button", { name: "Подтвердить привязку", exact: true }).click();
  await expect(dialog.getByRole("alert")).toHaveText("Время подтверждения истекло. Начните заново.");
  await expect(dialog.getByRole("button", { name: "Подтвердить привязку", exact: true })).toHaveCount(0);
  const requested = page.waitForRequest("**/auth/customer/telegram/begin?purpose=link");
  await dialog.getByRole("button", { name: "Начать заново", exact: true }).click();
  expect((await requested).headers()["x-relay-csrf"]).toBe(csrf);
  await expect(dialog.getByRole("alert")).not.toContainText("Время подтверждения истекло");
});

test("a declined provider callback reports the failure without opening a modal automatically", async ({ page }) => {
  const { writes } = await useHostedBilling(page, { empty: true, methods: ["google", "telegram"] });
  await page.goto("/app/profile?login_link=denied#security");
  const methods = signInMethods(page);
  await expect(methods.getByRole("button", { name: "Подключить Telegram", exact: true })).toBeEnabled();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("dialog").getByRole("alert")).toHaveText("Не удалось подключить способ входа. Начните привязку заново в профиле.");
  await expect(page).toHaveURL(/\/app\/profile#security$/);
  expect(writes).toEqual([]);
});

for (const paused of [false, true]) {
  test(`linking honors ${paused ? "maintenance" : "the fresh sign-in requirement"}`, async ({ page }) => {
    const { writes } = await useHostedBilling(page, { empty: true, methods: ["google", "telegram"], paused });
    await page.route(`**${linkStatusPath}`, route =>
      route.fulfill({ json: envelope({ linked: ["google"], recent_login: paused, pending: null }) }));
    await page.goto("/app/profile#security");
    const action = signInMethods(page).getByRole("button", { name: "Подключить Telegram", exact: true });
    if (paused) {
      await expect(action).toBeDisabled();
    } else {
      await action.press("Enter");
      const dialog = page.getByRole("dialog", { name: "Войти заново", exact: true });
      await expect(dialog.getByRole("link", { name: "Войти заново", exact: true })).toHaveAttribute("href", "/login");
      await dialog.press("Escape");
      await expect(action).toBeFocused();
    }
    expect(writes).toEqual([]);
  });
}

test("generic OIDC appears only as an already linked external provider, never as email", async ({ page }) => {
  await useHostedBilling(page, { empty: true, methods: ["google", emailProvider] });
  await page.goto("/app/profile#security");
  const methods = signInMethods(page);
  await expect(methods.getByRole("status")).toHaveText("Подключён");
  await expect(methods.getByRole("listitem")).toHaveCount(1);
  await page.route(`**${linkStatusPath}`, route =>
    route.fulfill({ json: envelope({ linked: ["oidc"], recent_login: true, pending: null }) }));
  await page.reload();
  await expect(methods.getByRole("listitem").filter({ hasText: "Внешний провайдер" }).getByRole("status")).toHaveText("Подключён");
  await expect(methods.getByText("Почта", { exact: true })).toHaveCount(0);
  await expect(methods.getByRole("button")).toHaveText(["Подключить"]);
});
