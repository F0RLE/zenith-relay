import { expect, test, type Page } from "@playwright/test";

const workspace = "01234567-89ab-4cde-8abc-0123456789ab";
const confirmation = "01234567-89ab-4cde-8abc-0123456789ac";
const csrf = "a".repeat(64);
const security = "/app/profile#security";
const finish = `/app/profile?totp=finish&totp_confirmation=${confirmation}#security`;
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: workspace }, data });
const enroll = { enrollment: workspace, secret: "A".repeat(32), qr: { size: 21, modules: "101".repeat(147) } };

async function profile(page: Page, linked: string, beginReply: object, prepareError?: string, callbackStatus = 200) {
  const writes: { path: string; body: unknown; csrf: string | undefined }[] = [];
  await page.route("**/api/hosted/v1/**", route => {
    const request = route.request();
    const path = new URL(request.url()).pathname.split("/v1/")[1]!;
    const ok = (data: object) => route.fulfill({ json: envelope(data) });
    if (request.method() === "POST")
      writes.push({ path, body: request.postDataJSON(), csrf: request.headers()["x-relay-csrf"] });
    switch (path) {
      case "public/config": return ok({ display_name: "Relay", login_methods: ["email", "google", "telegram"],
        registration_open: true, studio_enabled: false });
      case "account":
        return ok({ workspace_id: workspace, csrf_token: csrf, display_name: "Alice",
          wallet: { currency: "USD", precision: 6, available_micro_usd: "0", reserved_micro_usd: "0",
            inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" } });
      case "account/login-methods": return ok({ linked: [linked], recent_login: false, pending: null });
      case "account/totp": return ok({ enabled: false });
      case "account/totp/begin": {
        const email = request.postDataJSON()?.email;
        if (email === "wrong@example.test")
          return route.fulfill({ status: 409, json: { error: { code: "customer_totp_email_mismatch" } } });
        return ok(email ? { sent: true } : beginReply);
      }
      case "account/totp/prepare": return prepareError
        ? route.fulfill({ status: 409, json: { error: { code: prepareError } } }) : ok(enroll);
      case "auth/customer/email/callback": return callbackStatus === 200
        ? ok({ continue_to: finish }) : route.fulfill({ status: callbackStatus, json: { error: { code: "customer_email_link_expired" } } });
      case "account/referrals":
        return ok({ code: null, reward_bps: 0, invited: 0, funded: 0, earned_micro_usd: "0",
          pending_micro_usd: "0", available_micro_usd: "0", reserved_micro_usd: "0", offset_due_micro_usd: "0",
          volume_micro_usd: "0", next_threshold_micro_usd: null, next_release_at_s: null, next_payout_at_s: 1800000000,
          can_redeem: false, promo: null, welcome: null, payout_methods: [], payouts: [] });
      case "payments/methods": return ok({ items: [] });
      case "payments": return ok({ items: [], next_before: null });
      case "notices": return ok({ items: [] });
      default: return route.fulfill({ status: 404, json: { error: { code: "not_found" } } });
    }
  });
  await page.goto(security);
  return { writes, configure: page.getByRole("button", { name: "Настроить 2FA", exact: true }) };
}

for (const [provider, url] of [
  ["google", "https://accounts.google.com/relay-fixture"],
  ["telegram", "https://oauth.telegram.org/relay-fixture"],
] as const) {
  test(`2FA returns from ${provider} and opens the setup directly`, async ({ page }, info) => {
    const { writes, configure } = await profile(page, provider, { authorization_url: url });
    const origin = new URL(page.url()).origin;
    await page.route(url, route => route.fulfill({ status: 303, headers: { location: origin + finish } }));
    await configure.click();
    const setup = page.getByRole("dialog", { name: "Добавьте аккаунт в приложение" });
    await expect(setup).toBeVisible();
    await expect(page).toHaveURL(security);
    expect(writes).toEqual([
      { path: "account/totp/begin", body: { locale: "ru" }, csrf },
      { path: "account/totp/prepare", body: { confirmation }, csrf },
    ]);
    if (provider === "google") await page.screenshot({ path: info.outputPath("confirmed-setup.png") });
    await page.keyboard.press("Escape");
    await expect(configure).toBeFocused();
  });
}

test("2FA automatically sends confirmation mail without asking for an address", async ({ page }, info) => {
  const { writes, configure } = await profile(page, "email", { sent: true });
  await configure.click();
  const email = page.getByRole("dialog", { name: "Подтвердите настройку" });
  await expect(email.getByRole("heading", { name: "Проверьте почту" })).toBeFocused();
  await expect(email.getByRole("textbox")).toHaveCount(0);
  await expect(email.getByRole("button", { name: "Изменить адрес" })).toHaveCount(0);
  await expect(email.getByRole("button", { name: "Отправить снова" })).toBeDisabled();
  await expect(email).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: info.outputPath("confirm-email.png") });
  expect(writes).toEqual([{ path: "account/totp/begin", body: { locale: "ru" }, csrf }]);
  const token = `totp.${"83".repeat(32)}`;
  await page.goto(`/login/email#${token}`);
  await expect(page.getByRole("dialog", { name: "Добавьте аккаунт в приложение" })).toBeVisible();
  await expect(page).toHaveURL(security);
  expect(writes.slice(1)).toEqual([
    { path: "auth/customer/email/callback", body: { token }, csrf: undefined },
    { path: "account/totp/prepare", body: { confirmation }, csrf },
  ]);
});

test("2FA lost change reply closes the form and only reads status on recovery", async ({ page }) => {
  const { configure } = await profile(page, "email", {});
  await expect(configure).toBeVisible();
  let writes = 0;
  await page.route("**/account/totp", route => route.fulfill({ json: envelope({
    enabled: !writes, can_unlink_without_code: true,
  }) }));
  await page.route("**/account/totp/disable", route => { writes++; return route.abort(); });
  await page.reload();
  const disable = page.getByRole("button", { name: "Отвязать 2FA", exact: true });
  await disable.click();
  await page.getByRole("dialog").getByRole("button", { name: "Отвязать", exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(disable).toHaveCount(0);
  await expect(page.getByRole("alert")).toContainText("Изменение не подтверждено");
  await page.getByRole("button", { name: "Проверить состояние" }).press("Enter");
  await expect(configure).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(writes).toBe(1);
});

test("previously linked mail can be entered once and incorrect mail cannot continue", async ({ page }) => {
  const { configure } = await profile(page, "email", { address_required: true });
  await configure.click();
  const email = page.getByRole("textbox", { name: "Привязанная почта" });
  await expect(email).toBeFocused();
  await email.fill("wrong@example.test");
  await email.press("Enter");
  await expect(page.getByRole("alert").filter({ hasText: "Введите адрес, привязанный к этому профилю." })).toBeVisible();
  await email.fill("right@example.test");
  await email.press("Enter");
  await expect(page.getByRole("heading", { name: "Проверьте почту" })).toBeVisible();
});

test("a different provider account never opens 2FA setup", async ({ page }) => {
  const url = "https://accounts.google.com/relay-fixture";
  const { configure } = await profile(page, "google", { authorization_url: url }, "customer_totp_wrong_account");
  const origin = new URL(page.url()).origin;
  await page.route(url, route => route.fulfill({ status: 303, headers: { location: origin + finish } }));
  await configure.click();
  const failure = page.getByRole("button", { name: "Показать ошибку" });
  await expect(failure).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await failure.click();
  await expect(page.getByRole("dialog").getByRole("alert")).toContainText("Выберите аккаунт, привязанный к этому профилю.");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page).toHaveURL(security);
  await expect(page.getByRole("link", { name: "Войти заново" })).toHaveCount(0);
});

test("an expired email confirmation leads back to the profile", async ({ page }) => {
  const { writes } = await profile(page, "email", { sent: true }, undefined, 410);
  await page.goto(`/login/email#totp.${"83".repeat(32)}`);
  await page.getByRole("link", { name: "Вернуться в профиль", exact: true }).click();
  await expect(page).toHaveURL(security);
  expect(writes.map(w => w.path)).toEqual(["auth/customer/email/callback"]);
});
