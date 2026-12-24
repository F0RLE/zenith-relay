import { expect, test, type Locator } from "../../support/bun-playwright";
import { checkPinnedSelection, openConnectionFilters } from "@shared/test-fixtures/connectionFilter";
import { installTauriMock } from "../tauri-mock";

test("selection stays below the workspace header in Connections and Pool", async ({ page }) => {
  await page.setViewportSize({ width: 840, height: 560 });
  await installTauriMock(page, { mode: "local", locale: "ru", populated: true, accountCount: 6 });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await checkPinnedSelection(page.locator(".account-card").getByRole("checkbox"), expect);
  await page.getByRole("button", { name: "Пул", exact: true }).click();
  await checkPinnedSelection(page.locator(".pool-member-list").getByRole("checkbox"), expect);
});

test("account issues are visible and filterable independently of the plan", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "ru", populated: true, accountCount: 4, quotaAvailable: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const cards = page.locator(".account-card");
  const filter = page.locator(".connections-account-summary").getByRole("button", { name: /С ошибками/ });
  const backup = cards.filter({ hasText: "Backup account" });
  const indicator = backup.locator("button.connection-card-indicator");
  await expect(cards).toHaveCount(4);
  await expect(indicator).toHaveAttribute("data-status", "warning");
  await expect(indicator).toHaveAccessibleName(/Не удалось подключиться для обновления квоты/);
  await expect(backup.locator(".quota-meter")).toContainText("95%");
  await expect(backup.locator(".account-issue")).toHaveCount(0);
  await filter.press("Space");
  await expect(filter).toHaveAttribute("aria-pressed", "true");
  await expect(cards).toHaveCount(1);
  await expect(cards).toContainText("Backup account");
  const plan = page.getByRole("button", { name: /Фильтр по подписке: Все/ });
  await plan.click();
  await expect(page.getByRole("option", { name: /С ошибками/ })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await indicator.click();
  await expect(page.getByRole("dialog", { name: "Детали ошибки" })).toBeVisible();
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Сбросить фильтры" }).click();
  await expect(filter).toHaveAttribute("aria-pressed", "false");
  await expect(cards).toHaveCount(4);
});

