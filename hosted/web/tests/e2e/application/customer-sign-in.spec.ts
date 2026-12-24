import { expect, test, type Page } from "@playwright/test";

const email = "01234567-89ab-4cde-8abc-0123456789ab";
const ref = "12ab4567-89ab-4cde-8abc-0123456789ab";
const login = { name: "Вход", exact: true };
const registration = { name: "Регистрация", exact: true };
const back = { name: "Назад", exact: true };
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: email }, data });
const providerRequest = (page: Page, provider: string) => page.waitForRequest(request =>
  new URL(request.url()).pathname === `/api/hosted/v1/auth/customer/${provider}/begin` && request.method() === "POST");

function watchOwnerRequests(page: Page) {
  const requests: string[] = [];
  page.on("request", request => {
    const path = new URL(request.url()).pathname;
    if (/^\/(?:admin(?:\/|$)|api\/hosted\/v1\/(?:admin\/|auth\/(?:admin\/|customer\/local$)))/.test(path)) requests.push(path);
  });
  return requests;
}

async function mountCustomerEntry(page: Page, config: object) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/api/hosted/v1/public/config", route =>
    route.fulfill({ json: envelope({ display_name: "Relay", studio_enabled: false, ...config }) }));
  await page.route("**/api/hosted/v1/account", route => route.fulfill({ status: 401, json: {} }));
}

async function customerEntry(page: Page, open = true) {
  await mountCustomerEntry(page, { login_methods: ["google", "telegram", email], email_login_method: email,
    registration_open: open, referrals_enabled: true });
  await page.route("**/api/hosted/v1/auth/customer/*/begin*", route =>
    route.fulfill({ status: 503, json: { error: { code: "unavailable" } } }));
}

async function watchSignInExit(page: Page) {
  const opening = page.locator(".landing-opening");
  await opening.evaluate(section => {
    const panel = section.querySelector<HTMLElement>(".landing-sign-in")!;
    const hero = section.querySelector(".landing-hero")!;
    panel.addEventListener("transitionrun", event => {
      if (event.target === panel && event.propertyName === "visibility" && panel.inert
          && getComputedStyle(panel).visibility === "visible" && hero.getAnimations().some(animation =>
            "transitionProperty" in animation && ["clip-path", "min-height"].includes(String(animation.transitionProperty)))) {
        section.setAttribute("data-observed-exit", "");
      }
    });
  });
  return opening;
}

test("landing has one sign-in flow for every provider and uses only the invite link", async ({ page }, testInfo) => {
  await customerEntry(page);
  await page.goto(`/?ref=${ref}`);
  const start = page.getByRole("button", { name: "Начать", exact: true });
  await start.click();
  const signIn = page.getByRole("region", login);
  await expect(signIn.getByRole("heading", login)).toBeFocused();
  await expect(signIn.getByRole("button", registration)).toHaveCount(0);
  await expect(signIn.getByRole("textbox")).toHaveCount(0);
  await expect(signIn.getByRole("button", { name: "Войти по почте", exact: true })).toBeInViewport({ ratio: 1 });
  await expect.poll(() => signIn.evaluate(region => {
    const back = region.querySelector(".customer-sign-in-back")!.getBoundingClientRect();
    const icon = region.querySelector(".customer-sign-in-back svg")!.getBoundingClientRect();
    const provider = region.querySelector(".customer-provider-choice")!.getBoundingClientRect();
    return Math.abs(icon.left - provider.left) < 1 && back.height >= 44 && back.width < provider.width
      && document.documentElement.scrollWidth <= innerWidth;
  })).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("login.png") });
  for (const [id, name] of [
    ["google", "Продолжить через Google"], ["telegram", "Продолжить через Telegram"], [email, "Войти по почте"],
  ] as const) {
    const begin = providerRequest(page, id);
    await signIn.getByRole("button", { name, exact: true }).click();
    expect(new URL((await begin).url()).search).toBe(`?ref=${ref}`);
    await expect(signIn.getByRole("alert")).toBeVisible();
  }
  await signIn.getByRole("button", back).click();
  await expect(start).toBeFocused();
  await expect(page.locator(".landing-sign-in")).toHaveCount(0);
  await start.press("Enter");
  await expect(signIn.getByRole("heading", login)).toBeVisible();
});

