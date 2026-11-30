import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";

async function navigate(page: Page, name: string) {
  const sidebar = page.locator(".relay-sidebar");
  await expect(page.locator(".hosted-app")).toBeVisible();
  if (!await sidebar.isVisible()) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await sidebar.getByRole("button", { name, exact: true }).click();
}

async function fits(page: Page) {
  await page.evaluate(() => document.fonts.ready);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  for (const element of await page.locator(".owner-notifications-page :is(input, textarea, select, button)").all()) {
    const bounds = await element.boundingBox();
    expect(bounds!.x).toBeGreaterThanOrEqual(0);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(page.viewportSize()!.width + 1);
  }
}

test("notification management is an admin-only destination with history and reload support", async ({ page }, testInfo) => {
  await page.goto("/admin/overview");
  await navigate(page, "Уведомления");
  await expect(page).toHaveURL(/\/admin\/notifications$/);
  await expect(page.getByRole("heading", { name: "Уведомления", exact: true })).toBeVisible();
  await expect(page.getByText("Черновики", { exact: true })).toBeVisible();
  await expect(page.getByText("Черновики только для предпросмотра:")).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Черновиков уведомлений пока нет" })).toBeVisible();
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("notifications-empty.png"), fullPage: true });
  await page.reload();
  await expect(page.getByRole("heading", { name: "Уведомления", exact: true })).toBeVisible();
  await navigate(page, "Использование");
  await page.goBack();
  await expect(page.getByRole("heading", { name: "Уведомления", exact: true })).toBeVisible();
  await page.goto("/app/overview");
  await expect(page.locator(".sidebar-main-nav").getByRole("button", { name: "Уведомления", exact: true })).toHaveCount(0);
  await page.goto("/app/notifications");
  await expect(page.getByRole("heading", { name: "Страница не найдена", exact: true })).toBeVisible();
});

test("preview drafts can be created, edited and deleted without sending notifications", async ({ page }, testInfo) => {
  const mutations: string[] = [];
  page.on("request", request => { if (["POST", "PUT", "PATCH", "DELETE"].includes(request.method())) mutations.push(request.url()); });
  await page.goto("/admin/notifications");
  const surface = page.locator(".owner-notifications-page:visible");
  await surface.getByRole("button", { name: "Новое уведомление", exact: true }).click();
  await expect(surface.getByLabel("Заголовок", { exact: true })).toBeFocused();
  const save = surface.getByRole("button", { name: "Сохранить черновик", exact: true });
  await expect(save).toBeDisabled();
  await surface.getByLabel("Заголовок", { exact: true }).fill("Preview service notice");
  await surface.getByLabel("Сообщение", { exact: true }).fill("   ");
  await expect(save).toBeDisabled();
  await surface.getByLabel("Сообщение", { exact: true }).fill("A synthetic announcement for all users.\nNo delivery is performed.");
  const send = surface.getByRole("button", { name: "Отправить", exact: true });
  await expect(send).toBeDisabled();
  await expect(send).toHaveAccessibleDescription("Отправка станет доступна после подключения API уведомлений.");
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("notifications-editor.png"), fullPage: true });
  await save.click();
  const row = surface.getByRole("article", { name: "Preview service notice", exact: true });
  await expect(row).toContainText("Черновик");
  await expect(surface.getByRole("button", { name: "Новое уведомление", exact: true })).toBeFocused();
  await navigate(page, "Использование");
  await navigate(page, "Уведомления");
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: "Изменить", exact: true }).click();
  await surface.getByLabel("Сообщение", { exact: true }).fill("Unsaved change");
  await surface.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(row).not.toContainText("Unsaved change");
  await expect(row.getByRole("button", { name: "Изменить", exact: true })).toBeFocused();
  await row.getByRole("button", { name: "Изменить", exact: true }).click();
  await surface.getByLabel("Сообщение", { exact: true }).fill("Updated announcement");
  await save.click();
  await expect(row).toContainText("Updated announcement");
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("notifications-draft.png"), fullPage: true });
  await row.getByRole("button", { name: "Удалить", exact: true }).click();
  await expect(row).toContainText("Удалить черновик?");
  await row.getByRole("button", { name: "Отмена", exact: true }).click();
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: "Удалить", exact: true }).click();
  await row.getByRole("button", { name: "Удалить", exact: true }).click();
  await expect(row).toHaveCount(0);
  expect(mutations).toEqual([]);
});