for (const width of [1440, 1160, 840, 390, 360]) {
  test(`workspace headers keep navigation and primary actions accessible at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await installTauriMock(page, { mode: "local", locale: "ru", populated: true });
    await page.goto("/");
    for (const name of ["Подключения", "Пул"]) {
      const navItem = page.locator(".relay-sidebar").getByRole("button", { name, exact: true });
      await navItem.click();
      const header = page.locator(".relay-workspace-header");
      const heading = header.getByRole("heading", { name, exact: true, level: 1 });
      const label = navItem.locator("span");
      if (width >= 1024) {
        await expect(label).toBeVisible();
        await expect(heading).toHaveCSS("clip-path", "inset(50%)");
      } else {
        await expect(label).toBeHidden();
        await expect(heading).toHaveCSS("clip-path", "none");
      }
      expect(await header.evaluate((element) => {
        const bounds = element.getBoundingClientRect();
        const targets = Array.from(element.querySelectorAll<HTMLElement>('[role="tab"], .relay-page-actions > .relay-button, .pool-header-actions > .relay-button, summary'));
        return targets.every((item) => {
          const rect = item.getBoundingClientRect();
          return rect.left >= bounds.left && rect.right <= bounds.right + 1
            && rect.top >= bounds.top && rect.bottom <= bounds.bottom + 1
            && item.scrollWidth <= item.clientWidth;
        }) && targets.every((item, index) => {
          const a = item.getBoundingClientRect();
          return targets.slice(index + 1).every((next) => {
            const b = next.getBoundingClientRect();
            return a.right <= b.left + 1 || b.right <= a.left + 1 || a.bottom <= b.top + 1 || b.bottom <= a.top + 1;
          });
        });
      })).toBe(true);
      const firstTab = header.getByRole("tab").first();
      await firstTab.focus();
      await firstTab.press("ArrowRight");
      await expect(header.getByRole("tab").nth(1)).toBeFocused();
      await expect(header.getByRole("tab").nth(1)).toHaveAttribute("aria-selected", "true");
      if (name === "Подключения") {
        const toolbar = page.locator(".sources-controls");
        const list = page.locator(".source-cards");
        await expect(list).toBeVisible();
        const [toolbarBox, listBox] = await Promise.all([toolbar.boundingBox(), list.boundingBox()]);
        expect(Math.abs(toolbarBox!.x - listBox!.x)).toBeLessThanOrEqual(1);
        expect(Math.abs(toolbarBox!.width - listBox!.width)).toBeLessThanOrEqual(1);
      }
      await header.getByRole("tab").nth(1).press("Home");
      await expect(firstTab).toBeFocused();
      await expect(firstTab).toHaveAttribute("aria-selected", "true");
    }
  });
}

async function expectControlsFit(panel: Locator) {
  expect(await panel.evaluate((element) => {
    const bounds = element.getBoundingClientRect();
    const selectors = ".connection-command-row:not([inert]) :is(input, button, summary), .connection-select-all > label, .relay-status-summary > div";
    const items = Array.from(element.querySelectorAll<HTMLElement>(selectors)).filter(item => item.getClientRects().length);
    const boxes = items.map(item => item.getBoundingClientRect());
    return bounds.left >= 0 && bounds.right <= innerWidth
      && Array.from(element.querySelectorAll<HTMLElement>(".account-filter-menu .relay-option-trigger > span"))
        .every((label) => label.scrollWidth <= label.clientWidth + 1 && label.scrollHeight <= label.clientHeight + 1)
      && boxes.every((box, index) => box.left >= bounds.left - 1 && box.right <= bounds.right + 1
        && box.top >= bounds.top - 1 && box.bottom <= bounds.bottom + 1
        && boxes.slice(index + 1).every(other => box.right <= other.left + 1 || other.right <= box.left + 1
          || box.bottom <= other.top + 1 || other.bottom <= box.top + 1));
  })).toBe(true);
}

const measureControls = (panel: Locator) => panel.evaluate(element => {
  const bounds = element.getBoundingClientRect();
  const read = (selector: string, properties: string[]) =>
    Array.from(element.querySelectorAll(selector), (node) => {
      const style = getComputedStyle(node);
      return properties.map(property => style.getPropertyValue(property));
    });
  const offset = (selector: string) => {
    const rect = element.querySelector(selector)!.getBoundingClientRect();
    return [rect.x - bounds.x, rect.y - bounds.y];
  };
  const fieldProperties = ["height", "font-size", "border-color", "border-radius", "background-color"];
  return {
    geometry: {
      height: bounds.height,
      cell: read(".relay-status-summary > div:first-child", ["height", "gap", "background-color"])[0],
      count: read(".relay-status-summary strong", ["font-size", "line-height"])[0],
      checkbox: offset(".connection-select-all"),
      search: offset(".search-field input"),
    },
    search: read(".search-field input", fieldProperties)[0],
    filters: read(".connection-command-filters .relay-option-trigger", fieldProperties),
    icons: read(".connection-command-actions :is(.relay-icon-button, .connection-icon-menu button, summary)", ["width", "height", "border-radius"]),
    iconSizes: read(".connection-command-actions :is(.relay-icon-button, .connection-icon-menu button, summary) > svg", ["width", "height"]),
  };
});

const financeStyle = (toggle: Locator) => toggle.evaluate(async element => {
  await Promise.allSettled(element.getAnimations().map(animation => animation.finished));
  const { color, backgroundColor } = getComputedStyle(element);
  return [color, backgroundColor];
});

for (const width of [1160, 360]) {
  test(`API sources keep one labeled add action in the header at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 844 });
    await installTauriMock(page, { mode: "local", locale: "ru", populated: true, sourceCount: 2 });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("tab", { name: "Источники API", exact: true }).click();
    const label = { name: "Добавить источник", exact: true };
    const add = page.locator(".relay-workspace-header .relay-page-actions").getByRole("button", label);
    await expect(page.getByRole("button", label)).toHaveCount(1);
    await expect(page.locator(".sources-controls").getByRole("button", label)).toHaveCount(0);
    await expect(add.getByText(label.name, { exact: true })).toBeVisible();
    await expect(add.locator("svg")).toBeVisible();
    await expect(add).toHaveAttribute("aria-haspopup", "dialog");
    expect(await add.evaluate(button => {
      const box = button.getBoundingClientRect();
      const header = button.closest("header")!.getBoundingClientRect();
      return box.left >= header.left && Math.abs(box.right - header.right) <= 1
        && box.bottom <= header.bottom + 1 && button.scrollWidth <= button.clientWidth;
    })).toBe(true);
    await page.screenshot({ path: info.outputPath("api-source-header.png"), animations: "disabled" });
    await add.press("Enter");
    const dialog = page.getByRole("dialog", label);
    await expect(dialog).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(add).toBeFocused();
  });
}

