import { expect, test } from "@playwright/test";
import { customerPages, ownerPages } from "../../src/features/app/routes";

for (const [area, pages] of [["app", customerPages], ["admin", ownerPages]] as const) {
  test(`Hosted /${area} keeps a divider below every page heading`, async ({ page }) => {
    for (const { id } of pages) {
      await test.step(id, async () => {
        await page.goto(`/${area}/${id}`);
        const header = page.getByRole("main").locator("header:is(.page-heading, .relay-page-header):visible");
        await expect(header).toHaveCount(1);
        await expect(header.getByRole("heading", { level: 1 })).toBeVisible();
        await expect(header).toHaveCSS("border-block-end-width", "1px");
        await expect(header).toHaveCSS("border-block-end-style", "solid");
      });
    }
  });
}
