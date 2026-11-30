import type { Locator } from "@playwright/test";

export const keyMenu = (row: Locator) => row.locator('button[aria-haspopup="menu"]');
export const keyGroup = (row: Locator) => row.locator("xpath=parent::tbody");
export async function chooseKeyAction(row: Locator, name: string) {
  await keyMenu(row).click();
  await row.page().getByRole("menuitem", { name, exact: true }).click();
}
