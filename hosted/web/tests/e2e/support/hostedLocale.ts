import { expect, type Page } from "@playwright/test";
import { localeDefinition, type Locale } from "@/i18n/registry";

export async function chooseHostedLocale(page: Page, locale: Locale) {
  await page.locator(".language-trigger").click();
  await page.locator(".language-menu").getByRole("option", { name: localeDefinition(locale).label, exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", locale);
}
