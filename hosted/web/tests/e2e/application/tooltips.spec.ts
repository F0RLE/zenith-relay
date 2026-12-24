import { expect, test } from "@playwright/test";
import { checkMetricWheelDismissal } from "@shared/test-fixtures/usageSummary";
import { checkKeyboardHintScroll } from "@shared/test-fixtures/tooltip";
import { keyName, receipt } from "../support/usage";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

test.beforeEach(async ({ page }) => {
  await page.goto("/app/usage");
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
});

test("Hosted hints wait on hover and use Relay styling instead of browser titles", async ({ page }, testInfo) => {
  const metric = page.locator(".usage-metric[data-relay-tooltip]").first();
  const text = await metric.getAttribute("data-relay-tooltip");
  await expect(metric).not.toHaveAttribute("title");
  await metric.hover();
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveText(text!);
  await expect(hint).toHaveCSS("opacity", "1");
  await expect(hint).toHaveClass(/relay-tooltip/);
  await expect(hint).toHaveCSS("pointer-events", "none");
  await expect(metric).toHaveAttribute("aria-describedby", (await hint.getAttribute("id"))!);
  await page.screenshot({ path: testInfo.outputPath("hosted-tooltip.png") });
  await page.mouse.move(0, 0);
  await expect(hint).toHaveCount(0);
  await expect(metric).not.toHaveAttribute("aria-describedby");
});

test("price and interval hints have the same surface and point to their own source", async ({ page }) => {
  const surfaces = [
    ["/app/models", ".price-breakdown-trigger", ".price-breakdown-panel:popover-open"],
    ["/app/overview", ".tokens .overview-chart-canvas", ".hosted-chart-tooltip:popover-open", ".tokens li[data-active='true']"],
    ["/app/status", ".model-status-history", ".model-status-tooltip:popover-open", ".model-status-history [data-active='true']"],
    ["/admin/overview", ".tokens .overview-chart-canvas", ".hosted-chart-tooltip:popover-open", ".tokens li[data-active='true']"],
  ] as const;
  let reference: string[] | undefined;
  for (const [path, selector, popup, active] of surfaces) {
    await page.goto(path);
    const trigger = page.locator(selector).first();
    await expect(trigger).toBeVisible();
    await trigger.scrollIntoViewIfNeeded();
    await page.evaluate(() => document.fonts.ready);
    await trigger.hover(active ? { position: { x: 4, y: 20 } } : {});
    const tooltip = page.locator(popup);
    await expect(tooltip).toHaveCSS("opacity", "1");
    await expect(page.locator(".hosted-app [title]:visible")).toHaveCount(0);

    const box = path === "/app/models"
      ? await trigger.locator(".price-breakdown-summary").evaluate(summary => {
        const range = document.createRange();
        const edges = [...summary.querySelectorAll("[data-rate]")].map(rate => {
          range.selectNodeContents(rate);
          return range.getBoundingClientRect();
        });
        const x = Math.min(...edges.map(rect => rect.left)), y = Math.min(...edges.map(rect => rect.top));
        return { x, y, width: Math.max(...edges.map(rect => rect.right)) - x, height: Math.max(...edges.map(rect => rect.bottom)) - y };
      })
      : (await (active ? page.locator(active) : trigger).boundingBox())!;
    const pointer = await tooltip.evaluate(node => {
      const rect = node.getBoundingClientRect();
      const style = getComputedStyle(node), arrow = getComputedStyle(node, "::before");
      const side = node.dataset["placement"];
      const vertical = side === "top" || side === "bottom";
      const start = vertical ? rect.left : rect.top;
      return {
        side, vertical, start, size: vertical ? rect.width : rect.height, arrow: arrow.content,
        axis: start + parseFloat(vertical ? arrow.left : arrow.top),
        fits: rect.left >= 7 && rect.right <= innerWidth - 7 && rect.top >= 7 && rect.bottom <= innerHeight - 7,
        style: [style.backgroundColor, style.color, style.borderRadius, style.borderTopWidth, style.fontSize, style.lineHeight, arrow.width],
      };
    });
    expect(pointer.side).toMatch(/^(top|bottom|left|right)$/);
    expect(pointer.arrow).toBe('""');
    expect(pointer.fits).toBe(true);
    const center = pointer.vertical ? box.x + box.width / 2 : box.y + box.height / 2;
    const inset = Math.min(12, pointer.size / 2);
    const aligned = Math.max(pointer.start + inset, Math.min(center, pointer.start + pointer.size - inset));
    expect(Math.abs(pointer.axis - aligned), path).toBeLessThan(2);
    reference ??= pointer.style;
    expect(pointer.style).toEqual(reference);
    await page.keyboard.press("Escape");
    await expect(tooltip).toHaveCount(0);
  }
});

