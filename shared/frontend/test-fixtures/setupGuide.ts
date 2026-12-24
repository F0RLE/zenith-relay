import type { Locator, expect as playwrightExpect } from "@playwright/test";

export async function checkSetupStep(panel: Locator, step: 1 | 2 | 3, expect: typeof playwrightExpect) {
  await expect(panel).toBeVisible();
  const rows = panel.locator("li");
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(step - 1)).toHaveAttribute("aria-current", "step");
  await expect(panel.locator('li[data-done="true"]')).toHaveCount(step - 1);
  const action = rows.nth(step - 1).locator("button.setup-step, a.setup-step");
  await expect(action).toBeVisible();
  await expect(action).toBeInViewport();
  await panel.page().evaluate(() => document.fonts.ready);
  expect(await panel.locator(".setup-label").evaluateAll(labels => labels.every(label =>
    label.scrollWidth <= label.clientWidth && label.clientHeight <= 18))).toBe(true);
  return action;
}