test("account bulk commands act on the selected accounts, not the unselected inventory", async ({ page }) => {
  await installTauriMock(page, { exportProtection: false, mode: "local", locale: "en", populated: true, accountCount: 3, proxyCount: 3 });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const controls = page.locator(".connections-account-controls");
  const search = controls.getByRole("searchbox");
  const assign = controls.getByRole("button", { name: "Assign proxies", exact: true });
  await expect(controls.locator("summary")).toHaveCount(0);
  await expect(assign).toHaveCount(0);
  await page.locator(".account-card").filter({ hasText: "Personal Plus" }).getByRole("checkbox").check();
  await expect(controls.getByRole("checkbox")).toHaveJSProperty("indeterminate", true);
  const exportSelected = controls.getByRole("button", { name: "Export selected (1)", exact: true });
  await exportSelected.press("Enter");
  const menu = page.getByRole("menu", { name: "Export accounts" });
  await expect(menu.getByRole("menuitem", { name: "Download JSON" })).toBeFocused();
  await page.keyboard.press("End");
  await expect(menu.getByRole("menuitem", { name: "Options" })).toBeFocused();
  await page.keyboard.press("Enter");
  const exportDialog = page.getByRole("dialog", { name: "Export accounts", exact: true });
  await exportDialog.getByRole("button", { name: "Download JSON", exact: true }).click();
  await expect(exportDialog).toBeHidden();
  await assign.press("Enter");
  const proxyDialog = page.getByRole("dialog", { name: "Assign account proxies", exact: true });
  await proxyDialog.getByRole("button", { name: "Assign automatically", exact: true }).click();
  await expect(proxyDialog.getByRole("status")).toBeVisible();
  const scoped = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { accountIds?: string[] } } }>;
  }).__TAURI_TEST_INVOKES__.filter(({ command }) => ["export_local_accounts", "assign_free_local_account_proxies"].includes(command))
    .map(({ args }) => args.input?.accountIds));
  expect(scoped).toEqual([["account_synthetic"], ["account_synthetic"]]);
  await proxyDialog.getByRole("button", { name: "Done", exact: true }).click();
  await expect(assign).toBeFocused();
  await controls.getByRole("button", { name: "Clear selection", exact: true }).press("Enter");
  await expect(search).toBeFocused();
});

