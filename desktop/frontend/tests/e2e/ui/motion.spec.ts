import { checkPageArrival, holdReveal } from "@shared/test-fixtures/motion";
import { expect, test } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";

for (const reducedMotion of ["no-preference", "reduce"] as const) {
  test(`settings navigation, switches and menus: ${reducedMotion}`, async ({ page }) => {
    await installTauriMock(page, { locale: "en", populated: true, theme: "light" });
    await page.emulateMedia({ reducedMotion });
    await page.goto("/");
    const reduced = reducedMotion === "reduce";
    await checkPageArrival(page.getByRole("button", { name: "Settings", exact: true }), reduced, expect);
    await page.emulateMedia({ reducedMotion });
    const toggle = page.locator(".settings-profile-backup-toggle input");
    const checked = await toggle.isChecked();
    await toggle.press("Space");
    await expect(toggle).toBeChecked({ checked: !checked });
    const durations = await toggle.evaluate(input =>
      [getComputedStyle(input), getComputedStyle(input, "::before")]
        .map(style => style.transitionDuration.split(",").map(value => parseFloat(value))));
    for (const times of durations) expect(times.every(time => time === 0)).toBe(reduced);
    const menu = page.locator(".mode-picker-trigger");
    await menu.click();
    await expect(page.locator(".mode-menu")).toHaveCSS("animation-name", reduced ? "none" : "relay-surface-in");
    await page.keyboard.press("Escape");
    await expect(menu).toBeFocused();
  });
}

test("a theme reveal accepts a second choice and skips equivalent palettes", async ({ page }) => {
  await installTauriMock(page, { locale: "en", theme: "light" });
  await holdReveal(page);
  await page.emulateMedia({ reducedMotion: "no-preference", colorScheme: "light" });
  await page.goto("/");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const root = page.locator("html");
  const choose = (value: string) => page.locator(`[data-theme-choice="${value}"]`);
  await choose("system").click();
  await expect(root).toHaveAttribute("data-theme", "system");
  await expect(root).not.toHaveAttribute("data-theme-transition");
  await choose("dark").press("Enter");
  await expect(root).toHaveAttribute("data-theme-transition", "reveal");
  await expect(root).toHaveAttribute("data-theme", "dark");
  await choose("light").click();
  await expect(root).toHaveAttribute("data-theme", "light");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect(root).not.toHaveAttribute("data-theme-transition");
  await choose("dark").click();
  await expect(root).toHaveAttribute("data-theme", "dark");
  await expect(root).not.toHaveAttribute("data-theme-transition");
  await expect(choose("dark")).toBeFocused();
  expect(await page.evaluate(() => localStorage.getItem("relay.theme"))).toBe("dark");
});
