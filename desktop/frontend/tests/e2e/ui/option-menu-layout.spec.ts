import { expect, test, type Locator, type Page } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { checkConnectionFilter, openConnectionFilters } from "@shared/test-fixtures/connectionFilter";

async function expectFieldWidth(page: Page, trigger: Locator, fitContent = false) {
  await trigger.click();
  const list = page.locator(".relay-option-list");
  await expect(list).toHaveAttribute("data-positioned", "true");
  const anchor = (await trigger.boundingBox())!;
  const panel = (await list.boundingBox())!;
  if (fitContent) {
    await checkConnectionFilter(trigger, list, expect);
  } else if (await list.getByRole("searchbox").count()) {
    expect(panel.width).toBeGreaterThanOrEqual(anchor.width);
    expect(panel.x).toBeGreaterThanOrEqual(8);
    expect(panel.x + panel.width).toBeLessThanOrEqual(page.viewportSize()!.width - 7);
  } else {
    expect(Math.abs(panel.width - anchor.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(panel.x - anchor.x)).toBeLessThanOrEqual(1);
  }
  expect(panel.y).toBeGreaterThanOrEqual(44);
  expect(panel.y + panel.height).toBeLessThanOrEqual(page.viewportSize()!.height - 8 + 1);
  expect(await list.evaluate((element) => element.scrollWidth <= element.clientWidth + 1
    && [...element.querySelectorAll<HTMLElement>("button, button > span")]
      .every((item) => item.scrollWidth <= item.clientWidth + 1))).toBe(true);
  return list;
}

for (const locale of ["ru", "en"] as const) {
  for (const theme of ["dark", "light"] as const) {
    for (const width of [1160, 390]) {
      test(`usage dropdowns follow their fields with long choices ${locale} ${theme} ${width}`, async ({ page }) => {
        const longModel = `model-${"long-name-".repeat(20)}synthetic`;
        const longMember = `member-${"long-name-".repeat(20)}synthetic`;
        const russian = locale === "ru";
        await page.setViewportSize({ width, height: 900 });
        await installTauriMock(page, {
          locale, theme, populated: true,
          usageFilterHistory: Array.from({ length: 24 }, (_, index) => ({
            wireApi: "responses", transport: "http", errorCategory: "upstream_failure",
            requestedModel: index === 0 ? longModel : `model-${index}`,
            resolvedModel: index === 0 ? longModel : `model-${index}`,
            accountId: index === 0 ? longMember : `member-${index}`, sourceId: null,
          })),
        });
        await page.goto("/");
        await page.getByRole("button", { name: russian ? "Использование" : "Usage", exact: true }).click();
        await page.getByRole("button", { name: russian ? "Другие фильтры" : "More filters", exact: true }).click();
        const controls = page.locator(".usage-range-menu .relay-option-trigger, .usage-scope-controls .relay-option-trigger, .usage-filters .relay-option-trigger");
        await expect(controls).toHaveCount(8);
        for (const trigger of await controls.all()) {
          await expectFieldWidth(page, trigger);
          if ((await trigger.getAttribute("aria-label"))?.startsWith(russian ? "Модель:" : "Model:")) {
            await page.mouse.move(0, 0);
            await page.screenshot({ path: `output/playwright/dropdown-usage-${locale}-${theme}-${width}.png`, animations: "disabled" });
          }
          await page.keyboard.press("Escape");
          await expect(trigger).toBeFocused();
          await expect(page.getByRole("listbox")).toHaveCount(0);
        }
        const model = page.locator(".usage-model-menu .relay-option-trigger");
        const list = await expectFieldWidth(page, model);
        await list.locator(`[data-value="${longModel}"]`).click();
        await expect(model).toHaveAttribute("data-value", longModel);
        await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(1);
        const reopened = await expectFieldWidth(page, model);
        const selected = reopened.locator('[aria-selected="true"]');
        await expect(selected).toBeFocused();
        await selected.press("Home");
        await expect(reopened.getByRole("option").first()).toBeFocused();
        await reopened.getByRole("option").first().press("Enter");
        await expect(model).toHaveAttribute("data-value", "");
        await expect(model).toBeFocused();
        await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(24);
      });
    }
  }
}

for (const locale of ["ru", "en"] as const) {
  for (const width of [1160, 390, 360]) {
    test(`usage period labels stay on one line: ${locale} ${width}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await installTauriMock(page, { locale, theme: locale === "ru" ? "dark" : "light", populated: true });
      await page.goto("/");
      await page.getByRole("button", { name: locale === "ru" ? "Использование" : "Usage", exact: true }).click();
      const trigger = page.locator(".usage-range-menu .relay-option-trigger");
      const periods = ["daily", "weekly", "monthly", "all"];
      const labels = locale === "ru"
        ? ["24 часа", "7 дней", "30 дней", "Всё время"]
        : ["24 hours", "7 days", "30 days", "All time"];
      for (const [index, period] of periods.entries()) {
        const list = await expectFieldWidth(page, trigger);
        await expect(list.getByRole("option")).toHaveText(labels);
        await expect.poll(() => list.locator("button > span").evaluateAll((options) => options.every((option) => {
          const text = document.createRange();
          text.selectNodeContents(option);
          return new Set(Array.from(text.getClientRects(), (rect) => Math.round(rect.top))).size === 1;
        }))).toBe(true);
        if (index === 0) {
          await list.screenshot({ path: test.info().outputPath(`usage-periods-${locale}-${width}.png`) });
        }
        await list.locator(`[data-value="${period}"]`).click();
        await expect(trigger).toHaveAttribute("data-value", period);
        await expect(trigger.locator("span")).toHaveText(labels[index]);
        await expect.poll(() => trigger.locator("span").evaluate((label) => label.scrollWidth <= label.clientWidth + 1)).toBe(true);
      }
    });
  }
}

for (const width of [1160, 390]) {
  test(`shared dropdowns follow compact controls and dialog fields at ${width}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await installTauriMock(page, { locale: "en", populated: true, accountCount: 3 });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await openConnectionFilters(page.locator(".connections-account-controls"), expect);
    for (const trigger of await page.locator(".account-filter-menu .relay-option-trigger").all()) {
      await expectFieldWidth(page, trigger, true);
      await page.keyboard.press("Escape");
      await expect(trigger).toBeFocused();
    }
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    for (const trigger of await page.locator(".source-state-menu .relay-option-trigger, .source-order-menu .relay-option-trigger").all()) {
      await expectFieldWidth(page, trigger, true);
      await page.keyboard.press("Escape");
      await expect(trigger).toBeFocused();
    }
    const source = page.locator(".source-card").first();
    await source.locator(".account-row-menu summary").click();
    await source.getByRole("menuitem", { name: "Edit", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await expectFieldWidth(page, dialog.getByRole("button", { name: /^Proxy:/ }));
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Close", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    for (const trigger of await page.locator(".settings-page .relay-option-trigger").all()) {
      await expectFieldWidth(page, trigger);
      await page.keyboard.press("Escape");
      await expect(trigger).toBeFocused();
    }
  });
}