for (const theme of ["light", "dark"] as const) {
  test(`inventory toolbars share dimensions and active colors in ${theme}`, async ({ page }, testInfo) => {
    await installTauriMock(page, { mode: "local", locale: "ru", theme, populated: true, accountCount: 3, sourceCount: 2, proxyCount: 3 });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    let baseline: Awaited<ReturnType<typeof measureControls>> | undefined;
    let finance: string[][] | undefined;
    for (const [name, tab] of [["accounts", "Учётные записи"], ["sources", "Источники API"], ["proxies", "Прокси"]]) {
      await page.getByRole("tab", { name: tab, exact: true }).click();
      const panel = page.locator(".connection-controls");
      await expect(panel).toBeVisible();
      await page.evaluate(() => document.fonts.ready);
      await page.mouse.move(1, 1);
      const layout = await measureControls(panel);
      baseline ??= layout;
      expect(layout.geometry).toEqual(baseline.geometry);
      expect(layout.search).toEqual(baseline.search);
      expect(layout.filters).toEqual(layout.filters.map(() => baseline.search));
      expect(layout.search).toEqual(["36px", "12px", "rgba(0, 0, 0, 0)", "8px", "rgba(0, 0, 0, 0)"]);
      expect(layout.icons).toEqual(layout.icons.map(() => ["36px", "36px", "8px"]));
      expect(layout.iconSizes).toEqual(layout.icons.map(() => ["20px", "20px"]));
      await expect(panel.locator(".connection-command-search")).toHaveCSS("border-inline-end-width", "1px");
      await expect(panel.locator("summary")).toHaveCount(0);
      await panel.screenshot({ path: testInfo.outputPath(`${name}-toolbar.png`), animations: "disabled" });
      if (name !== "proxies") {
        const toggle = panel.getByRole("button", { name: name === "accounts" ? /расчёт аккаунтов$/u : "Показать баланс и расходы" });
        await expect(toggle).toHaveAttribute("aria-pressed", "true");
        const active = await financeStyle(toggle);
        await toggle.click();
        await page.mouse.move(1, 1);
        await expect(toggle).toHaveAttribute("aria-pressed", "false");
        const inactive = await financeStyle(toggle);
        expect(active).not.toEqual(inactive);
        finance ??= [active, inactive];
        expect([active, inactive]).toEqual(finance);
      }
    }
  });

  for (const width of [1160, 840, 390, 360]) {
    test(`connection controls fit filters and selection in ${theme} at ${width}px`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 844 });
      await installTauriMock(page, { mode: "local", locale: "ru", theme, populated: true, accountCount: 3, providerCredits: 125.5 });
      await page.goto("/");
      await page.getByRole("button", { name: "Подключения", exact: true }).click();
      const panel = page.locator(".connections-account-controls");
      const summary = panel.locator(".connections-account-summary");
      await expect(summary.locator('[data-summary="provider-credits"] strong')).toHaveText("376,5");
      const countColors = await summary.locator("strong").evaluateAll(counts => counts.map(count => getComputedStyle(count).color));
      expect(new Set(countColors).size).toBe(1);
      await expect(summary.locator('[data-tone="ready"] > svg')).not.toHaveCSS("color", countColors[0]!);
      const filters = panel.locator(".account-filter-menu .relay-option-trigger");
      await expect(filters).toHaveCount(3);
      for (const filter of await filters.all()) {
        await expect(filter).toHaveCSS("border-color", "rgba(0, 0, 0, 0)");
        await expect(filter).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
      }
      await expectControlsFit(panel);
      if (width === 1160) expect((await panel.boundingBox())!.height).toBeLessThanOrEqual(120);
      const summaryBox = (await summary.boundingBox())!;
      const toolbarBox = (await panel.locator(".connection-command-bar").boundingBox())!;
      expect(summaryBox.y + summaryBox.height).toBe(toolbarBox.y);
      if (width <= 390) {
        const search = (await panel.getByRole("searchbox", { name: "Поиск", exact: true }).boundingBox())!;
        expect(search.width).toBeGreaterThanOrEqual(200);
      }
      await panel.getByRole("button", { name: "По подписке", exact: true }).hover();
      await expect(page.getByRole("tooltip", { name: "По подписке", exact: true })).toBeVisible();
      await panel.getByRole("button", { name: "По подписке", exact: true }).click();
      await expect(panel.getByRole("button", { name: "По подписке", exact: true })).toHaveAttribute("aria-pressed", "true");
      const toggle = await openConnectionFilters(panel, expect);
      const planFilter = panel.getByRole("button", { name: /^Фильтр по подписке:/ });
      await planFilter.press("ArrowDown");
      await expect(page.getByRole("option", { selected: true })).toBeFocused();
      await page.getByRole("option").filter({ hasText: "Plus" }).click();
      await expect(page.locator(".account-card")).toHaveCount(1);
      if (width <= 390) {
        await toggle.click();
        await expect(toggle).toHaveText("1");
        await expect(planFilter).toBeHidden();
      }
      await panel.getByRole("checkbox").check();
      await expect(panel.getByRole("status")).toHaveText("Выбрано: 1");
      await expect(panel.getByRole("button", { name: "Экспортировать выбранные (1)" })).toBeVisible();
      await expectControlsFit(panel);
      await panel.screenshot({ path: testInfo.outputPath("selection.png") });
      await panel.getByRole("button", { name: "Снять выделение", exact: true }).click();
      await expect(panel.getByRole("searchbox")).toBeFocused();
      if (width <= 390) await toggle.click();
      await panel.getByRole("button", { name: /^Фильтр по подписке:/ }).click();
      await page.locator('[role="option"][data-value="all"]').click();
      await panel.getByRole("searchbox", { name: "Поиск", exact: true }).fill("Personal Plus");
      await expect(page.locator(".account-card")).toHaveCount(1);
      await panel.getByRole("searchbox", { name: "Поиск", exact: true }).fill("");
      await expect(page.locator(".account-card")).toHaveCount(3);
      await panel.getByRole("button", { name: "По подписке", exact: true }).click();
      await expect(panel.getByRole("button", { name: "По подписке", exact: true })).toHaveAttribute("aria-pressed", "false");
      await page.mouse.click(1, 1);
      await panel.screenshot({ path: testInfo.outputPath("controls.png"), animations: "disabled" });
      await page.screenshot({ path: testInfo.outputPath("connections.png"), animations: "disabled" });
    });
  }
}

