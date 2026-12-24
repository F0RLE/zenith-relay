import type { Locator, expect as playwrightExpect } from "@playwright/test";

export async function checkPickerHealth(dialog: Locator, options: {
  group: string; working: RegExp; all: RegExp; ready: string; other: string; selectShown: string;
}, expect: typeof playwrightExpect) {
  const filters = dialog.getByRole("group", { name: options.group, exact: true });
  const search = dialog.getByRole("searchbox");
  const checkbox = (name: string) => dialog.getByRole("checkbox", { name, exact: true });
  const ready = checkbox(options.ready);
  const other = checkbox(options.other);
  await expect(other).toBeVisible();
  await filters.getByRole("button", { name: options.working }).press("Enter");
  await expect(other).toHaveCount(0);
  await checkbox(options.selectShown).press("Space");
  await expect(ready).toBeChecked();
  await search.fill(options.other);
  await expect(filters).toHaveCount(0);
  await expect(ready).toHaveCount(0);
  await expect(other).not.toBeChecked();
  await search.clear();
  await expect(filters.getByRole("button", { name: options.all })).toHaveAttribute("aria-pressed", "true");
  await expect(ready).toBeChecked();
  await expect(other).not.toBeChecked();
  await expect(search).toBeInViewport();
  await expect(dialog.locator("footer").getByRole("button").last()).toBeInViewport({ ratio: 1 });
  expect(await dialog.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
}

export async function checkPickerSelection(dialog: Locator, options: {
  first: string; second: string; selectShown: string; selected: RegExp;
}, expect: typeof playwrightExpect) {
  const checkbox = (name: string) => dialog.getByRole("checkbox", { name, exact: true });
  const search = dialog.getByRole("searchbox");
  const shown = checkbox(options.selectShown);
  const selected = dialog.getByRole("navigation").getByRole("button", { name: options.selected });
  await checkbox(options.first).check();
  await expect(shown).toHaveJSProperty("indeterminate", true);
  await search.fill(`  ${options.second.toUpperCase()}  `);
  await expect(checkbox(options.first)).toHaveCount(0);
  await expect(shown).not.toBeChecked();
  await shown.check();
  await expect(checkbox(options.second)).toBeChecked();
  await expect(selected.locator("small")).toHaveText("2");
  await search.fill("no-matching-connection");
  await expect(shown).toBeDisabled();
  await search.clear();
  await selected.click();
  await expect(checkbox(options.second)).toBeChecked();
  await expect(checkbox(options.first)).toBeChecked();
  await expect(shown).toBeChecked();
  await shown.uncheck();
  await expect(shown).toBeDisabled();
  await expect(selected.locator("small")).toHaveCount(0);
}