test("start reveals the sign-in form while the hero moves from its current position", async ({ page }) => {
  await customerEntry(page);
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/");
  const start = page.getByRole("button", { name: "Начать", exact: true });
  await expect(start).toBeVisible();
  const opening = page.locator(".landing-opening");
  await opening.evaluate(async section => {
    await document.fonts.ready;
    const root = section.closest(".landing-home")!;
    const hero = section.querySelector(".landing-hero")!;
    const top = hero.getBoundingClientRect().top;
    const observer = new MutationObserver(() => {
      observer.disconnect();
      section.setAttribute("data-entry-start-offset", String(Math.round(hero.getBoundingClientRect().top - top)));
    });
    observer.observe(root, { attributes: true, attributeFilter: ["data-sign-in"] });
    section.addEventListener("transitionrun", event => {
      if (!(event instanceof TransitionEvent)) return;
      if (event.target === hero && ["clip-path", "min-height"].includes(event.propertyName))
        section.setAttribute("data-observed-hero-turn", "");
      if (event.target instanceof Element && event.target.matches(".landing-sign-in-content")
          && event.propertyName === "opacity")
        section.setAttribute("data-observed-form-fade", "");
    });
  });
  await start.click();
  await expect(opening).toHaveAttribute("data-entry-start-offset", "0");
  await expect(opening).toHaveAttribute("data-observed-hero-turn", "");
  await expect(opening).toHaveAttribute("data-observed-form-fade", "");
  await expect(page.locator(".landing-sign-in-content")).toHaveCSS("opacity", "1");
  await expect(page.getByRole("heading", login)).toBeFocused();
});

test("back plays the reverse hero transition before removing the landing form", async ({ page }) => {
  await customerEntry(page);
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/");
  const start = page.getByRole("button", { name: "Начать", exact: true });
  await start.click();
  await expect(page.locator(".landing-sign-in-content")).toHaveCSS("opacity", "1");
  const opening = await watchSignInExit(page);
  await page.getByRole("button", back).click();
  await expect(opening).toHaveAttribute("data-observed-exit", "");
  await expect(page.locator(".landing-sign-in")).toHaveCount(0);
  await expect(page.locator(".landing-hero-content")).toHaveCSS("opacity", "1");
  await expect(start).toBeFocused();
});

test("the form can reopen during the reverse transition without keeping its previous error", async ({ page }) => {
  await customerEntry(page);
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/");
  await page.getByRole("button", { name: "Начать", exact: true }).click();
  const signIn = page.getByRole("region", login);
  await signIn.getByRole("button", { name: "Продолжить через Google", exact: true }).click();
  await expect(signIn.getByRole("alert")).toBeVisible();
  await expect(page.locator(".landing-sign-in-content")).toHaveCSS("opacity", "1");
  await page.locator(".landing-opening").evaluate(section => {
    const panel = section.querySelector<HTMLElement>(".landing-sign-in")!;
    panel.addEventListener("transitionrun", event => {
      if (event.target === panel && event.propertyName === "visibility" && panel.inert)
        section.querySelector<HTMLButtonElement>(".landing-start")?.click();
    });
  });
  await page.keyboard.press("Escape");
  await expect(page.getByRole("heading", login)).toBeFocused();
  await expect(page.locator(".landing-sign-in-content")).toHaveCSS("opacity", "1");
  await expect(signIn.getByRole("alert")).toHaveCount(0);
});

