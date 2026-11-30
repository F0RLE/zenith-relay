import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { phoneFilters, showExtraFilters } from "./usage-filters";

async function navigate(page: Page, name: string) {
  const navigation = page.locator(".relay-sidebar");
  if (!await navigation.isVisible()) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await navigation.getByRole("button", { name, exact: true }).click();
}

test.beforeEach(async ({ page }) => {
  await page.goto("/preview.html");
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
});

test("customer screens navigate without overflow or real API calls", async ({ page }) => {
  const errors: string[] = [];
  const external: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  page.on("request", request => { if (!request.url().startsWith("http://127.0.0.1:1442/")) external.push(request.url()); });
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("img", { name: /Точные значения доступны/ })).toHaveCount(4);
  const stacked = page.viewportSize()!.width < 640;
  await expect(page.locator(".hosted-tools")).toHaveCSS("border-bottom-width", stacked ? "1px" : "0px");
  await expect(page.locator(".mode-picker")).toHaveCSS("border-bottom-width", "0px");
  for (const name of ["Использование", "Модели", "Статус", "API-ключи", "Профиль", "Обзор"]) {
    await navigate(page, name);
    if (name === "Модели") await expect(page.getByRole("table", { name, exact: true })).toBeVisible();
    else await expect(page.getByRole("heading", { name: name === "Профиль" ? "Баланс и профиль" : name, exact: true })).toBeVisible();
    await expect(page.locator(".relay-page :is(.page-heading, .relay-page-header):visible"))
      .toHaveCSS("border-bottom-width", stacked || name === "Обзор" ? "0px" : "1px");
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  }
  await navigate(page, "Модели");
  await expect(page.getByRole("table", { name: "Модели", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(errors).toEqual([]);
  expect(external).toEqual([]);
});

test("Overview keeps its filters when navigating away without changing the wallet", async ({ page }) => {
  await page.getByRole("combobox", { name: "Модель статистики", exact: true }).click();
  await page.getByRole("option", { name: "GPT", exact: true }).click();
  await page.getByRole("group", { name: "Период статистики" }).getByRole("button", { name: "7 дней", exact: true }).click();
  await navigate(page, "Использование");
  if (phoneFilters(page)) await showExtraFilters(page);
  await expect(page.getByRole("combobox", { name: "Модель", exact: true })).toHaveText(phoneFilters(page) ? "Все" : "Все модели");
  await expect(page.getByRole("combobox", { name: "Период, UTC", exact: true })).toHaveText("Сегодня");
  await expect(page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true })).toBeVisible();
  await page.goBack();
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("combobox", { name: "Модель статистики", exact: true })).toHaveText("GPT");
  await expect(page.getByRole("group", { name: "Период статистики" }).getByRole("button", { name: "7 дней", exact: true })).toHaveAttribute("aria-pressed", "true");
});

test("top-up stays local without scaffold labels; Billing never becomes request history", async ({ page }) => {
  await navigate(page, "Профиль");
  const operations = page.getByRole("region", { name: "Платёжные операции", exact: true });
  await expect(operations).not.toContainText(/API-ключ|demo_request_|Токены/);
  await page.getByRole("spinbutton", { name: "Сумма, USD", exact: true }).fill("1e2");
  await expect(page.locator(".preview-note")).toHaveCount(0);
  await page.getByRole("button", { name: "Пополнить на $100", exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator(".topup-confirmation")).toHaveText("+$100,00");
  await expect(page.getByRole("button", { name: "Баланс: 142,80 USD", exact: true })).toBeVisible();
  await expect(operations.locator("tbody tr").first()).toContainText("Пополнение");
  await expect(operations.locator("tbody tr").first()).toContainText("+$100,00");
  expect(await page.locator("body").innerText()).not.toMatch(/демо|вымышл|макет|до перезагрузки/iu);
  await page.reload();
  await expect(page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true })).toBeVisible();
});