test("brief hover, scrolling and clicks do not leave stale hints", async ({ page }) => {
  await page.setViewportSize({ width: page.viewportSize()!.width, height: 600 });
  const metric = page.locator(".usage-metric").first();
  await metric.hover();
  await page.mouse.move(0, 0);
  // Longer than the hover delay: leaving a trigger must cancel its timer.
  await page.waitForTimeout(700);
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await checkMetricWheelDismissal(metric, expect);
  const theme = page.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ });
  // Finish returning to the header before hovering: an automatic scroll after
  // mouseover correctly cancels the tooltip's pending timer.
  await theme.scrollIntoViewIfNeeded();
  await theme.hover();
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  await theme.click();
  await expect(page.getByRole("tooltip")).toHaveCount(0);
});

test("keyboard hints survive focus scrolling and dismiss when scrolled out of view", async ({ page }) => {
  await checkKeyboardHintScroll(page.locator(".hosted-app"), expect);
});

test("keyboard focus exposes the hint immediately and Escape dismisses it", async ({ page }) => {
  const metric = page.locator(".usage-metric").first();
  await metric.hover();
  await metric.focus();
  await expect(page.getByRole("tooltip")).toHaveText((await metric.getAttribute("data-relay-tooltip"))!);
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  // A layout change can move the hovered element away from the pointer.
  await page.mouse.move(0, 0);
  await expect(metric).toBeFocused();
  await expect(page.getByRole("tooltip")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await expect(metric).toBeFocused();
});

test("request hints stay above the native dialog without intercepting Escape", async ({ page }, testInfo) => {
  await page.getByRole("button", { name: `Подробнее: ${receipt.request_id}`, exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByText(keyName, { exact: true }).hover();
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveText("rlk_a19e516a9a68");
  await expect(hint).toHaveCSS("opacity", "1");
  await expect(hint).not.toHaveCSS("box-shadow", "none");
  await expect(dialog).toHaveCSS("box-shadow", "none");
  expect(await hint.evaluate(element => element.matches(":popover-open"))).toBe(true);
  const bounds = await hint.boundingBox();
  expect(bounds!.x).toBeGreaterThanOrEqual(8);
  expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(testInfo.project.use.viewport!.width - 8);
  await expect(dialog.locator("[title]")).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath("request-tooltip.png") });
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(hint).toHaveCount(0);
});

test("collapsed navigation keeps its custom label hints", async ({ page }, testInfo) => {
  test.skip(testInfo.project.use.viewport!.width < 640, "Mobile navigation has visible labels.");
  await expect(page.locator(".relay-sidebar")).toBeVisible();
  const collapse = page.getByRole("button", { name: "Свернуть меню", exact: true });
  if (await collapse.isVisible()) await collapse.click();
  await expect(page.locator(".relay-sidebar")).toHaveCSS("width", "56px");
  await page.mouse.move(0, 0);
  await page.locator(".relay-sidebar").getByRole("link", { name: "Использование", exact: true }).hover();
  await expect(page.getByRole("tooltip")).toHaveText("Использование");
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  await expect(page.getByRole("tooltip")).toHaveAttribute("data-placement", "right");
});
