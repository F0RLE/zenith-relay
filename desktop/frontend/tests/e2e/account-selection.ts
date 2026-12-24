import type { Locator, Page } from "@playwright/test";

export async function selectAllAccounts(page: Page, locale: "en" | "ru" = "en") {
  const controls = page.locator(".connections-account-controls");
  await controls.getByRole("checkbox", {
    name: locale === "ru" ? "Выбрать все учётные записи" : "Select all accounts",
    exact: true,
  }).check();
  return controls;
}

export async function openAllAccountsExport(page: Page, locale: "en" | "ru" = "en") {
  const controls = await selectAllAccounts(page, locale);
  await controls.getByRole("button", { name: locale === "ru" ? /^Экспортировать выбранные \(/ : /^Export selected \(/ }).click();
  await page.getByRole("menuitem", { name: locale === "ru" ? "Параметры" : "Options", exact: true }).click();
}

export function exportOptions(dialog: Locator, locale: "en" | "ru" = "en") {
  return dialog.locator("summary").filter({ hasText: locale === "ru" ? /^Дополнительно/ : /^Advanced/ });
}

export async function openAccountImport(page: Page, source: "files" | "paste", locale: "en" | "ru" = "en") {
  const ru = locale === "ru";
  await page.getByRole("button", { name: ru ? "Импорт" : "Import", exact: true }).click();
  const name = source === "files" ? (ru ? "Выбрать файлы" : "Choose account files") : (ru ? "Вставить текст" : "Paste text");
  await page.getByRole("menuitem", { name, exact: true }).click();
  return page.getByRole("dialog", { name: ru ? "Импорт аккаунтов" : "Import accounts" });
}
