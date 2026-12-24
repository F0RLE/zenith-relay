import type { Locator, expect as playwrightExpect } from "@playwright/test";

export async function openConnectionFilters(panel: Locator, expect: typeof playwrightExpect) {
  const toggle = panel.locator(".connection-filter-toggle");
  const filters = panel.locator(".connection-command-filters");
  await expect(toggle).toHaveCount(1);
  if (await panel.evaluate(element => element.clientWidth <= 540)) {
    await expect(filters).toBeHidden();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(panel.getByRole("searchbox")).toBeVisible();
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await filters.locator("button").first().press("Escape");
    await expect(filters).toBeHidden();
    await expect(toggle).toBeFocused();
    await toggle.press("Space");
  } else {
    await expect(toggle).toBeHidden();
  }
  await expect(filters).toBeVisible();
  return toggle;
}

export async function checkPinnedSelection(boxes: Locator, expect: typeof playwrightExpect) {
  const page = boxes.page();
  const pane = page.locator(".relay-content");
  const selection = page.locator("[data-selection-panel]");
  const last = boxes.last();
  await last.evaluate(node => node.scrollIntoView({ block: "center", behavior: "instant" }));
  const scroll = await pane.evaluate(node => node.scrollTop);
  expect(scroll).toBeGreaterThan(0);
  await last.check();
  await expect(selection).toBeVisible();
  expect(await pane.evaluate(node => node.scrollTop)).toBe(scroll);
  await boxes.nth(-2).check();
  await expect(selection.getByRole("status")).toContainText("2");
  const button = selection.locator("button:visible").last();
  await expect(button).toBeInViewport({ ratio: 1 });
  const header = (await page.locator(".relay-workspace-header:visible").boundingBox())!;
  expect((await button.boundingBox())!.y).toBeGreaterThanOrEqual(header.y + header.height - 1);
  expect(await button.evaluate(element => {
    const { x, y, width, height } = element.getBoundingClientRect();
    return element.contains(document.elementFromPoint(x + width / 2, y + height / 2));
  })).toBe(true);
  await boxes.nth(-2).uncheck();
  await last.uncheck();
  await expect(selection).toHaveCount(0);
}

/** A narrow trigger must not force short inventory filter labels into a vertical column. */
export async function checkConnectionFilter(trigger: Locator, list: Locator, expect: typeof playwrightExpect) {
  await expect(list.getByRole("option").first()).toBeVisible();
  const anchor = (await trigger.boundingBox())!;
  const panel = (await list.boundingBox())!;
  expect(panel.width).toBeGreaterThanOrEqual(anchor.width);
  expect(panel.x).toBeGreaterThanOrEqual(8);
  expect(panel.x + panel.width).toBeLessThanOrEqual(list.page().viewportSize()!.width - 7);
  const wrapped = await list.getByRole("option").evaluateAll(options => options.filter(option => {
    const text = document.createRange();
    text.selectNodeContents(option.firstElementChild!);
    return text.getBoundingClientRect().height > parseFloat(getComputedStyle(option).lineHeight) + 1;
  }).map(option => option.textContent));
  expect(wrapped).toEqual([]);
}
