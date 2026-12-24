import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

async function editor(page: Page) {
  await page.goto("/app/keys");
  await page.getByRole("button", { name: "Создать ключ", exact: true }).click();
  const form = page.getByRole("form", { name: "Создать ключ", exact: true });
  await form.getByLabel("Название", { exact: true }).fill("Календарь");
  await form.getByRole("button", { name: "Дополнительно" }).click();
  const input = form.getByLabel("Действует по", { exact: true });
  const trigger = form.getByRole("button", { name: "Открыть календарь: Действует по", exact: true });
  const calendar = page.getByRole("dialog", { name: "Действует по: выбрать дату", exact: true });
  return { form, input, trigger, calendar };
}

test("a leap day can be chosen and cleared before issuing a key", async ({ page }) => {
  const { input, trigger, calendar } = await editor(page);
  await input.fill("28.02.2028");
  await trigger.click();
  await calendar.locator('[data-date="2028-02-29"]').click();
  await expect(calendar).toHaveCount(0);
  await expect(input).toHaveValue("29.02.2028");
  await expect(trigger).toBeFocused();
  await trigger.click();
  await calendar.getByRole("button", { name: "Очистить дату", exact: true }).click();
  await expect(input).toHaveValue("");
});

test("calendar keyboard crosses months and years without submitting the editor", async ({ page }) => {
  const { form, input, trigger, calendar } = await editor(page);
  await input.fill("2028-02-29");
  await input.press("ArrowDown");
  await expect(calendar.locator('[data-date="2028-02-29"]')).toBeFocused();
  for (const [key, date] of [["ArrowRight", "2028-03-01"], ["ArrowLeft", "2028-02-29"], ["PageDown", "2028-03-29"], ["PageUp", "2028-02-29"], ["Shift+PageDown", "2029-02-28"], ["Shift+PageUp", "2028-02-28"], ["Home", "2028-02-28"], ["End", "2028-03-05"]]) {
    await page.keyboard.press(key!);
    await expect(calendar.locator(`[data-date="${date}"]`)).toBeFocused();
  }
  await page.keyboard.press("Enter");
  await expect(input).toHaveValue("05.03.2028");
  await expect(form).toBeVisible();
  await trigger.click();
  await page.keyboard.press("Escape");
  await expect(calendar).toHaveCount(0);
  await expect(form).toBeVisible();
  await expect(trigger).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(form).toHaveCount(0);
});

test("popup dismisses outside and Tab follows form order without a focus trap", async ({ page }) => {
  const { form, input, trigger, calendar } = await editor(page);
  await input.fill("2028-02-29");
  await trigger.click();
  await calendar.getByRole("button", { name: "Выбрать месяц и год: февраль 2028 г.", exact: true }).focus();
  await page.keyboard.press("Shift+Tab");
  await expect(calendar).toHaveCount(0);
  await expect(trigger).toBeFocused();
  await trigger.press("Enter");
  await calendar.getByRole("button", { name: "Сегодня", exact: true }).focus();
  await page.keyboard.press("Tab");
  await expect(calendar).toHaveCount(0);
  await expect(form.getByRole("button", { name: /Модели.*Все доступные/ })).toBeFocused();
  await trigger.click();
  // The popup intentionally overlays earlier fields on phones; click a real outside inset.
  await page.mouse.click(4, page.viewportSize()!.height - 4);
  await expect(calendar).toHaveCount(0);
  await expect(form).toBeVisible();
  await trigger.click();
  await form.getByLabel("Название", { exact: true }).focus();
  await expect(calendar).toHaveCount(0);
  await expect(form.getByLabel("Название", { exact: true })).toBeFocused();
});

test("manual entry rejects impossible dates and clicking adjacent-month days works", async ({ page }) => {
  const { form, input, trigger, calendar } = await editor(page);
  await input.fill("31.02.2028");
  await form.getByRole("button", { name: "Создать ключ", exact: true }).click();
  await expect(form).toBeVisible();
  await expect(input).toHaveAttribute("aria-invalid", "true");
  await expect(form.getByRole("alert")).toHaveText("Введите существующую дату в формате ДД.ММ.ГГГГ.");
  await form.getByRole("button", { name: "Дополнительно" }).click();
  await expect(input).toBeFocused();
  await expect(input).toHaveValue("31.02.2028");
  await input.fill("29022028");
  await trigger.click();
  await expect(form.getByRole("alert")).toHaveCount(0);
  await calendar.locator('[data-date="2028-03-01"]').click();
  await expect(input).toHaveValue("01.03.2028");
});

