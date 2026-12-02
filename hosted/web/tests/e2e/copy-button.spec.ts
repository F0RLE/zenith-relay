import { expect, test } from "@playwright/test";

test("copy without an existing input offers a selectable field when the clipboard is blocked", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "clipboard", { value: { writeText: () => Promise.reject(new Error("blocked")) }, configurable: true });
  });
  await page.goto("/app/profile#security");
  await page.getByRole("button", { name: "Настроить 2FA", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Добавьте аккаунт в приложение", exact: true });
  await dialog.getByRole("button", { name: "Ключ", exact: true }).click();
  const setupKey = await dialog.locator("code").innerText();
  await dialog.getByRole("button", { name: "Скопировать ключ настройки", exact: true }).click();
  const manual = dialog.getByRole("textbox", { name: "Скопировать ключ настройки", exact: true });
  await expect(manual).toHaveValue(setupKey);
  await expect(dialog.getByRole("status")).toHaveText("Копирование недоступно. Выделите текст вручную.");
  await expect(manual).toHaveCSS("border-top-color", await page.locator(".profile-security-panel").evaluate(el => getComputedStyle(el).borderTopColor));
  await manual.focus();
  expect(await manual.evaluate((field: HTMLTextAreaElement) =>
    field.readOnly && field.selectionStart === 0 && field.selectionEnd === field.value.length)).toBe(true);
});
