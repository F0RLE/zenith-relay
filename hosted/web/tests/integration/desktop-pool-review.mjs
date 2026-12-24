import { expect } from "@playwright/test";
import { join } from "node:path";
import { fixtureExists, readFixture, writeFixture } from "../../../test-support/files.mjs";
import { openDesktopAccess } from "./owner-session.mjs";

export async function checkDesktopPoolReview(page, exchange, source, name, model) {
  const wait = file => expect.poll(() => fixtureExists(exchange, file), { timeout: 15000 }).toBe(true);
  const connections = page.url();
  const panel = await openDesktopAccess(page);
  await panel.getByText("Pool review", { exact: true }).click();
  writeFixture(exchange, "desktop-pool-ready", source);
  const row = page.getByRole("article", { name, exact: true });
  for (const [action, label] of [["include", "Add to pool"], ["exclude", "Remove from pool"]]) {
    await wait(`desktop-pool-${action}`);
    await panel.getByLabel("Pool review code from Desktop").fill(readFixture(exchange, `desktop-pool-${action}`));
    await panel.getByRole("button", { name: "Review pool change", exact: true }).click();
    await expect(panel.getByText(name, { exact: true })).toBeVisible();
    await expect(panel.getByText("Device: Copy fixture")).toBeVisible();
    await expect(panel.getByText(model, { exact: false })).toBeVisible();
    const approve = panel.getByRole("button", { name: label, exact: true });
    await expect(approve).toBeFocused();
    if (action === "include") {
      await page.setViewportSize({ width: 320, height: 760 });
      await approve.scrollIntoViewIfNeeded();
      expect(await panel.evaluate(n => n.scrollWidth <= n.clientWidth && n.getBoundingClientRect().right <= innerWidth)).toBe(true);
      if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
        await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "desktop-pool-review-320.png") });
    }
    await approve.click();
    await expect(panel.getByText("Pool membership updated.")).toBeVisible();
    const configuration = await page.request.get(new URL(`/api/hosted/v1/admin/connections/${source}/configuration`, connections).href);
    expect(configuration.status()).toBe(200);
    expect((await configuration.json()).data.route_editable).toBe(action === "exclude");
    writeFixture(exchange, `desktop-pool-${action}-done`);
    if (action === "include") {
      await panel.getByRole("button", { name: "Clear review" }).click();
      await expect(panel.getByLabel("Pool review code from Desktop")).toBeFocused();
    }
  }
  await page.goto(connections);
  await expect(row).toHaveAttribute("data-in-pool", "false");
}