test("key expiry icon stays centered on hover and while the calendar is open", async ({ page }, testInfo) => {
  const { trigger, calendar } = await editor(page);
  const minSize = testInfo.project.name.startsWith("mobile") ? 44 : 40;
  const checkTrigger = async () => {
    const button = (await trigger.boundingBox())!;
    const icon = (await trigger.locator('svg[data-icon="calendar"]').boundingBox())!;
    expect(Math.abs(button.x + button.width / 2 - (icon.x + icon.width / 2))).toBeLessThan(1);
    expect(Math.abs(button.y + button.height / 2 - (icon.y + icon.height / 2))).toBeLessThan(1);
    expect(Math.min(button.width, button.height)).toBeGreaterThanOrEqual(minSize);
  };
  await trigger.hover();
  await checkTrigger();
  await trigger.click();
  await page.mouse.move(0, 0);
  await expect(calendar).toBeVisible();
  await checkTrigger();
});

test("calendar matches both themes and fits the viewport without clipping or scroll lock", async ({ page }, testInfo) => {
  const { form, input, trigger, calendar } = await editor(page);
  await input.fill("2028-02-29");
  await trigger.click();
  await expect(calendar).toBeVisible();
  await expect(calendar).toHaveCSS("background-color", await form.evaluate(element => getComputedStyle(element.closest("dialog")!).backgroundColor));
  await expect(calendar).toHaveCSS("border-radius", "12px");
  await expect(calendar.locator('[data-selected="true"]')).toHaveCSS("background-color", await form.locator(".primary-button").evaluate(element => getComputedStyle(element).backgroundColor));
  await expect(calendar.getByRole("gridcell", { selected: true })).toHaveCount(1);
  await expect(calendar.getByRole("grid")).toBeVisible();
  await expect(calendar.locator("td").first()).toHaveCSS("border-bottom-width", "0px");
  await expect(calendar.locator("th").first()).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(calendar.locator("tbody button")).toHaveCount(42);
  await expect(trigger.locator('svg[data-icon="calendar"]')).toBeVisible();
  await expect(calendar.getByRole("button", { name: "Удалить", exact: true })).toHaveCount(0);
  expect(await page.evaluate(() => document.body.style.overflow)).not.toBe("hidden");
  const metrics = await calendar.evaluate(element => {
    const rect = element.getBoundingClientRect();
    const controls = Array.from(element.querySelectorAll("button"));
    return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: innerWidth, height: innerHeight,
      overflow: document.documentElement.scrollWidth > innerWidth || element.scrollWidth > element.clientWidth,
      targetMin: Math.min(...controls.map(control => control.getBoundingClientRect().height)),
      hit: element.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + 24)) };
  });
  expect(metrics.left).toBeGreaterThanOrEqual(7);
  expect(metrics.right).toBeLessThanOrEqual(metrics.width - 7);
  expect(metrics.top).toBeGreaterThanOrEqual(7);
  expect(metrics.bottom).toBeLessThanOrEqual(metrics.height - 7);
  expect(metrics.overflow).toBe(false);
  expect(metrics.hit).toBe(true);
  expect(metrics.targetMin).toBeGreaterThanOrEqual(testInfo.project.name.startsWith("mobile") ? 44 : 40);
  await page.screenshot({ path: testInfo.outputPath("expiry-calendar.png") });
  await calendar.getByRole("button", { name: "Следующий месяц", exact: true }).click();
  await expect(calendar.locator(".date-calendar-period > span")).toHaveText("март 2028 г.");
  await calendar.getByRole("button", { name: "Предыдущий месяц", exact: true }).click();
  await expect(calendar.locator(".date-calendar-period > span")).toHaveText("февраль 2028 г.");
  await calendar.getByRole("button", { name: "Сегодня", exact: true }).click();
  await expect(input).toHaveValue(await page.evaluate(() => new Date().toLocaleDateString("ru-RU")));
});

test("short viewports scroll the calendar without losing its footer or date", async ({ page }) => {
  await page.setViewportSize({ width: page.viewportSize()!.width, height: 420 });
  const { input, trigger, calendar } = await editor(page);
  await input.fill("29.02.2028");
  await trigger.click();
  await expect(calendar).toBeVisible();
  const bounds = (await calendar.boundingBox())!;
  expect(bounds.y).toBeGreaterThanOrEqual(7);
  expect(bounds.y + bounds.height).toBeLessThanOrEqual(413);
  const clear = calendar.getByRole("button", { name: "Очистить дату", exact: true });
  await clear.scrollIntoViewIfNeeded();
  await clear.click();
  await expect(calendar).toHaveCount(0);
  await expect(input).toHaveValue("");
  await expect(trigger).toBeFocused();
});

test("calendar keeps keyboard focus and selection in system high contrast", async ({ page }) => {
  await page.emulateMedia({ forcedColors: "active", reducedMotion: "reduce" });
  const { input, calendar } = await editor(page);
  await input.fill("29.02.2028");
  await input.press("ArrowDown");
  const selected = calendar.locator('[data-date="2028-02-29"]');
  await expect(selected).toBeFocused();
  await expect(selected).toHaveCSS("outline-width", "1px");
  await expect(selected).toHaveCSS("outline-style", "solid");
  await expect(selected).toHaveCSS("transition-duration", "0s");
  await expect(calendar.getByRole("gridcell", { selected: true })).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(calendar).toHaveCount(0);
});

