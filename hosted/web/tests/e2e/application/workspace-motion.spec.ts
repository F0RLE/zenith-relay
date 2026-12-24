import { test, expect } from "@playwright/test";
import { checkPageArrival } from "@shared/test-fixtures/motion";
import { workspace } from "../support/workspace";

for (const reducedMotion of ["no-preference", "reduce"] as const) {
  test(`workspace handoff and drawer respect motion: ${reducedMotion}`, async ({ page }) => {
    await workspace(page);
    await page.emulateMedia({ reducedMotion });
    await page.goto("/app/overview");
    const reduced = reducedMotion === "reduce";
    if (page.viewportSize()!.width < 640) {
      const menu = page.locator(".mobile-menu");
      await menu.click();
      const drawer = page.locator("#hosted-sidebar");
      await expect(drawer).toHaveCSS("animation-name", reduced ? "none" : "hosted-drawer-in");
      await page.keyboard.press("Escape");
      await expect(drawer).toBeHidden();
      await expect(menu).toBeFocused();
      return;
    }
    await checkPageArrival(page.locator('.relay-sidebar a[href="/app/keys"]'), reduced, expect);
  });
}
