import { expect, test, type Page } from "@playwright/test";
import { hold } from "../support/hold";

const requestId = "01234567-89ab-4cde-8abc-0123456789ab";
const invite = "12ab4567-89ab-4cde-8abc-0123456789ab";
const token = "83".repeat(32);
const begin = "**/api/hosted/v1/auth/customer/email/begin*";
const callback = "**/api/hosted/v1/auth/customer/email/callback";
const envelope = (data: object) => ({ data, meta: { request_id: requestId, api_version: "1" } });

async function mount(page: Page, preview = false) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(() => localStorage.setItem("relay-hosted-locale", "ru"));
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", studio_enabled: false, registration_open: true, login_methods: ["google", "telegram", "email"],
    ...(preview && { email_preview: true }),
  }) }));
  await page.route("**/api/hosted/v1/account", route => route.fulfill({ status: 401, json: {} }));
}

test("email step keeps the sign-in intent and recovers from a send failure", async ({ page }, info) => {
  await mount(page);
  let sent = 0;
  await page.route(begin, async route => {
    const request = route.request();
    expect(new URL(request.url()).search).toBe(`?ref=${invite}&next=keys`);
    expect(request.postDataJSON()).toEqual({ email: "alice@example.test", locale: "ru" });
    sent++;
    if (sent === 1) await route.fulfill({ status: 503, json: { error: { code: "customer_email_delivery" } } });
    else if (sent === 2) await route.abort("failed");
    else await route.fulfill({ json: envelope({ sent: true }) });
  });
  await page.goto(`/login?ref=${invite}&next=keys`);
  const email = page.getByRole("button", { name: "Войти по почте" });
  const field = page.getByRole("textbox", { name: "Электронная почта" });
  await email.click();
  await expect(field).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(email).toBeFocused();
  await email.click();
  const send = page.getByRole("button", { name: "Отправить ссылку" });
  await send.click();
  await expect(page.getByRole("alert")).toHaveText("Введите корректный адрес почты.");
  expect(sent).toBe(0);
  await field.fill("alice@example.test");
  await expect(send).toBeInViewport({ ratio: 1 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath("email-entry.png") });
  await field.press("Enter");
  await expect(page.getByRole("alert")).toHaveText("Не удалось отправить письмо. Попробуйте чуть позже.");
  await expect(field).toHaveValue("alice@example.test");
  await send.click();
  await expect(page.getByRole("alert")).toContainText("Отправка не подтверждена. Проверьте входящие и спам");
  await expect(field).toHaveValue("alice@example.test");
  expect(sent).toBe(2);
  await send.click();
  await expect(page.getByRole("heading", { name: "Проверьте почту" })).toBeFocused();
  await expect(page.getByRole("button", { name: "Посмотреть письмо" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Отправить снова" })).toBeDisabled();
  await page.getByRole("button", { name: "Изменить адрес" }).click();
  await expect(field).toBeFocused();
  await expect(field).toHaveValue("alice@example.test");
});

test("opening the email link enters the requested cabinet page without another click", async ({ page, context }) => {
  await mount(page, true);
  const origin = "http://localhost:1442";
  const link = `${origin}/login/email#${token}`;
  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin });
  // The popup needs the same locale and public configuration.
  await context.addInitScript(() => localStorage.setItem("relay-hosted-locale", "ru"));
  await context.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", studio_enabled: false, registration_open: true, login_methods: ["email"], email_preview: true,
  }) }));
  await page.route(begin, route => route.fulfill({ json: envelope({ sent: true, preview: {
    subject: "Подтвердите вход · Relay", url: link,
    html: `<h1>Подтвердите вход</h1><a href="${link}" target="_blank" rel="noreferrer">Войти в кабинет</a>`,
  } }) }));
  let confirmations = 0;
  await context.route(callback, route => {
    confirmations++;
    expect(route.request().method()).toBe("POST");
    expect(route.request().postDataJSON()).toEqual({ token });
    return route.fulfill({ json: envelope({ continue_to: "/app/keys" }) });
  });
  await context.route("**/api/hosted/v1/account", route => confirmations === 0
    ? route.fulfill({ status: 401, json: {} })
    : route.fulfill({ json: envelope({
      workspace_id: requestId, csrf_token: "ab".repeat(32), api_enabled: true,
      wallet: { currency: "USD", precision: 6, available_micro_usd: "0", reserved_micro_usd: "0",
        inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" },
    }) }));
  await context.route("**/api/hosted/v1/keys", route => route.fulfill({ json: envelope({ keys: [], next_before: null }) }));
  await page.goto(`${origin}/login`);
  await page.getByRole("button", { name: "Войти по почте" }).click();
  await page.getByRole("textbox", { name: "Электронная почта" }).fill("alice@example.test");
  await page.getByRole("button", { name: "Отправить ссылку" }).click();
  await page.getByRole("button", { name: "Посмотреть письмо" }).click();
  const preview = page.getByRole("dialog", { name: "Посмотреть письмо" });
  const email = preview.locator("iframe").contentFrame();
  await expect(email.getByRole("heading", { name: "Подтвердите вход" })).toBeVisible();
  const copy = preview.getByRole("button", { name: "Скопировать ссылку" });
  const open = preview.getByRole("link", { name: "Открыть ссылку" });
  for (const control of [copy, open]) {
    await expect(control).toBeInViewport({ ratio: 1 });
    const bounds = (await preview.boundingBox())!;
    const box = (await control.boundingBox())!;
    expect(box.x - bounds.x).toBeGreaterThanOrEqual(12);
    expect(bounds.x + bounds.width - box.x - box.width).toBeGreaterThanOrEqual(12);
  }
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(link);
  expect(confirmations).toBe(0);
  const newPage = context.waitForEvent("page");
  await email.getByRole("link", { name: "Войти в кабинет" }).click();
  const cabinet = await newPage;
  await expect(cabinet).toHaveURL(`${origin}/app/keys`);
  await expect(cabinet.locator("header").getByRole("button", { name: "Создать ключ", exact: true })).toBeVisible();
  expect(confirmations).toBe(1);
  await cabinet.close();
});

