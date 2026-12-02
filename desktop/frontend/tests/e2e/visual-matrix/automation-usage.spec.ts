import { expect, test } from "../../bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { viewports, expectTopLevelEmptyCentered } from "./fixtures";
for (const [theme, width, height] of [["dark", 1440, 900], ["light", 840, 560]] as const) {
  test(`automation rules fit their workspace (${theme}, ${width})`, async ({ page }) => {
    const unconfirmed = theme === "dark";
    await installTauriMock(page, { locale: "ru", mode: "local", theme, populated: true, wakeOutcome: unconfirmed ? "unconfirmed" : "confirmed" });
    await page.setViewportSize({ width, height });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("tab", { name: "Автоматизация" }).click();
    const table = page.getByRole("table", { name: "Автоматизация" });
    const countdown = table.getByRole("row").filter({ hasText: "Запустить отсчёт квоты" });
    const icon = countdown.locator(".automation-rule-icon");
    await expect(icon).toHaveAttribute("data-status", unconfirmed ? "warning" : "ready");
    await expect(countdown.locator("time")).toBeVisible();
    await expect(countdown.locator(".automation-time-cell")).toHaveText(/^\d.+\d$/);
    await expect(table.getByText("Подтверждено", { exact: true })).toHaveCount(0);
    await page.getByRole("button", { name: "Добавить автоматизацию" }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByText("Сбросить недельную квоту", { exact: true }).click();
    await dialog.getByRole("button", { name: "Сохранить", exact: true }).click();
    const weekly = table.getByRole("row").filter({ hasText: "Сбросить недельную квоту" });
    await expect(weekly).toBeVisible();
    await expect(weekly.locator(".automation-time-cell")).toHaveText("—");
    expect(await table.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await page.screenshot({ path: `output/playwright/automation-rules-ru-${theme}-${width}x${height}.png` });
    await icon.hover();
    const hint = page.getByRole("tooltip");
    const outcome = unconfirmed ? "Запрос выполнен, но запуск отсчёта не подтверждён" : "Отсчёт запущен";
    await expect(hint).toHaveText(`${outcome}. Модель: gpt-5.4-mini`);
    await expect(hint).toHaveCSS("opacity", "1");
    await page.screenshot({ path: `output/playwright/automation-rule-hint-ru-${theme}-${width}x${height}.png` });
    await countdown.locator("strong").hover();
    await expect(hint).toContainText("После восстановления основной квоты");
    await expect(hint).not.toContainText("gpt-5.4-mini");
    await countdown.locator("time").hover();
    await expect(hint).toHaveText(`${outcome}. Модель: gpt-5.4-mini`);
    await countdown.getByRole("checkbox").uncheck();
    await expect(icon).toHaveAttribute("data-status", "disabled");
  });
}

for (const theme of ["dark", "light"] as const) {
for (const width of [840, 420]) {
test(`weekly quota reset confirmation stays concise (${theme}, ${width})`, async ({ page }) => {
  await installTauriMock(page, { locale: "ru", mode: "local", theme, populated: true, resetCreditsAvailable: 1 });
  await page.setViewportSize({ width, height: 560 });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const now = new Date("2026-11-20T12:00:00Z");
  await page.clock.install({ time: now });
  await page.clock.pauseAt(new Date(now.getTime() + 1_000));
  await page.getByRole("button", { name: "Доступен сброс: 1 · Сбросить недельную квоту", exact: true }).click();

  const dialog = page.getByRole("dialog", { name: "Вы хотите сбросить недельную квоту?" });
  await expect(dialog.getByRole("heading", { name: "Вы хотите сбросить недельную квоту?", exact: true })).toBeVisible();
  await expect(dialog.getByRole("button")).toHaveCount(2);
  await expect(dialog.locator(".relay-dialog-body")).toBeHidden();
  await expect(dialog.getByRole("button", { name: "Нет", exact: true })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Да (3)", exact: true })).toBeDisabled();
  expect(await dialog.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 36 && rect.bottom <= innerHeight
      && rect.width <= 380 && rect.height <= 180
      && element.scrollWidth <= element.clientWidth;
  })).toBe(true);
  const before = await dialog.boundingBox();
  await page.screenshot({ path: `output/playwright/reset-confirm-countdown-ru-${theme}-${width}x560.png`, animations: "disabled" });
  await page.clock.runFor(3_000);
  await expect(dialog.getByRole("button", { name: "Да", exact: true })).toBeEnabled();
  expect(await dialog.boundingBox()).toEqual(before);
  await page.screenshot({ path: `output/playwright/reset-confirm-ready-ru-${theme}-${width}x560.png`, animations: "disabled" });
});
}
}

for (const theme of ["dark", "light"] as const) {
test(`automation editor fits the compact window without hidden controls (${theme})`, async ({ page }) => {
  await installTauriMock(page, { locale: "ru", mode: "local", theme, populated: true, accountCount: 3 });
  await page.setViewportSize({ width: 840, height: 560 });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("tab", { name: "Автоматизация" }).click();
  await page.getByRole("button", { name: "Добавить автоматизацию" }).click();

  const dialog = page.getByRole("dialog", { name: "Добавить автоматизацию" });
  const expectFits = async () => {
    const geometry = await dialog.evaluate((element) => {
      const { left, right, top, bottom } = element.getBoundingClientRect();
      const body = element.querySelector(".relay-dialog-body")!;
      const footer = element.querySelector("footer")!.getBoundingClientRect();
      return {
        outsideWindow: left < 0 || right > innerWidth || top < 36 || bottom > innerHeight,
        horizontalOverflow: element.scrollWidth - element.clientWidth,
        bodyOverflow: body.scrollHeight - body.clientHeight,
        footerObscured: footer.top < body.getBoundingClientRect().bottom || footer.bottom > innerHeight,
      };
    });
    expect(geometry).toEqual({ outsideWindow: false, horizontalOverflow: 0, bodyOverflow: 0, footerObscured: false });
  };
  const countdownHint = "После восстановления основной квоты Relay отправит короткий запрос.";
  await expect(dialog.getByText(countdownHint, { exact: true })).toHaveCount(0);
  await expect(dialog.getByText("Цель", { exact: true })).toHaveCount(0);
  await expect(dialog.getByText("Выполнение", { exact: true })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Модель: Лёгкая модель из пула" })).toBeVisible();
  await dialog.getByRole("button", { name: /^Модель:/ }).click();
  await expect(page.locator('[role="option"][data-value="gpt-5.4"]')).toBeVisible();
  await expect(page.locator('[role="option"][data-value="gpt-5.4-mini"]')).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog.getByRole("button", { name: "Автоматически" })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Вручную" })).toHaveCount(0);
  await expectFits();
  await page.screenshot({ path: `output/playwright/automation-dialog-ru-${theme}-840x560.png` });
  await dialog.getByText("Запустить отсчёт квоты", { exact: true }).hover();
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveText(countdownHint);
  await expect(hint).toHaveAttribute("data-instant", "false");
  await expect(hint).toHaveCSS("opacity", "1");
  await dialog.getByText("Сбросить недельную квоту", { exact: true }).hover();
  await expect(hint).toContainText("сохранённый сброс");
  await expect(hint).toHaveCSS("opacity", "1");
  await expect(dialog.getByRole("radio", { name: "Запустить отсчёт квоты", exact: true })).toBeChecked();
  await expectFits();
  await page.screenshot({ path: `output/playwright/automation-action-hint-ru-${theme}-840x560.png` });

  await dialog.getByRole("button", { name: /^Аккаунты:/ }).click();
  await page.locator('[role="option"][data-value="account_ids"]').click();
  await expectFits();
  await dialog.getByLabel("Personal Plus").check();
  await dialog.getByLabel("Backup account").check();
  await dialog.getByRole("button", { name: /^Модель:/ }).click();
  await expect(page.getByRole("option", { name: "gpt-5.4", exact: true })).toHaveCount(0);
  await page.getByRole("option", { name: "gpt-5.4-mini", exact: true }).click();
  await expectFits();
  await page.screenshot({ path: `output/playwright/automation-dialog-selected-ru-${theme}-840x560.png` });

  await dialog.getByText("Сбросить недельную квоту", { exact: true }).click();
  await dialog.getByRole("button", { name: /^Когда сбрасывать:/ }).click();
  await page.locator('[role="option"][data-value="threshold"]').click();
  await expect(dialog.getByRole("spinbutton")).toBeVisible();
  await expectFits();
  await page.screenshot({ path: `output/playwright/automation-dialog-weekly-ru-${theme}-840x560.png` });
});
}

test("ru compact disclosure labels stay readable", async ({ page }) => {
  await installTauriMock(page, { locale: "ru", mode: "local", theme: "dark", populated: true });
  await page.setViewportSize({ width: 840, height: 560 });
  await page.goto("/");

  await page.locator(".mode-picker > button").click();
  const modeMenu = page.getByRole("menu");
  await expect(modeMenu.getByRole("menuitemradio")).toHaveCount(2);
  expect(await modeMenu.locator("span").evaluateAll((items) => items.every((item) => item.scrollWidth <= item.clientWidth))).toBe(true);
  await page.screenshot({ path: "output/playwright/shell-mode-menu-ru-840x560.png" });
  await page.keyboard.press("Escape");

  await page.locator(".relay-sidebar nav button").nth(1).click();
  await page.getByRole("tab", { name: "Источники API" }).click();
  await page.locator(".source-card .account-row-menu summary").click();
  let menu = page.getByRole("menu");
  expect(await menu.locator("span").evaluateAll((items) => items.every((item) => item.scrollWidth <= item.clientWidth))).toBe(true);
  await page.screenshot({ path: "output/playwright/source-actions-ru-840x560.png" });
  await page.keyboard.press("Escape");

  await page.locator(".relay-sidebar nav button").nth(2).click();
  await page.getByRole("button", { name: "Правила участника пула: Personal Plus", exact: true }).click();
  let dialog = page.getByRole("dialog", { name: /Правила участника пула/ });
  await expect(dialog).toBeVisible();
  await expect(dialog).not.toContainText("Приоритет при равенстве");
  await expect(dialog).not.toContainText("Доля трафика");
  await expect(dialog.getByRole("tab", { name: "Модели", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(dialog.locator("[data-member-model-id]")).toHaveCount(2);
  expect(await dialog.locator("[data-member-model-id]").evaluateAll((rows) => rows.every((row) => row.scrollWidth <= row.clientWidth))).toBe(true);
  await page.screenshot({ path: "output/playwright/pool-member-dialog-ru-840x560.png" });
  await dialog.getByRole("button", { name: "Закрыть" }).first().click();

  await page.getByRole("button", { name: "Использование", exact: true }).click();
  await page.getByRole("button", { name: "Сведения о запросе: req_synthetic_local" }).click();
  dialog = page.getByRole("dialog", { name: "Сведения о запросе" });
  await expect(dialog.locator(".request-details-parameters")).toHaveCount(0);
  await dialog.locator(".request-technical-details > summary").click();
  await expect(dialog.locator(".request-details-parameters")).toContainText("РазмышлениеМаксимальное→Низкое");
  await expect(dialog).toContainText("req_synthetic_local");
  await expect(dialog.locator(".request-route-section")).toHaveCount(0);
  await expect(dialog.locator(".request-context-section")).toHaveCount(0);
  await expect(dialog).not.toContainText("Квота при выборе");
  expect(await dialog.locator(".request-details-list > div").evaluateAll((items) => items.every((item) => item.scrollWidth <= item.clientWidth))).toBe(true);
  expect(await dialog.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 36 && rect.bottom <= innerHeight;
  })).toBe(true);
  await page.screenshot({ path: "output/playwright/request-details-dialog-ru-840x560.png" });
  await dialog.getByRole("button", { name: "Закрыть" }).first().click();
});

for (const scenario of [
  { locale: "en" as const, theme: "light" as const, width: 1160, label: "First output / response", file: "usage-timing-en-light-1160x760.png" },
  { locale: "ru" as const, theme: "dark" as const, width: 840, label: "Первый вывод / ответ", file: "usage-timing-ru-dark-840x560.png" },
]) {
  test(`usage timing unknown first ${scenario.locale} ${scenario.theme} ${scenario.width}`, async ({ page }) => {
    await installTauriMock(page, {
      locale: scenario.locale, mode: "local", theme: scenario.theme, populated: true,
      accountOAuthClientKind: "excel_bps",
      usageTiming: { latencyMs: 20_900, ttftMs: null, generationMs: null },
    });
    await page.setViewportSize({ width: scenario.width, height: scenario.width === 840 ? 560 : 760 });
    await page.goto("/");
    await page.getByRole("button", { name: scenario.locale === "ru" ? "Использование" : "Usage", exact: true }).click();
    await expect(page.getByRole("columnheader", { name: scenario.label })).toBeVisible();
    const timing = page.locator('.usage-request-table tbody td[data-column="timing"]');
    await expect(timing).toHaveText(scenario.locale === "ru" ? "— / 20,9 с" : "— / 20.9 s");
    expect(await timing.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await timing.scrollIntoViewIfNeeded();
    await page.screenshot({ path: `output/playwright/unknown-first-${scenario.file}` });
  });

  test(`usage timing ${scenario.locale} ${scenario.theme} ${scenario.width}`, async ({ page }) => {
    await installTauriMock(page, {
      locale: scenario.locale, mode: "local", theme: scenario.theme, populated: true,
      ...(scenario.width === 840 ? { usageSummaryTotals: {
        totalTokens: 49_337_300, inputTokens: 49_200_000, outputTokens: 137_300,
        cachedInputTokens: 43_600_000,
        apiEquivalent: { microUsd: 54_043_100, pricedTokens: 49_337_300, unpricedTokens: 0 },
      } } : {}),
    });
    await page.setViewportSize({ width: scenario.width, height: scenario.width === 840 ? 560 : 760 });
    await page.goto("/");
    await page.getByRole("button", { name: scenario.locale === "ru" ? "Использование" : "Usage", exact: true }).click();

    await expect(page.getByRole("columnheader", { name: scenario.label })).toBeVisible();
    expect(await page.locator(".usage-metrics").evaluate((grid) => getComputedStyle(grid).gridTemplateColumns.split(" ").length)).toBe(scenario.width === 840 ? 2 : 4);
    if (scenario.width === 1160) {
      expect(await page.locator(".usage-metrics > div").evaluateAll((cards) => new Set(cards.map((card) => Math.round(card.getBoundingClientRect().top))).size)).toBe(1);
    }
    expect(await page.locator(".usage-metrics > div").evaluateAll((cards) => cards.every((card) => card.scrollWidth <= card.clientWidth))).toBe(true);
    expect(await page.locator(".usage-metrics strong").evaluateAll((values) => new Set(values.map((value) => getComputedStyle(value).fontSize)).size)).toBe(1);
    const primarySize = await page.locator(".usage-metrics strong").first().evaluate((value) => parseFloat(getComputedStyle(value).fontSize));
    const secondarySize = await page.locator(".usage-secondary-metrics strong").first().evaluate((value) => parseFloat(getComputedStyle(value).fontSize));
    expect(secondarySize).toBeLessThan(primarySize);
    expect(await page.locator(".usage-metrics > div").evaluateAll((items) => items.every((item) => getComputedStyle(item).textAlign === "center"))).toBe(true);
    for (const column of ["model", "connection", "timing", "equivalent", "status"]) {
      expect(await page.locator(`.usage-request-table th[data-column="${column}"], .usage-request-table td[data-column="${column}"]`)
        .evaluateAll((items) => items.every((item) => getComputedStyle(item).textAlign === "center"))).toBe(true);
    }
    const timing = page.locator('.usage-request-table tbody td[data-column="timing"]');
    await expect(timing).toHaveText(scenario.locale === "ru" ? "128 мс / 428 мс" : "128 ms / 428 ms");
    expect(await timing.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    const clippedHeaders = await page.locator(".usage-request-table th").evaluateAll((items) => items.filter((item) => item.scrollWidth > item.clientWidth || item.scrollHeight > item.clientHeight).map((item) => item.textContent));
    expect(clippedHeaders).toEqual([]);
    const clippedHeaderLabels = await page.locator(".usage-request-table .usage-column-heading > span").evaluateAll((items) => items.filter((item) => item.scrollWidth > item.clientWidth).map((item) => item.textContent));
    expect(clippedHeaderLabels).toEqual([]);
    await page.screenshot({ path: `output/playwright/${scenario.file}` });
  });
}

for (const viewport of viewports) {
  test(`usage filter hierarchy ${viewport.width}x${viewport.height}`, async ({ page }) => {
    await installTauriMock(page, { locale: "ru", mode: "local", theme: "dark", populated: true });
    await page.setViewportSize(viewport);
    await page.goto("/");
    await page.getByRole("button", { name: "Использование", exact: true }).click();

    const filters = page.locator(".usage-filter-panel");
    const scope = page.locator(".usage-scope-controls");
    await expect(page.locator(".usage-range-menu").getByRole("button", { name: /^Период:/ })).toBeVisible();
    await expect(scope.getByRole("button", { name: /^Модель:/ })).toBeVisible();
    await expect(scope.getByRole("button", { name: /^Участник пула:/ })).toBeVisible();
    await expect(filters.getByLabel("Локальный ключ")).toHaveCount(0);
    await scope.getByRole("button", { name: "Другие фильтры" }).click();
    await expect(filters.getByLabel("Локальный ключ")).toHaveCount(0);
    await expect(filters.getByRole("button", { name: /^Категория ошибки:/ })).toBeVisible();
    const protocol = filters.getByRole("button", { name: /^Протокол:/ });
    await protocol.click();
    await expect(protocol).toHaveAttribute("aria-expanded", "true");
    await page.getByRole("option", { name: "Responses", exact: true }).click();
    await expect(scope.locator(".usage-filter-toggle-wrap small")).toHaveText("1");
    await expect(scope.getByRole("button", { name: "Сбросить фильтры" })).toBeVisible();
    await scope.getByRole("button", { name: "Сбросить фильтры" }).click();
    await expect(filters.getByRole("button", { name: "Протокол: Любой протокол" })).toBeVisible();
    await expect(scope.getByRole("button", { name: "Сбросить фильтры" })).toHaveCount(0);
    await page.screenshot({ path: `output/playwright/usage-filters-open-ru-dark-${viewport.width}x${viewport.height}.png` });

  });
}