test("Profile stays at the sidebar bottom while content scrolls", async ({ page }) => {
  await page.goto("/preview.html?page=billing");
  const sidebar = page.locator(".relay-sidebar");
  await expect(page.locator(".relay-shell")).toBeVisible();
  if (!await sidebar.isVisible()) await page.getByRole("button", { name: "Меню", exact: true }).click();
  const profile = sidebar.getByRole("button", { name: "Профиль", exact: true });
  await expect(profile).toBeVisible();
  expect(await profile.evaluate(element => {
    const bounds = element.getBoundingClientRect();
    const navigation = document.querySelector(".sidebar-main-nav > :first-child")!.getBoundingClientRect();
    return bounds.top >= navigation.bottom && bounds.left >= 0 && bounds.right <= innerWidth && bounds.bottom <= innerHeight;
  })).toBe(true);
  if (page.viewportSize()!.width >= 640) {
    expect(await profile.evaluate(element => element.getBoundingClientRect().bottom > innerHeight - 150)).toBe(true);
    await page.locator(".relay-content").evaluate(element => { element.scrollTop = element.scrollHeight; });
    expect(await profile.evaluate(element => {
      const bounds = element.getBoundingClientRect();
      return bounds.top >= 0 && bounds.bottom <= innerHeight && bounds.bottom > innerHeight - 150;
    })).toBe(true);
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("the owner opens the customer cabinet and can return to admin", async ({ page, context }) => {
  await page.goto("/app/overview");
  await expect(page.locator(".sidebar-account-nav > *")).toHaveText(["Профиль", "Помощь"]);
  await page.goto("/admin/pools");
  const sidebar = page.locator(".relay-sidebar");
  await expect(page.getByRole("heading", { name: "Пул", exact: true })).toBeVisible();
  if (!await sidebar.isVisible()) await page.getByRole("button", { name: "Меню", exact: true }).click();
  const accountNavigation = sidebar.locator(".sidebar-account-nav");
  await expect(accountNavigation.locator(":scope > *")).toHaveText(["Профиль", "Кабинет пользователя", "Помощь"]);
  const link = accountNavigation.getByRole("link", { name: "Кабинет пользователя (в новой вкладке)", exact: true });
  const [cabinet] = await Promise.all([context.waitForEvent("page"), link.click()]);
  await expect(cabinet).toHaveURL("/app/overview");
  await expect(cabinet.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  expect(await cabinet.evaluate(() => window.opener === null)).toBe(true);
  await expect(page).toHaveURL("/admin/pools");

  await navigate(cabinet, "API-ключи");
  await expect(cabinet.getByRole("button", { name: "Создать ключ", exact: true })).toBeVisible();
  await cabinet.reload();
  await expect(cabinet.getByRole("button", { name: "Создать ключ", exact: true })).toBeVisible();
  const customerSidebar = cabinet.locator(".relay-sidebar");
  if (!await customerSidebar.isVisible()) await cabinet.getByRole("button", { name: "Меню", exact: true }).click();
  const customerNavigation = customerSidebar.locator(".sidebar-account-nav");
  await expect(customerNavigation.locator(":scope > *")).toHaveText(["Профиль", "Админка", "Помощь"]);
  const back = customerNavigation.getByRole("link", { name: "Админка", exact: true });
  await expect(back).toHaveAttribute("href", "/admin/overview");
  await back.click();
  await expect(cabinet).toHaveURL("/admin/overview");
  await expect(cabinet.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page).toHaveURL("/admin/pools");
});

test("the header puts balance before notifications, language and theme", async ({ page }, testInfo) => {
  await expect(page.locator(".sidebar-footer")).toHaveCount(0);
  await expect(page.locator(".relay-sidebar").getByRole("button", { name: "Подключение и помощь", exact: true, includeHidden: true })).toHaveCount(0);
  await expect(page.locator(".notification-dot, .topbar-divider")).toHaveCount(0);
  const header = page.locator(".hosted-tools");
  const balance = header.getByRole("button", { name: "Баланс: 42,80 USD", exact: true });
  const bell = header.getByRole("button", { name: /^Уведомления:/ });
  const language = header.getByRole("combobox", { name: /^Язык:/ });
  const theme = header.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ });
  await expect(header.getByLabel("Профиль", { exact: true })).toHaveCount(0);
  await expect(balance).toContainText("$42,80");
  await expect.poll(() => balance.locator("span").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  const balanceBox = (await balance.boundingBox())!;
  let right = balanceBox.x + balanceBox.width;
  expect(balanceBox.x).toBeGreaterThanOrEqual(0);
  for (const control of [bell, language, theme]) {
    const box = (await control.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(right);
    expect(box.y).toBe(balanceBox.y);
    expect(box.height).toBe(balanceBox.height);
    right = box.x + box.width;
  }
  expect(right).toBeLessThanOrEqual(page.viewportSize()!.width);
  await expect(bell).toHaveAccessibleName("Уведомления: нет новых");
  await header.screenshot({ path: testInfo.outputPath("header-utilities.png") });
  await balance.focus();
  for (const control of [bell, language, theme]) {
    await page.keyboard.press("Tab");
    await expect(control).toBeFocused();
  }
  await language.press("Enter");
  await expect(header.getByRole("listbox")).toBeFocused();
  await expect(balance).toBeVisible();
  await page.keyboard.press("Shift+Tab");
  await expect(bell).toBeFocused();

  const scheme = await page.locator(".relay-app").evaluate(element => getComputedStyle(element).colorScheme);
  await theme.click();
  expect(await page.locator(".relay-app").evaluate(element => getComputedStyle(element).colorScheme)).not.toBe(scheme);
  await expect(bell).toHaveAttribute("data-unread", "false");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("Profile opens account settings with separate customer dialogs", async ({ page }, testInfo) => {
  const requests: string[] = [];
  page.on("request", request => {
    if (new URL(request.url()).pathname.startsWith("/api/hosted/")) requests.push(request.url());
  });
  await page.goto("/app/overview");
  await expect(page.getByRole("heading", { name: "Обзор", level: 1, exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Выйти", exact: true })).toHaveCount(0);
  await navigate(page, "Профиль");
  await expect(page).toHaveURL(/\/app\/profile$/);
  const identity = page.getByRole("region", { name: "Аккаунт и безопасность", exact: true });
  await expect(identity).toBeVisible();
  await identity.screenshot({ path: testInfo.outputPath("account-security.png"), animations: "disabled" });

  const edit = identity.getByRole("button", { name: "Изменить имя" });
  const form = page.getByRole("dialog", { name: "Изменить имя", exact: true });
  const name = form.getByRole("textbox", { name: "Имя", exact: true });
  const save = form.getByRole("button", { name: "Сохранить", exact: true });
  await edit.press("Enter");
  await expect(name).toBeFocused();
  await form.screenshot({ path: testInfo.outputPath("edit-name.png"), animations: "disabled" });
  await expect(save).toBeDisabled();
  await name.fill("а".repeat(65));
  await save.click();
  await expect(name).toHaveAttribute("aria-invalid", "true");
  await expect(form.getByRole("alert")).toBeVisible();
  await name.press("Escape");
  await expect(edit).toBeFocused();
  await edit.click();
  await name.fill(" Мария Чэнь ");
  await name.press("Enter");
  await expect(edit).toBeFocused();
  await expect(identity.getByText("Мария Чэнь", { exact: true })).toBeVisible();
  await expect(identity.locator(".customer-avatar")).toHaveText("МЧ");

  for (const [label, hint] of [
    ["Сменить пароль", "В этой сессии смена пароля недоступна."],
    ["Привязать почту", "Вход по почте не настроен."],
  ]) {
    const action = identity.getByRole("button", { name: label, exact: true });
    const dialog = page.getByRole("dialog", { name: label, exact: true });
    await action.click();
    await expect(dialog).toContainText(hint!);
    await expect(dialog).toBeInViewport({ ratio: 1 });
    await dialog.getByRole("button", { name: "Готово", exact: true }).click();
    await expect(action).toBeFocused();
  }

  await expect(page.getByRole("button", { name: "Выйти", exact: true })).toHaveCount(1);
  const signOut = identity.getByRole("button", { name: "Выйти", exact: true });
  await signOut.click();
  const exit = page.getByRole("dialog", { name: "Выйти из аккаунта?", exact: true });
  const cancel = exit.getByRole("button", { name: "Отмена", exact: true });
  await expect(cancel).toBeFocused();
  await cancel.press("Escape");
  await expect(signOut).toBeFocused();
  await signOut.click();
  await exit.getByRole("button", { name: "Выйти", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Просмотр завершён", exact: true })).toBeVisible();
  await expect(page.locator(".relay-shell")).toHaveCount(0);
  await page.getByRole("button", { name: "Вернуться в кабинет", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Баланс и профиль", exact: true })).toBeVisible();
  await expect(identity).toBeVisible();
  expect(requests).toEqual([]);
});