test("invalid or expired links offer a new link without replaying the token", async ({ page }, info) => {
  await mount(page);
  const exchanged: unknown[] = [];
  await page.route(callback, route => {
    exchanged.push(route.request().postDataJSON());
    return route.fulfill({ status: 410, json: { error: { code: "customer_email_link_expired" } } });
  });
  await page.goto("/login/email#invalid");
  const main = page.getByRole("main");
  const heading = main.getByRole("heading", { name: "Ссылка недоступна", exact: true });
  const hint = main.getByRole("alert");
  const newLink = main.getByRole("link", { name: "Запросить ссылку", exact: true });
  await expect(newLink).toHaveAttribute("href", "/login");
  expect(exchanged).toEqual([]);

  const reply = page.waitForResponse(response => response.url().endsWith("/auth/customer/email/callback"));
  await page.evaluate(value => { location.hash = value; }, token);
  await reply;
  await expect(page).toHaveURL("/login/email");
  await expect(newLink).toBeInViewport({ ratio: 1 });
  await expect(hint).toHaveText("Откройте новую ссылку в этом браузере.");
  expect(exchanged).toEqual([{ token }]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.evaluate(() => document.fonts.ready);
  const [frame, title, message, action] = await Promise.all([main.boundingBox(), heading.boundingBox(), hint.boundingBox(), newLink.boundingBox()]);
  for (const box of [title!, message!, action!]) {
    expect(box.x + box.width / 2).toBeCloseTo(frame!.x + frame!.width / 2, 0);
  }
  expect((title!.y + action!.y + action!.height) / 2).toBeCloseTo(frame!.y + frame!.height / 2, 0);
  await page.screenshot({ path: info.outputPath("email-link-expired.png") });

  await page.reload();
  await expect(newLink).toBeVisible();
  expect(exchanged).toEqual([{ token }]);
  await newLink.click();
  await expect(page).toHaveURL("/login");
  await expect(page.getByRole("button", { name: "Войти по почте" })).toBeVisible();
});

test("a hidden link waits to be displayed, and a busy exchange can still lead to 2FA", async ({ page }) => {
  await mount(page);
  await page.addInitScript(() => {
    Object.defineProperty(document, "hidden", {
      configurable: true,
      get: () => {
        document.documentElement.dataset.emailVisibilityChecked = "yes";
        return true;
      },
    });
  });
  const exchange = hold(), retry = hold();
  let confirmations = 0;
  await page.route(callback, async route => {
    expect(route.request().method()).toBe("POST");
    expect(route.request().postDataJSON()).toEqual({ token });
    if (++confirmations === 1) {
      await exchange.wait;
      return route.fulfill({ status: 429, json: {} });
    }
    await retry.wait;
    return route.fulfill({ json: envelope({ continue_to: "/login?next=keys#totp" }) });
  });
  try {
    await page.goto(`/login/email#${token}`);
    await expect(page.locator("html")).toHaveAttribute("data-email-visibility-checked", "yes");
    await expect(page.locator("#root")).toBeEmpty();
    expect(confirmations).toBe(0);

    const first = page.waitForRequest(callback);
    await page.evaluate(() => {
      Object.defineProperty(document, "hidden", { value: false });
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await first;
    await expect(page.locator("#root")).toBeEmpty();
    exchange.release();
    await expect(page.getByRole("alert")).toHaveText("Слишком много попыток входа. Попробуйте чуть позже.");
    expect(confirmations).toBe(1);

    const second = page.waitForRequest(callback);
    await page.getByRole("button", { name: "Повторить" }).click();
    await second;
    await expect(page.locator("#root")).toBeEmpty();
  } finally { exchange.release(); retry.release(); }
  await expect(page).toHaveURL("/login?next=keys#totp");
  await expect(page.getByRole("heading", { name: "Двухфакторная аутентификация" })).toBeVisible();
  expect(confirmations).toBe(2);
});
