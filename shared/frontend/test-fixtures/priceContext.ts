import type { Locator, expect as playwrightExpect } from "@playwright/test";

/** The group can be browsed without editing a model or opening a price breakdown. */
export async function checkPriceContext(group: Locator, checkRates: (long: boolean) => Promise<void>, expect: typeof playwrightExpect) {
  const buttons = group.getByRole("button");
  await expect(buttons).toHaveCount(2);
  await expect(buttons.first()).toHaveAttribute("aria-pressed", "true");
  await checkRates(false);
  await buttons.last().click();
  await expect(buttons.last()).toHaveAttribute("aria-pressed", "true");
  await checkRates(true);
  await buttons.first().press("Enter");
  await expect(buttons.first()).toHaveAttribute("aria-pressed", "true");
  await checkRates(false);
}