test("owner formats selected text and reviews a draft without navigation or sending", async ({ page }, testInfo) => {
  const posts: string[] = [];
  page.on("request", request => { if (request.method() === "POST") posts.push(request.url()); });
  await page.goto("/admin/notifications");
  const surface = page.locator(".owner-notifications-page:visible");
  await surface.getByRole("button", { name: "Новое уведомление", exact: true }).click();
  const title = surface.getByLabel("Заголовок", { exact: true });
  const message = surface.getByLabel("Сообщение", { exact: true });
  const menu = page.getByRole("menu", { name: "Формат", exact: true });
  const bold = menu.getByRole("menuitem", { name: "Жирный", exact: true });
  const link = menu.getByRole("menuitem", { name: "Ссылка", exact: true });
  const destination = surface.getByRole("combobox", { name: "Раздел кабинета", exact: true });
  const previewButton = surface.getByRole("button", { name: "Предпросмотр", exact: true });
  const preview = surface.getByRole("region", { name: "Предпросмотр", exact: true });
  const text = "15% дешевле для всей группы Claude.\nМодели и тарифы";
  const formatted = "**15%** дешевле для всей группы Claude.\n[Модели и тарифы](/app/models)";
  const select = (word: string) => message.evaluate((el: HTMLTextAreaElement, phrase) => {
    const start = el.value.indexOf(phrase);
    el.focus();
    el.setSelectionRange(start, start + phrase.length);
  }, word);

  await title.fill("Цены на модели Claude снижены");
  await message.fill(text);
  await message.press("Control+Home");
  for (let i = 0; i < 3; i++) await message.press("Shift+ArrowRight");
  await message.click({ button: "right", position: { x: 17, y: 22 } });
  await expect(menu).toBeVisible();
  await expect(bold).toBeFocused();
  expect(await menu.evaluate(el => {
    const { top, left, right, bottom } = el.getBoundingClientRect();
    return top >= 8 && left >= 8 && right <= innerWidth - 8 && bottom <= innerHeight - 8;
  })).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("notification-selection-menu.png") });
  await page.keyboard.press("ArrowDown");
  await expect(link).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(message).toBeFocused();
  await message.press("Shift+F10");
  await expect(bold).toBeFocused();
  await bold.click();
  await expect(message).toHaveValue(text.replace("15%", "**15%**"));
  await expect(message).toBeFocused();
  expect(await message.evaluate((el: HTMLTextAreaElement) => el.value.slice(el.selectionStart, el.selectionEnd))).toBe("15%");
  await message.press("Control+b");
  await expect(message).toHaveValue(text);
  await message.press("Control+b");
  await select("Модели и тарифы");
  await message.press("Control+k");
  await expect(destination).toBeFocused();
  const insert = surface.getByRole("button", { name: "Вставить", exact: true });
  await expect(insert).toBeDisabled();
  await expect(destination.locator("option[value^='/app/']")).toHaveCount(6);
  await fits(page);
  await page.screenshot({ path: testInfo.outputPath("notification-link-picker.png"), fullPage: true });
  await destination.selectOption("/app/models");
  await insert.click();
  await expect(message).toHaveValue(formatted);
  await expect(message).toBeFocused();

  await previewButton.click();
  await expect(previewButton).toHaveAttribute("aria-pressed", "true");
  await expect(preview.locator("strong")).toHaveText("15%");
  await expect(preview.locator(".notice-link")).toHaveText("Модели и тарифы");
  await expect(preview.getByRole("link")).toHaveCount(0);
  expect(await preview.locator(".notice-message").textContent()).toBe(text);
  await fits(page);
  await preview.screenshot({ path: testInfo.outputPath("notification-formatted-preview.png") });
  await previewButton.click();
  await expect(preview).toHaveCount(0);
  const save = surface.getByRole("button", { name: "Сохранить черновик", exact: true });
  await save.click();
  const row = surface.getByRole("article", { name: "Цены на модели Claude снижены", exact: true });
  await expect(row.locator("strong")).toHaveText("15%");
  await expect(row.locator(".notice-link")).toHaveText("Модели и тарифы");
  await row.getByRole("button", { name: "Изменить", exact: true }).click();
  await expect(message).toHaveValue(formatted);
  await select("Модели и тарифы");
  const format = surface.getByRole("button", { name: "Формат", exact: true });
  await format.click();
  await link.click();
  await expect(destination).toHaveValue("/app/models");
  await surface.getByRole("button", { name: "Убрать ссылку", exact: true }).click();
  await expect(message).toHaveValue(text.replace("15%", "**15%**"));
  await expect(message).toBeFocused();
  expect(posts).toEqual([]);
});

