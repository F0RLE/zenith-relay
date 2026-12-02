import { expect, test } from "../bun-playwright";
import { installTauriMock } from "./tauri-mock";

for (const [width, theme] of [[1420, "dark"], [540, "light"]] as const) {
  test(`Desktop page headings share the Overview divider at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 820 });
    await installTauriMock(page, { locale: "en", mode: "local", theme, populated: true });
    await page.goto("/");

    const header = page.locator(".relay-page > .relay-page-header:visible");
    await expect(header.getByRole("heading", { name: "Overview", exact: true })).toBeVisible();
    await expect(header).toHaveCSS("border-bottom-width", "1px");
    const color = await header.evaluate(element => getComputedStyle(element).borderBottomColor);

    for (const title of ["Connections", "Pool", "Access", "Usage", "Recovery", "Settings", "Help"]) {
      await test.step(title, async () => {
        await page.getByRole("button", { name: title, exact: true }).click();
        await expect(header.getByRole("heading", { name: title, exact: true })).toBeVisible();
        await expect(header).toHaveCSS("border-bottom-width", "1px");
        await expect(header).toHaveCSS("border-bottom-style", "solid");
        await expect(header).toHaveCSS("border-bottom-color", color);
      });
    }
  });
}
