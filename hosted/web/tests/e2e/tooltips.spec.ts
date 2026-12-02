import { expect, test } from "@playwright/test";
import { chooseKeyAction } from "./key-actions";

test.beforeEach(async ({ page }) => {
  await page.goto("/preview.html?page=usage");
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
});

test("Hosted hints wait on hover and use Relay styling instead of browser titles", async ({ page }, testInfo) => {
  const metric = page.locator(".usage-metric").first();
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

test("price, key and interval hints have the same surface and point to their own source", async ({ page }) => {
  const surfaces = [
    ["/app/models", ".price-breakdown-trigger", ".price-breakdown-panel:popover-open"],
    ["/app/keys", ".key-limit-value[data-relay-tooltip]", ".hosted-tooltip:popover-open"],
    ["/app/overview", ".tokens .hosted-chart-canvas", ".hosted-chart-tooltip:popover-open", ".tokens li[data-active='true']"],
    ["/app/status", ".model-status-history", ".model-status-tooltip:popover-open", ".model-status-history [data-active='true']"],
    ["/admin/overview", ".tokens .hosted-chart-canvas", ".hosted-chart-tooltip:popover-open", ".tokens li[data-active='true']"],
  ] as const;
  let reference: string[] | undefined;
  for (const [path, selector, popup, active] of surfaces) {
    await page.goto(path);
    if (path === "/app/keys") {
      await chooseKeyAction(page.getByRole("row", { name: "Editor", exact: true }), "Изменить");
      const form = page.getByRole("form", { name: "Настройки ключа", exact: true });
      await form.getByLabel("Дневной лимит, USD", { exact: true }).fill("10");
      await form.getByRole("button", { name: "Сохранить", exact: true }).click();
    }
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
        const edges = [...summary.querySelectorAll("[data-rate], .price-image-rate")].map(rate => {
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
  await metric.hover();
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  await page.mouse.wheel(0, 200);
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  const theme = page.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ });
  // Finish returning to the header before hovering: an automatic scroll after
  // mouseover correctly cancels the tooltip's pending timer.
  await theme.scrollIntoViewIfNeeded();
  await theme.hover();
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  await theme.click();
  await expect(page.getByRole("tooltip")).toHaveCount(0);
});

test("keyboard focus exposes the hint immediately and Escape dismisses it", async ({ page }) => {
  const metric = page.locator(".usage-metric").first();
  await metric.focus();
  await expect(page.getByRole("tooltip")).toHaveText((await metric.getAttribute("data-relay-tooltip"))!);
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await expect(metric).toBeFocused();
});

test("request hints stay above the native dialog without intercepting Escape", async ({ page }, testInfo) => {
  await page.getByRole("button", { name: "Подробнее: demo_request_0003", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const download = dialog.getByRole("button", { name: "Скачать диагностику запроса", exact: true });
  await download.hover();
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveText("Скачать сведения о запросе");
  await expect(hint).toHaveCSS("opacity", "1");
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
  await page.locator(".relay-sidebar").getByRole("button", { name: "Использование", exact: true }).hover();
  await expect(page.getByRole("tooltip")).toHaveText("Использование");
  await expect(page.getByRole("tooltip")).toHaveCSS("opacity", "1");
  await expect(page.getByRole("tooltip")).toHaveAttribute("data-placement", "right");
});