test("clickable month heading selects months and years inside the same popup", async ({ page }, testInfo) => {
  const { input, trigger, calendar } = await editor(page);
  await input.fill("01.11.2026");
  await trigger.click();
  const heading = calendar.getByRole("button", { name: "Выбрать месяц и год: ноябрь 2026 г.", exact: true });
  await expect(heading.locator('[data-icon="chevron-down"]')).toBeVisible();
  await heading.click();
  await expect(calendar.getByRole("grid", { name: "Месяцы 2026 года", exact: true })).toBeVisible();
  await expect(calendar.locator("[data-period]")).toHaveCount(12);
  await expect(calendar.getByRole("button", { name: "ноябрь", exact: true })).toBeFocused();
  await page.screenshot({ path: testInfo.outputPath("expiry-month-choice.png") });
  await calendar.getByRole("button", { name: "сентябрь", exact: true }).click();
  await expect(calendar.getByRole("grid", { name: "сентябрь 2026 г.", exact: true })).toBeVisible();
  await expect(input).toHaveValue("01.11.2026");
  await calendar.getByRole("button", { name: "Выбрать месяц и год: сентябрь 2026 г.", exact: true }).click();
  await calendar.getByRole("button", { name: "Выбрать год: 2026", exact: true }).click();
  await expect(calendar.getByRole("button", { name: "2026", exact: true })).toBeFocused();
  await calendar.getByRole("button", { name: "Следующие годы", exact: true }).click();
  await expect(calendar.getByRole("grid", { name: "Годы 2029–2040", exact: true })).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath("expiry-year-choice.png") });
  await calendar.getByRole("button", { name: "2030", exact: true }).click();
  await expect(calendar.getByRole("grid", { name: "Месяцы 2030 года", exact: true })).toBeVisible();
  await calendar.getByRole("button", { name: "февраль", exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(2);
  await expect(calendar).toHaveCount(1);
  await calendar.locator('[data-date="2030-02-15"]').click();
  await expect(input).toHaveValue("15.02.2030");
});

test("period selection keeps arrow navigation and Escape returns one level at a time", async ({ page }) => {
  const { form, input, trigger, calendar } = await editor(page);
  await input.fill("29.02.2028");
  await trigger.click();
  await calendar.getByRole("button", { name: "Выбрать месяц и год: февраль 2028 г.", exact: true }).click();
  for (const [key, month] of [["ArrowRight", "март"], ["ArrowDown", "июнь"], ["Home", "апрель"], ["End", "июнь"]]) {
    await page.keyboard.press(key!);
    await expect(calendar.getByRole("button", { name: month!, exact: true })).toBeFocused();
  }
  await page.keyboard.press("PageDown");
  await expect(calendar.getByRole("grid", { name: "Месяцы 2029 года", exact: true })).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(calendar.getByRole("grid", { name: "июнь 2029 г.", exact: true })).toBeVisible();
  await calendar.getByRole("button", { name: "Выбрать месяц и год: июнь 2029 г.", exact: true }).click();
  await calendar.getByRole("button", { name: "Выбрать год: 2029", exact: true }).click();
  await page.keyboard.press("ArrowRight");
  await expect(calendar.getByRole("button", { name: "2030", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(calendar.getByRole("grid", { name: "Месяцы 2030 года", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(calendar.getByRole("grid", { name: "июнь 2030 г.", exact: true })).toBeVisible();
  await expect(input).toHaveValue("29.02.2028");
  await page.keyboard.press("Escape");
  await expect(calendar).toHaveCount(0);
  await expect(form).toBeVisible();
  await expect(trigger).toBeFocused();
});

test("all calendar views stay inside the editor frame and viewport after resizing", async ({ page }) => {
  const { form, input, trigger, calendar } = await editor(page);
  await input.fill("01.11.2026");
  await trigger.click();
  for (const width of [page.viewportSize()!.width, 320, 1100]) {
    await page.setViewportSize({ width, height: 740 });
    if (!await calendar.count()) await trigger.click();
    for (const view of ["days", "months", "years"]) {
      if (view !== "days") await calendar.locator(".date-calendar-period").click();
      const panelBounds = (await calendar.boundingBox())!;
      const formBounds = (await form.boundingBox())!;
      expect(panelBounds.x).toBeGreaterThanOrEqual(Math.max(8, formBounds.x) - 1);
      expect(panelBounds.x + panelBounds.width).toBeLessThanOrEqual(Math.min(width - 8, formBounds.x + formBounds.width) + 1);
      expect(panelBounds.y).toBeGreaterThanOrEqual(7);
      expect(panelBounds.y + panelBounds.height).toBeLessThanOrEqual(733);
      expect(await calendar.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
      expect(await calendar.locator(".date-calendar-heading").evaluate(element => Array.from(element.querySelectorAll("button")).every(button => button.scrollWidth <= button.clientWidth))).toBe(true);
    }
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
  }
});