test("notice preview keeps title, HTML and off-site links as text and respects the message limit", async ({ page }) => {
  await page.goto("/admin/notifications");
  const surface = page.locator(".owner-notifications-page:visible");
  await surface.getByRole("button", { name: "Новое уведомление", exact: true }).click();
  const message = surface.getByLabel("Сообщение", { exact: true });
  const text = "<b>Просто текст</b>\n[Внешний адрес](https://example.invalid)\n[Скрипт](javascript:alert(1))";
  await surface.getByLabel("Заголовок", { exact: true }).fill("**Заголовок**");
  await message.fill(text);
  const toggle = surface.getByRole("button", { name: "Предпросмотр", exact: true });
  await toggle.click();
  const preview = surface.getByRole("region", { name: "Предпросмотр", exact: true });
  await expect(preview.getByRole("heading")).toHaveText("**Заголовок**");
  expect(await preview.locator(".notice-message").textContent()).toBe(text);
  await expect(preview.locator("b, a")).toHaveCount(0);
  await toggle.click();

  const atLimit = "X".repeat(3998);
  await message.fill(atLimit);
  await message.press("Control+a");
  await message.press("Control+b");
  await expect(surface.getByRole("alert")).toHaveText("Максимум 4000 символов.");
  await expect(message).toHaveValue(atLimit);
});

test("the context menu preserves native editing with no selection and can copy a selected phrase", async ({ page }) => {
  await page.addInitScript(() => Object.defineProperty(navigator, "clipboard", {
    value: { writeText: (text: string) => { sessionStorage.setItem("clipboard-check", text); return Promise.resolve(); } },
  }));
  await page.goto("/admin/notifications");
  const surface = page.locator(".owner-notifications-page:visible");
  await surface.getByRole("button", { name: "Новое уведомление", exact: true }).click();
  const message = surface.getByLabel("Сообщение", { exact: true });
  const menu = page.getByRole("menu", { name: "Формат", exact: true });
  await message.fill("15% дешевле");
  expect(await message.evaluate(el => el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })))).toBe(true);
  await expect(menu).toHaveCount(0);
  await message.press("Control+a");
  await message.click({ button: "right", position: { x: 17, y: 22 } });
  await menu.getByRole("menuitem", { name: "Копировать", exact: true }).click();
  await expect(menu).toHaveCount(0);
  await expect(message).toBeFocused();
  expect(await page.evaluate(() => sessionStorage.getItem("clipboard-check"))).toBe("15% дешевле");
  await message.dispatchEvent("keydown", { key: "и", code: "KeyB", ctrlKey: true });
  await expect(message).toHaveValue("**15% дешевле**");
});

for (const [locale, heading, create, title, message, save] of [
  ["en", "Notifications", "New notification", "Title", "Message", "Save draft"],
  ["zh-CN", "通知", "新建通知", "标题", "消息", "保存草稿"],
] as const) {
  test(`notification controls and long content fit in ${locale}`, async ({ page }, testInfo) => {
    await page.addInitScript(value => localStorage.setItem("relay-hosted-locale", value), locale);
    await page.goto("/admin/notifications");
    const surface = page.locator(".owner-notifications-page:visible");
    await expect(surface.getByRole("heading", { name: heading, exact: true })).toBeVisible();
    await surface.getByRole("button", { name: create, exact: true }).click();
    await surface.getByLabel(title, { exact: true }).fill("A".repeat(120));
    await surface.getByLabel(message, { exact: true }).fill("Message".repeat(100));
    await fits(page);
    await surface.getByRole("button", { name: save, exact: true }).click();
    await expect(surface.getByRole("article")).toHaveCount(1);
    await fits(page);
    await page.screenshot({ path: testInfo.outputPath(`notifications-${locale}.png`), fullPage: true });
    await page.reload();
    await expect(surface.getByRole("article")).toHaveCount(0);
  });
}
