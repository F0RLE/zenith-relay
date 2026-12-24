import { expect, test } from "@playwright/test";
import { checkUsageSummary } from "@shared/test-fixtures/usageSummary";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

test("Hosted key actions align with utilities without crowding", async ({ page }) => {
  await page.goto("/app/keys");
  const create = page.getByRole("button", { name: "Создать ключ", exact: true });
  await expect(create).toBeVisible();
  const action = (await create.boundingBox())!;
  const tools = (await page.locator(".hosted-tools").boundingBox())!;
  const width = page.viewportSize()!.width;
  const heading = page.getByRole("heading", { name: "API-ключи", level: 1 });
  await expect(heading).toHaveCSS("clip-path", "none");
  const title = (await heading.boundingBox())!;
  expect(action.height).toBe(width >= 640 ? 40 : 44);
  for (const control of await page.locator(".hosted-tools > button:visible").all()) {
    const box = (await control.boundingBox())!;
    expect(box.height).toBe(action.height);
    expect(box.y).toBe(tools.y + (width >= 640 ? 0 : 12));
  }
  const toolbar = (await page.locator(".own-keys-heading").boundingBox())!;
  const address = (await page.locator(".key-address").boundingBox())!;
  expect(action.y - tools.y - tools.height).toBeGreaterThanOrEqual(16);
  expect(action.y - title.y - title.height).toBeGreaterThanOrEqual(16);
  expect(action.x + action.width).toBeCloseTo(toolbar.x + toolbar.width, 0);
  expect(address.x).toBeCloseTo(toolbar.x, 0);
  expect(address.x + address.width <= action.x || address.y + address.height <= action.y).toBe(true);
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await create.click();
  await expect(page.getByRole("form", { name: "Создать ключ", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog", { name: "Новый ключ" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(create).toBeFocused();
});

test("customer keys, usage and models center only their titles on phones", async ({ page }) => {
  const mobile = page.viewportSize()!.width < 640;
  for (const path of ["/app/keys", "/app/usage", "/app/models", "/admin/usage"]) {
    await page.goto(path);
    const title = page.locator("#hosted-content").getByRole("heading", { level: 1 });
    await expect(title).toBeVisible();
    if (!mobile || path.startsWith("/admin")) {
      await expect(title).not.toHaveCSS("text-align", "center");
      continue;
    }
    await page.evaluate(() => document.fonts.ready);
    const offset = await title.evaluate(element => {
      const range = document.createRange();
      range.selectNodeContents(element);
      const text = range.getBoundingClientRect();
      const frame = element.closest(".relay-page")!.getBoundingClientRect();
      return (text.left + text.right - frame.left - frame.right) / 2;
    });
    expect(Math.abs(offset), path).toBeLessThan(1);
  }
});

test("sidebar retains pine navigation and cream selection in both themes", async ({ page }) => {
  await page.goto("/app/overview");
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  const app = page.locator(".hosted-app");
  const sidebar = page.locator(".relay-sidebar");
  const selected = sidebar.locator('a[aria-current="page"]');
  for (let pass = 0; pass < 2; pass++) {
    const dark = await app.getAttribute("data-theme") === "dark";
    await expect(sidebar).toHaveCSS("background-color", dark ? "rgb(23, 63, 50)" : "rgb(22, 76, 60)");
    await expect(selected).toHaveCSS("background-color", "rgb(240, 242, 220)");
    await expect(selected).toHaveCSS("color", "rgb(22, 76, 60)");
    if (pass === 0) {
      await page.getByRole("button", { name: dark ? "Светлая тема" : "Тёмная тема", exact: true }).click();
      await expect(app).toHaveAttribute("data-theme", dark ? "light" : "dark");
    }
  }
});

test("chart and usage summaries group data without oversized or detached metrics", async ({ page }) => {
  for (const [path, selector, valueSelector] of [
    ["/app/overview", ".overview-chart.requests:visible", ".overview-chart.requests:visible .overview-chart-summary"],
    ["/app/usage", ".usage-overview:visible", ".usage-overview:visible .usage-metrics strong"],
  ]) {
    await page.goto(path!);
    const summary = page.locator(selector!);
    await expect(summary).toBeVisible();
    await expect(summary).toHaveCSS("border-radius", "12px");
    await page.evaluate(() => document.fonts.ready);
    expect(await page.locator(valueSelector!).evaluateAll(values => values.every(value => {
      const bounds = value.getBoundingClientRect();
      const cell = value.closest(".usage-metric, .overview-chart-header")!;
      return value.scrollWidth <= value.clientWidth
        && bounds.left >= cell.getBoundingClientRect().left
        && bounds.right <= cell.getBoundingClientRect().right;
    }))).toBe(true);
    if (path === "/app/usage") {
      await expect(summary.locator(".usage-metrics strong").last()).toHaveText("$0,004000");
      await checkUsageSummary(summary, expect);
      await expect(summary.locator(".usage-secondary-metrics")).toHaveCSS("border-radius", "0px");
      const bounds = (await summary.boundingBox())!;
      const details = (await summary.locator(".usage-overview-details").boundingBox())!;
      expect(details.y + details.height).toBeLessThanOrEqual(bounds.y + bounds.height);
      if (bounds.width >= 1000) expect(bounds.height).toBeLessThanOrEqual(180);
    }
  }
});