test("back from direct sign-in animates to the landing without reloading and keeps the referral", async ({ page }) => {
  await customerEntry(page);
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto(`/login?ref=${ref}&next=keys`);
  const opening = await watchSignInExit(page);
  await page.getByRole("link", back).click();
  await expect(page).toHaveURL(`/?ref=${ref}`);
  await expect(opening).toHaveAttribute("data-observed-exit", "");
  await expect(page.locator(".landing-sign-in")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Начать", exact: true })).toBeVisible();
  await page.goBack();
  await expect(page).toHaveURL(`/login?ref=${ref}&next=keys`);
  await expect(page.getByRole("heading", login)).toBeFocused();
});

test("the protected cabinet opens the landing form and preserves the sign-in intent", async ({ page }, testInfo) => {
  await customerEntry(page);
  const ownerRequests = watchOwnerRequests(page);
  await page.goto(`/app/keys?ref=${ref}`);
  await expect(page).toHaveURL(url => url.pathname === "/login"
    && url.searchParams.get("next") === "keys" && url.searchParams.get("ref") === ref);
  await expect(page.getByRole("region", login).getByRole("heading", { ...login, level: 1 })).toBeFocused();
  await expect(page).toHaveTitle("Вход · Relay");

  await page.goto(`/login?purpose=register&ref=${ref}&next=keys#registration-closed`);
  const signIn = page.getByRole("region", login);
  await expect(signIn.getByRole("link", back)).toHaveAttribute("href", `/?ref=${ref}`);
  await expect(signIn.getByRole("alert")).toHaveText("Регистрация сейчас закрыта.");
  await expect(signIn.getByRole("button", registration)).toHaveCount(0);
  await expect(signIn.getByRole("textbox")).toHaveCount(0);
  const emailButton = signIn.getByRole("button", { name: "Войти по почте", exact: true });
  await expect(emailButton).toBeInViewport({ ratio: 1 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("direct-registration-closed.png") });
  await expect(page).toHaveURL(url => !url.hash);
  const begin = providerRequest(page, email);
  await emailButton.click();
  expect(new URL((await begin).url()).search).toBe(`?ref=${ref}&next=keys`);
  await expect(signIn.getByRole("alert")).not.toHaveText("Регистрация сейчас закрыта.");
  await signIn.getByRole("link", back).click();
  await expect(page).toHaveURL(`/?ref=${ref}`);
  expect(ownerRequests).toEqual([]);
});

test("sign-in explains recoverable failures without implying an account restriction", async ({ page }, info) => {
  await customerEntry(page);
  const signIn = page.getByRole("region", login);
  for (const [fragment, message] of [
    ["cancelled", "Вход отменён."],
    ["browser", "Начните и завершите вход в одном браузере."],
    ["expired", "Эта попытка входа больше не действует. Начните заново."],
    ["provider-unavailable", "Этот способ входа временно недоступен. Попробуйте позже."],
    ["verification-failed", "Не удалось подтвердить вход. Войдите заново в том же браузере."],
    ["denied", "Не удалось войти. Попробуйте снова."],
  ] as const) {
    await page.goto(`/login?ref=${ref}&next=keys#${fragment}`);
    await expect(signIn.getByRole("alert")).toHaveText(message);
    await expect(page).toHaveURL(`/login?ref=${ref}&next=keys`);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    if (fragment !== "denied") await page.goto("about:blank");
  }
  await page.screenshot({ path: info.outputPath("sign-in-failed.png") });
  const retry = providerRequest(page, "google");
  const google = signIn.getByRole("button", { name: /Google/ });
  await google.click();
  expect(new URL((await retry).url()).search).toBe(`?ref=${ref}&next=keys`);
  await expect(signIn.getByRole("alert")).toHaveText("Вход не подтверждён. Проверьте, открыт ли кабинет.");
  for (const [status, message] of [
    [429, "Слишком много попыток входа. Попробуйте чуть позже."],
    [400, "Не удалось войти. Попробуйте снова."],
    [200, "Не удалось войти. Попробуйте снова."],
  ] as const) {
    await page.route("**/api/hosted/v1/auth/customer/google/begin*", route =>
      route.fulfill({ status, json: envelope({ authorization_url: "not a URL" }) }), { times: 1 });
    const response = page.waitForResponse(r => r.url().includes("/auth/customer/google/begin"));
    await google.click();
    expect((await response).status()).toBe(status);
    await expect(signIn.getByRole("alert")).toHaveText(message);
  }
});

test("the customer cabinet offers Retry for a failed read and sign-in when access is denied", async ({ page }) => {
  await customerEntry(page);
  let status = 503;
  await page.route("**/api/hosted/v1/account", route => route.fulfill({ status, json: {} }));

  await page.goto(`/app/keys?ref=${ref}`);
  await expect(page.getByRole("alert")).toHaveText("Сервер не смог вернуть данные. Обновите их чуть позже.");
  await expect(page).toHaveURL(`/app/keys?ref=${ref}`);

  status = 403;
  await page.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(page).toHaveURL(url => url.pathname === "/login"
    && url.searchParams.get("next") === "keys" && url.searchParams.get("ref") === ref);
  await expect(page.getByRole("heading", login)).toBeFocused();
});

test("the guide uses the same sign-in flow in its dialog", async ({ page }) => {
  await customerEntry(page);
  await page.goto(`/docs?ref=${ref}`);
  await page.getByRole("button", { name: "Начать", exact: true }).click();
  const dialog = page.getByRole("dialog", login);
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("button", registration)).toHaveCount(0);
  await expect(dialog.getByRole("textbox")).toHaveCount(0);
  const begin = providerRequest(page, email);
  await dialog.getByRole("button", { name: "Войти по почте", exact: true }).click();
  expect(new URL((await begin).url()).search).toBe(`?ref=${ref}`);
});

