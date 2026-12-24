import { expect, test } from "@playwright/test";
import type { Locator, Page } from "@playwright/test";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

async function expectConsistentIcons(page: Page) {
  await expect(page.locator("svg.lucide")).toHaveCount(0);
  const glyphs = await page.locator("svg.relay-icon:visible").evaluateAll(elements => elements.map(element => {
    const svg = element as SVGSVGElement, style = getComputedStyle(svg), geometry = svg.getBBox();
    return { name: svg.dataset.icon, width: parseFloat(style.width), height: parseFloat(style.height),
      stroke: style.strokeWidth, fill: style.fill, hidden: svg.getAttribute("aria-hidden"),
      empty: svg.matches(".workspace-empty-copy > .relay-icon"),
      accountRouteChevron: svg.matches(".owner-account-route-trigger > svg[data-icon='chevron-down']"),
      role: svg.getAttribute("role"), label: svg.getAttribute("aria-label"),
      vector: getComputedStyle(svg.firstElementChild!).vectorEffect,
      inside: geometry.width > 0 && geometry.height > 0 && geometry.x >= 0 && geometry.y >= 0 && geometry.x + geometry.width <= 20 && geometry.y + geometry.height <= 20 };
  }));
  expect(glyphs.length).toBeGreaterThan(0);
  for (const glyph of glyphs) {
    expect(glyph.height, glyph.name).toBe(glyph.width);
    if (glyph.empty) expect(glyph.width, glyph.name).toBe(24);
    else if (glyph.accountRouteChevron) expect(glyph.width, glyph.name).toBe(12);
    else expect([14, 16, 18, 20], glyph.name).toContain(glyph.width);
    expect(glyph.stroke, glyph.name).toBe("1.5px");
    expect(glyph.fill, glyph.name).toBe("none");
    if (glyph.label) {
      expect(glyph.role, glyph.name).toBe("img");
      expect(glyph.hidden, glyph.name).not.toBe("true");
    } else expect(glyph.hidden, glyph.name).toBe("true");
    expect(glyph.vector, glyph.name).toBe("non-scaling-stroke");
    expect(glyph.inside, glyph.name).toBe(true);
  }
}

async function expectMark(mark: Locator, variant: "ink" | "mint") {
  await expect(mark).toHaveAttribute("viewBox", "32 30 192 192");
  await expect(mark).toHaveAttribute("aria-hidden", "true");
  await expect(mark).toHaveCSS("stroke", "none");
  await expect(mark.locator(".relay-mark-ink")).toBeVisible({ visible: variant === "ink" });
  await expect(mark.locator(".relay-mark-mint")).toBeVisible({ visible: variant === "mint" });
}

test("landing shares functional glyphs while its mark and woven artwork stay separate", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
  await expectConsistentIcons(page);
  const mark = page.locator(".landing-mark");
  await expect(page.locator(".request-weave-art")).toHaveAttribute("viewBox", "0 -20 1200 360");
  const before = await page.locator(".landing").getAttribute("data-theme");
  await expectMark(mark, before === "dark" ? "mint" : "ink");
  await page.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ }).click();
  await expect(page.locator(".landing")).not.toHaveAttribute("data-theme", before!);
  await expectMark(mark, before === "dark" ? "ink" : "mint");
  await expectConsistentIcons(page);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("the mark stays mint on pine and follows the theme on the Desktop sidebar", async ({ page }) => {
  await page.goto("/admin/overview");
  const mark = page.locator(".hosted-mode .hosted-brand-mark");
  const menu = page.locator(".mobile-menu");
  await expect(mark).toBeAttached();
  if (await menu.isVisible()) await menu.click();
  await expectMark(mark, "mint");

  await page.addInitScript(() => Object.assign(window, { __RELAY_HOSTED_DESKTOP__: {} }));
  await page.reload();
  const desktop = page.locator(".hosted-app[data-desktop-workspace]");
  await expect(desktop).toBeVisible();
  if (await menu.isVisible()) await menu.click();
  await expectMark(mark, await desktop.getAttribute("data-theme") === "dark" ? "mint" : "ink");
});
