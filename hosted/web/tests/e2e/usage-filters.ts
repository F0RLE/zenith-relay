import { expect, type Page } from "@playwright/test";

export const phoneFilters = (page: Page) => page.viewportSize()!.width < 640;

export async function showExtraFilters(page: Page) {
  const more = page.locator(".usage-filter-trigger");
  await expect(more).toBeVisible();
  if (await more.getAttribute("aria-expanded") !== "true") await more.click();
  await expect(page.locator(".usage-extra-filters")).toBeVisible();
}
