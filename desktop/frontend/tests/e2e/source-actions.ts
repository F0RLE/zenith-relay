import type { Locator } from "@playwright/test";

export const sourceMenu = (card: Locator) => card.locator(".account-row-menu summary");

export async function editSource(card: Locator, label = "Edit") {
  await sourceMenu(card).click();
  await card.getByRole("menuitem", { name: label, exact: true }).click();
}
