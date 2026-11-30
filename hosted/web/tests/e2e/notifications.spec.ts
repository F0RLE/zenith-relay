import { expect, test } from "@playwright/test";

test("the opt-in price notice animates the bell and can be marked read", async ({ page }, testInfo) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/app/overview?demoNotice=claude-price-drop");
  const bell = page.locator(".notification-button");
  const icon = bell.locator("svg");
  await expect(bell).toHaveAttribute("data-unread", "false");
  await expect(bell).toHaveAccessibleName("Уведомления: непрочитанных 1");
  await expect(icon).not.toHaveCSS("fill", "none");
  await expect(icon).toHaveCSS("animation-name", "notification-nudge");
  await bell.click();
  const panel = page.getByRole("dialog", { name: "Уведомления", exact: true });
  await expect(panel.getByRole("heading", { name: "Цены на модели Claude снижены на 15%" })).toBeVisible();
  await expect(panel.locator("strong")).toHaveText("входных и выходных токенов");
  await expect(panel.locator(".notice-message")).toHaveCSS("white-space", "pre-wrap");
  const models = panel.getByRole("link", { name: "Модели и тарифы", exact: true });
  await expect(models).toHaveAttribute("href", "/app/models");
  await page.keyboard.press("Tab");
  await expect(models).toBeFocused();
  await panel.screenshot({ path: testInfo.outputPath("notification-formatted-inbox.png") });
  await expect(panel.locator(".notification-count")).toHaveText("1");
  await panel.getByRole("button", { name: "Отметить прочитанным", exact: true }).click();
  await expect(bell).toHaveAccessibleName("Уведомления: нет новых");
  await expect(icon).toHaveCSS("fill", "none");
  await expect(icon).toHaveCSS("animation-name", "none");
  await expect(panel.locator(".notification-count")).toHaveCount(0);
  await page.reload();
  await expect(bell).toHaveAttribute("data-unread", "true");
  await bell.click();
  await models.click();
  await expect(page).toHaveURL(/\/app\/models$/);
});

test("pending settlement stays in the request receipt, not in notifications", async ({ page }) => {
  await page.goto("/app/keys");
  const bell = page.getByRole("button", { name: "Уведомления: нет новых", exact: true });
  await expect(bell).toHaveAttribute("data-unread", "false");
  await expect(bell.locator("svg")).toHaveCSS("fill", "none");
  await expect(bell.locator("svg")).toHaveCSS("animation-name", "none");
  await bell.click();
  const panel = page.getByRole("dialog", { name: "Уведомления", exact: true });
  await expect(panel.getByText("Уведомлений пока нет", { exact: true })).toBeVisible();
  await expect(panel.locator(".notification-count")).toHaveCount(0);
  await expect(panel.locator(".notification-entry")).toHaveCount(0);
  await expect(panel.getByRole("button")).toHaveAccessibleName("Закрыть уведомления");
  await page.goto("/app/usage");
  const request = page.getByRole("button", { name: "Подробнее: demo_request_0002", exact: true });
  await request.click();
  const receipt = page.getByRole("dialog", { name: "Сведения о запросе", exact: true });
  await expect(receipt).toContainText("Ответ завершён, расчёт ожидается");
  await expect(receipt.getByTestId("request-charge-total")).toHaveText("—");
  await page.keyboard.press("Escape");
  await expect(request).toBeFocused();
  await expect(bell).toHaveAttribute("data-unread", "false");
});

test("the empty inbox stays anchored and fits short viewports", async ({ page }, testInfo) => {
  await page.goto("/app/keys");
  const bell = page.getByRole("button", { name: /^Уведомления:/ });
  await bell.click();
  const panel = page.getByRole("dialog", { name: "Уведомления", exact: true });
  await expect(panel).toHaveClass("notification-panel");
  await expect(page.locator("dialog.request-dialog")).toHaveCount(0);
  expect(await page.evaluate(() => document.body.style.overflow)).not.toBe("hidden");
  await expect(bell).toHaveAttribute("aria-expanded", "true");
  await expect(bell).toHaveAttribute("aria-controls", "notifications-panel");
  await expect(panel.getByRole("button", { name: "Закрыть уведомления", exact: true })).toBeFocused();
  expect(await panel.evaluate(element => {
    const bounds = element.getBoundingClientRect();
    return bounds.width <= 384 && bounds.height < 160 && bounds.left >= 12 && bounds.top >= 12
      && bounds.right <= innerWidth - 12 && bounds.bottom <= innerHeight - 12
      && element.scrollWidth <= element.clientWidth;
  })).toBe(true);
  await panel.screenshot({ path: testInfo.outputPath("notification-panel-empty.png") });
  await panel.getByRole("button", { name: "Закрыть уведомления", exact: true }).click();
  await expect(panel).toHaveCount(0);
  await expect(bell).toBeFocused();
  await bell.click();
  await bell.click();
  await expect(panel).toHaveCount(0);
  await bell.click();
  await page.setViewportSize({ width: page.viewportSize()!.width, height: 180 });
  await expect.poll(() => panel.evaluate(element => {
    const bounds = element.getBoundingClientRect();
    return bounds.top >= 12 && bounds.bottom <= innerHeight - 12;
  })).toBe(true);
  await expect(panel.getByRole("button", { name: "Закрыть уведомления", exact: true })).toBeInViewport();
  await panel.getByRole("button", { name: "Закрыть уведомления", exact: true }).click();
  await expect(panel).toHaveCount(0);
});

test("outside clicks and Escape dismiss notifications without stealing focus", async ({ page }) => {
  await page.goto("/app/usage");
  const mobile = page.viewportSize()!.width < 640;
  if (mobile) await page.getByRole("button", { name: "Дополнительные фильтры", exact: true }).click();
  const bell = page.getByRole("button", { name: /^Уведомления:/ });
  const panel = page.getByRole("dialog", { name: "Уведомления", exact: true });
  await bell.click();
  await expect(panel.getByRole("button", { name: "Закрыть уведомления", exact: true })).toBeFocused();
  // Click an exposed control, not the right-hand filter covered by the popover.
  const keyFilter = mobile
    ? page.getByRole("searchbox", { name: "ID запроса или клиент", exact: true })
    : page.getByRole("combobox", { name: "Период, UTC", exact: true });
  await keyFilter.click();
  await expect(panel).toHaveCount(0);
  if (!mobile) await expect(keyFilter).toHaveAttribute("aria-expanded", "true");
  await expect(keyFilter).toBeFocused();
  await page.keyboard.press("Escape");
  await bell.click();
  await expect(panel).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await expect(bell).toBeFocused();
});
