import { expect, test } from "@playwright/test";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

test("keyboard focus keeps the primary action legible on its accent fill", async ({ page, colorScheme }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/app/keys");
  const create = page.getByRole("button", { name: "Создать ключ", exact: true });
  await expect(create).toBeVisible();
  await page.keyboard.press("Tab");
  await create.focus();
  expect(await create.evaluate(button => button.matches(":focus-visible"))).toBe(true);
  const dark = colorScheme === "dark";
  const ink = dark ? "rgb(16, 32, 24)" : "rgb(255, 254, 250)";
  await expect(create).toHaveCSS("background-color", dark ? "rgb(160, 204, 179)" : "rgb(16, 76, 59)");
  await expect(create).toHaveCSS("color", ink);
  await expect(create).toHaveCSS("outline-color", ink);
  await expect(create).toHaveCSS("outline-style", "solid");
  await expect(create).toHaveCSS("outline-width", "2px");
  await expect(create).toHaveCSS("outline-offset", "-4px");
});

test("usage metrics and chart keyboard tooltips work without focus rings", async ({ page }) => {
  await page.goto("/app/usage");
  const metric = page.locator(".usage-metric[data-relay-tooltip]").first();
  await expect(metric).toBeVisible();
  await page.keyboard.press("Tab");
  await metric.focus();
  await expect(metric).toBeFocused();
  await expect(metric).toHaveCSS("outline-style", "none");
  await page.goto("/app/overview");
  const point = page.locator(".tokens .overview-chart-canvas");
  await expect(point).toBeVisible();
  await page.keyboard.press("Tab");
  await point.focus();
  await expect(point).toBeFocused();
  await expect(point).toHaveCSS("outline-style", "none");
  await expect(point.locator('[data-active="true"]')).toHaveCount(1);
  await expect(page.locator(".tokens").getByRole("tooltip")).toBeVisible();
});

test("Hosted search has no outer focus ring in either workspace or theme", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Explicit workspace, theme and viewport coverage runs once.");
  for (const [path, label] of [["/app/status", "Поиск моделей"], ["/admin/connections", "Поиск подключений"]] as const) {
    for (const theme of ["light", "dark"]) {
      await page.goto(path);
      await page.evaluate(value => localStorage.setItem("relay-hosted-theme", value), theme);
      await page.reload();
      const search = page.getByRole("searchbox", { name: label, exact: true });
      await expect(search).toBeVisible();
      const before = await search.boundingBox();
      await search.click();
      await expect(search).toBeFocused();
      // The shared connection toolbar draws its focus entirely inside the input.
      const toolbar = path === "/admin/connections";
      await expect(search).toHaveCSS("outline-style", toolbar ? "solid" : "none");
      await expect(search).toHaveCSS("box-shadow", "none");
      await page.keyboard.press("Tab");
      await page.keyboard.press("Shift+Tab");
      await expect(search).toBeFocused();
      await expect(search).toHaveCSS("outline-style", toolbar ? "solid" : "none");
      if (toolbar) {
        await expect(search).toHaveCSS("outline-offset", "-2px");
        await expect(search).toHaveCSS("outline-width", "2px");
        await expect(search).toHaveCSS("outline-color", theme === "dark" ? "rgb(128, 180, 154)" : "rgb(21, 100, 77)");
      }
      expect(await search.boundingBox()).toEqual(before);
      await page.screenshot({ path: testInfo.outputPath(`status-no-focus-${path.includes("admin") ? "owner" : "customer"}-${theme}.png`) });
    }
  }
});

test("system high contrast retains accessible keyboard focus", async ({ page }) => {
  await page.emulateMedia({ forcedColors: "active" });
  await page.goto("/app/keys");
  await page.getByRole("button", { name: "Создать ключ", exact: true }).click();
  const name = page.getByRole("textbox", { name: "Название", exact: true });
  await expect(name).toBeFocused();
  await expect(name).toHaveCSS("outline-style", "solid");
  await expect(name).toHaveCSS("outline-width", "1px");
});