test("customer sign-out returns to the shared form without opening the owner cabinet", async ({ page }) => {
  await customerEntry(page);
  const ownerRequests = watchOwnerRequests(page);
  const csrf = "a".repeat(64);
  let signedIn = true;
  await page.route("**/api/hosted/v1/account", route => signedIn
    ? route.fulfill({ json: envelope({ workspace_id: email, csrf_token: csrf, api_enabled: true,
        wallet: { currency: "USD", precision: 6, available_micro_usd: "0", reserved_micro_usd: "0",
          inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" } }) })
    : route.fulfill({ status: 401, json: {} }));
  await page.route("**/api/hosted/v1/auth/customer/logout", route => {
    expect(route.request().method()).toBe("POST");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    signedIn = false;
    return route.fulfill({ json: envelope({ signed_out: true }) });
  });
  await page.goto("/app/profile#security");
  await page.getByRole("button", { name: "Выйти", exact: true }).click();
  const exit = page.getByRole("dialog", { name: "Выйти из аккаунта?", exact: true });
  await exit.getByRole("button", { name: "Выйти", exact: true }).click();
  await expect(page).toHaveURL("/login");
  const signIn = page.getByRole("region", login);
  await expect(signIn.getByRole("heading", login)).toBeFocused();
  await expect(signIn.getByRole("button", { name: "Продолжить через Google", exact: true })).toBeVisible();
  expect(signedIn).toBe(false);
  expect(ownerRequests).toEqual([]);
});

test("qualification and the second factor retain their separate entry steps", async ({ page }) => {
  await customerEntry(page);
  await page.goto("/login?review=1");
  await expect(page.getByRole("heading", { name: "Получить код для проверки", exact: true })).toBeVisible();
  await expect(page.getByRole("button", registration)).toHaveCount(0);
  const begin = providerRequest(page, "google");
  await page.getByRole("button", { name: "Продолжить через Google", exact: true }).click();
  expect(new URL((await begin).url()).search).toBe("?purpose=review");
  await page.goto(`/login#review=${ref}`);
  await expect(page.getByRole("heading", { name: "Ваш код для проверки", exact: true })).toBeVisible();
  await expect(page.getByText(ref, { exact: true })).toBeVisible();
  await expect(page).toHaveURL("/login");

  await page.goto(`/login?next=keys&ref=${ref}#totp`);
  await expect(page.getByRole("heading", { name: "Двухфакторная аутентификация", exact: true })).toBeVisible();
  await expect(page.getByRole("textbox")).toBeFocused();
  await page.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(page).toHaveURL(`/login?next=keys&ref=${ref}`);
  await expect(page.getByRole("region", login)).toBeVisible();
});

test("closed registration leaves the default sign-in available", async ({ page }) => {
  await customerEntry(page, false);
  await page.goto("/?ref=invalid");
  await page.getByRole("button", { name: "Начать", exact: true }).click();
  const signIn = page.getByRole("region", login);
  await expect(signIn.getByRole("button", registration)).toHaveCount(0);
  await expect(signIn.getByRole("textbox")).toHaveCount(0);
  const begin = providerRequest(page, "google");
  await signIn.getByRole("button", { name: "Продолжить через Google", exact: true }).click();
  expect(new URL((await begin).url()).search).toBe("");
});

test("a local guest opens customer sign-in without probing or opening the owner cabinet", async ({ page }, testInfo) => {
  await mountCustomerEntry(page, { local_cabinet: true, login_methods: [], registration_open: false });
  const ownerRequests = watchOwnerRequests(page);
  await page.goto("/");
  const start = page.getByRole("button", { name: "Начать", exact: true });
  await expect(page.getByRole("link", { name: "Локальный кабинет", exact: true })).toHaveCount(0);
  await start.click();
  const signIn = page.getByRole("region", login);
  await expect(signIn.getByRole("heading", login)).toBeFocused();
  await expect(signIn.getByRole("status")).toHaveText("Вход для пользователей пока не настроен.");
  await expect(signIn.getByRole("button", registration)).toHaveCount(0);
  await expect(signIn.getByRole("status")).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: testInfo.outputPath("local-login.png") });
  await signIn.getByRole("button", back).click();
  await expect(start).toBeFocused();

  await page.goto("/app/overview");
  await expect(page).toHaveURL(/\/login$/);
  await expect(signIn.getByRole("heading", login)).toBeFocused();
  await page.goto(`/app/keys?ref=${ref}`);
  await expect(page).toHaveURL(url => url.pathname === "/login"
    && url.searchParams.get("next") === "keys" && url.searchParams.get("ref") === ref);
  await expect(signIn.getByRole("status")).toHaveText("Вход для пользователей пока не настроен.");
  expect(ownerRequests).toEqual([]);
});
