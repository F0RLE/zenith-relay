import { expect, type Locator, type Page } from "@playwright/test";

export const catalog = (page: Page) => page.locator(".customer-models-page:visible");
export const modelRow = (page: Page, id: string) => catalog(page).locator(`.price-row[data-model-id="${id}"]`);
export const activeDetails = (page: Page) => page.locator(".price-breakdown-panel:popover-open");
export const activeFormats = (page: Page) => page.locator(".price-model-hint-panel:popover-open");

export const pricedModels = Array.from({ length: 13 }, (_, i) => ({
  model: `fixture-${i + 1}`, publisher: i === 1 ? "anthropic" : i === 12 ? null : "openai",
  revision: "1", rates: { input: "0.030000000000", output: "0.150000000000" },
}));

export async function checkPricePages(page: Page, section: Locator) {
  const { width, height } = page.viewportSize()!;
  const limit = width <= 700 || height <= 900 ? 4 : 10;
  const ordered = pricedModels.filter(item => item.publisher === "openai").map(item => item.model);
  const pages = Math.ceil(ordered.length / limit);
  const company = section.getByRole("combobox", { name: "Компания моделей" });
  const previous = section.getByRole("button", { name: "Предыдущие модели" });
  const next = section.getByRole("button", { name: "Следующие модели" });
  const ids = () => section.locator(".price-row").evaluateAll(rows => rows.map(row => row.getAttribute("data-model-id")));
  await expect(company).toHaveText("OpenAI");
  await expect(previous).toBeDisabled();
  for (let index = 0; index < pages; index++) {
    if (index) await next.click();
    await expect(section.locator(".price-pager")).toHaveText(`${index + 1} / ${pages}`);
    expect(await ids()).toEqual(ordered.slice(index * limit, (index + 1) * limit));
  }
  await expect(next).toBeDisabled();
  await previous.click();
  expect(await ids()).toEqual(ordered.slice((pages - 2) * limit, (pages - 1) * limit));
  await next.click();
  await company.press("Enter");
  await expect(page.getByRole("listbox", { name: "Компания моделей" }).getByRole("option"))
    .toHaveText(["OpenAI", "Anthropic", "Другие"]);
  await page.getByRole("option", { name: "Anthropic", exact: true }).click();
  expect(await ids()).toEqual(["fixture-2"]);
  await company.press("Enter");
  await page.getByRole("option", { name: "OpenAI", exact: true }).click();
  await expect(previous).toBeDisabled();
  expect(await ids()).toEqual(ordered.slice(0, limit));
  await next.click();
  await company.click();
  await page.getByRole("option", { name: "Другие", exact: true }).click();
  await expect(section.locator(".price-pager")).toHaveCount(0);
  expect(await ids()).toEqual(["fixture-13"]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
}

export async function fits(page: Page) {
  await page.evaluate(() => document.fonts.ready);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(await page.locator(".relay-content").evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  const metrics = await catalog(page).locator(".pricing-controls, .model-company-trigger, .price-table, .price-row, .price-row > *, .price-pair, .price-pager, .price-breakdown-trigger, .price-breakdown-panel:popover-open .hosted-tooltip-content, .copy-control, .copy-control input").evaluateAll(nodes =>
    nodes.filter(node => node.getClientRects().length && getComputedStyle(node).position !== "absolute")
      .map(node => ({ className: node.className, width: node.clientWidth, scroll: node.scrollWidth })));
  for (const { className, width, scroll } of metrics)
    expect(scroll, `${className} overflows its ${width}px width`).toBeLessThanOrEqual(width + 1);
  if (await activeDetails(page).count()) {
    expect(await activeDetails(page).evaluate(node => {
      const box = node.getBoundingClientRect();
      // Leave room for the Relay tooltip pointer.
      return box.left >= 6 && box.right <= innerWidth - 6 && box.top >= 6 && box.bottom <= innerHeight - 6;
    })).toBe(true);
  }
}