for (const width of [1160, 390]) {
  for (const credits of ["missing", "zero", "finite", "unlimited"] as const) {
    test(`connection and pool summaries keep accessible compact metrics with ${credits} credits at ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 844 });
      await installTauriMock(page, {
        mode: "local", locale: "en", populated: true, accountCount: 2,
        ...(credits === "finite" ? { providerCredits: 2.5 } : credits === "zero" ? { providerCredits: 0 } : {}),
        providerCreditsUnlimited: credits === "unlimited",
      });
      await page.goto("/");
      for (const tab of ["Connections", "Pool"]) {
        await page.getByRole("button", { name: tab, exact: true }).click();
        const summary = page.locator(tab === "Pool"
          ? ".pool-summary-band > .pool-summary"
          : ".connections-account-summary");
        await expect(summary).toBeVisible();
        const hasCredits = credits === "finite" || credits === "unlimited";
        await expect(summary).toHaveAttribute("data-has-provider-credits", String(hasCredits));
        await expect(summary.locator(":scope > div")).toHaveCount(hasCredits ? 5 : 4);
        const total = summary.locator('[data-summary="provider-credits"]');
        if (hasCredits) {
          if (tab === "Pool") await expect(total).toHaveAccessibleName("Total credits");
          else await expect(total.locator("span")).toHaveText("Total credits");
          await expect(total.locator("strong")).toHaveText(credits === "finite" ? "5" : "\u221e");
        } else {
          await expect(total).toHaveCount(0);
        }
        expect(await summary.locator(':scope > div:not([data-summary="provider-credits"])').evaluateAll((items) => items.every((item) => {
          const bounds = item.getBoundingClientRect();
          const value = item.querySelector("strong")!.getBoundingClientRect();
          const name = item.getAttribute("aria-label") ?? item.querySelector("span")?.textContent ?? "";
          const style = getComputedStyle(item);
          return name.trim().length > 0 && value.left >= bounds.left && value.right <= bounds.right
            && style.justifyContent === "center" && style.borderLeftWidth === "0px";
        }))).toBe(true);
        if (tab === "Pool") {
          const labels = summary.locator(":scope > div span");
          await expect(labels).toHaveCount(hasCredits ? 5 : 4);
          if (width === 1160) await expect(labels.first()).toBeVisible();
          else await expect(labels.first()).toBeHidden();
          await expect(page.locator(".pool-economics > div span:visible")).toHaveCount(3);
          await expect(summary).toHaveCSS("border-bottom-width", "0px");
          await expect(page.locator(".pool-summary-band")).toHaveCSS("border-bottom-width", "1px");
        } else {
          await expect(summary).toHaveCSS("border-bottom-width", "1px");
        }
        if (hasCredits && width < 640 && tab === "Connections") {
          const [innerWidth, creditsBox] = await Promise.all([summary.evaluate(element => element.clientWidth), total.boundingBox()]);
          expect(Math.abs(creditsBox!.width - innerWidth)).toBeLessThanOrEqual(1);
        }
      }
    });
  }
}
