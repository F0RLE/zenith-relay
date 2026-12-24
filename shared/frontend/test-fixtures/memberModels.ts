import type { Locator, expect as playwrightExpect } from "@playwright/test";

export async function uncheckMatchingModel(dialog: Locator, search: Locator, model: string, noResults: string,
  expect: typeof playwrightExpect) {
  await search.fill("no-such-model");
  await expect(dialog.getByRole("status")).toHaveText(noResults);
  await expect(dialog.getByRole("switch")).toHaveCount(0);
  await search.fill(model.toUpperCase());
  const toggle = dialog.getByRole("switch");
  await expect(toggle).toHaveCount(1);
  await expect(toggle).toBeChecked();
  await toggle.uncheck();
  await expect(toggle).not.toBeChecked();
}

export async function checkHiddenModels(dialog: Locator, search: Locator, total: number, expect: typeof playwrightExpect) {
  await search.clear();
  await expect(dialog.getByRole("switch", { checked: true })).toHaveCount(total - 1);
  await expect(dialog.getByRole("switch", { checked: false })).toHaveCount(1);
}
