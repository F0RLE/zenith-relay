import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { previewSnapshot } from "../../src/preview/snapshot";
import { usageTotals } from "../../src/features/usage/model";
import { formatUsd } from "../../src/i18n/values";
import { overviewTimeline } from "../../src/features/overview/timeline";
import { ownerOverviewFixture } from "../../src/preview/ownerReports";

async function navigate(page: Page, name: string) {
  const nav = page.locator(".relay-sidebar");
  if (!await nav.isVisible()) await page.getByRole("button", { name: "Меню", exact: true }).click();
  await nav.getByRole("button", { name, exact: true }).click();
}

test("owner navigation is compact and removed screens cannot be opened directly", async ({ page }) => {
  await page.goto("/admin/overview");
  const nav = page.locator(".relay-sidebar");
  await expect(nav.locator(".sidebar-nav-group:not(.sidebar-account-nav) button")).toHaveText(["Обзор", "Подключения", "Пул", "Использование", "Уведомления"]);
  for (const id of ["tariffs", "access", "customers", "payments", "operations", "audit"]) {
    await page.goto(`/admin/${id}`);
    await expect(page.getByRole("heading", { name: "Страница не найдена", exact: true })).toBeVisible();
  }
  await page.goto("/admin/models");
  await expect(page).toHaveURL(/\/admin\/pools\?tab=models$/);
  await expect(page.getByRole("heading", { name: "Пул", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Модели", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("table", { name: "Модели", exact: true })).toBeVisible();
});

test("owner heading and utilities keep their position across sections and tabs", async ({ page }) => {
  await page.goto("/admin/overview");
  await expect(page.getByRole("combobox", { name: "Модель статистики", exact: true })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);

  const header = page.locator(".hosted-owner-page :is(.page-heading, .relay-page-header):visible");
  const title = header.getByRole("heading", { level: 1 });
  const utilities = page.locator(".hosted-tools");
  async function position() {
    const heading = (await title.boundingBox())!;
    const tools = (await utilities.boundingBox())!;
    expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    return { x: heading.x, y: heading.y, height: heading.height, tools };
  }
  const initial = await position();
  if (page.viewportSize()!.width >= 640) {
    expect(initial.y + initial.height / 2).toBe(initial.tools.y + initial.tools.height / 2);
  }
  for (const name of ["Подключения", "Пул", "Использование", "Уведомления", "Профиль", "Обзор"]) {
    await navigate(page, name);
    await expect(title).toHaveText(name);
    expect(await position(), name).toEqual(initial);
    if (name === "Подключения") {
      await header.getByRole("button", { name: "Прокси", exact: true }).click();
      const action = header.locator(".relay-page-actions");
      await expect(action.getByRole("button")).toBeVisible();
      const tabsBox = (await header.locator(".relay-page-navigation").boundingBox())!;
      const actionBox = (await action.boundingBox())!;
      if (actionBox.y < tabsBox.y + tabsBox.height) {
        expect(actionBox.x).toBeGreaterThanOrEqual(tabsBox.x + tabsBox.width);
        expect(Math.abs(actionBox.y + actionBox.height / 2 - tabsBox.y - tabsBox.height / 2)).toBeLessThan(2);
      } else {
        expect(actionBox.y).toBeGreaterThanOrEqual(tabsBox.y + tabsBox.height);
      }
      const { tools } = initial;
      expect(actionBox.y >= tools.y + tools.height || actionBox.x + actionBox.width <= tools.x).toBe(true);
      expect(await position()).toEqual(initial);
    } else if (name === "Пул") {
      await header.getByRole("button", { name: "Модели", exact: true }).click();
      await expect(page).toHaveURL(/\/admin\/pools\?tab=models$/);
      expect(await position()).toEqual(initial);
    } else if (name === "Использование") {
      await expect(header.locator(".relay-page-navigation")).toHaveCount(0);
      await page.locator(".owner-usage-filter-trigger").click();
      await expect(page.getByRole("combobox", { name: "Проблемы", exact: true })).toBeVisible();
      expect(await position()).toEqual(initial);
    }
  }
});

test("owner overview shows API charges as a chart with an all-time range and no summary cards", async ({ page }, testInfo) => {
  await page.goto("/admin/overview");
  const cost = page.locator(".hosted-chart.cost:visible");
  await expect(page.locator(".owner-overview-summary")).toHaveCount(0);
  for (const text of ["Закрытое тестирование", "Вход разрешён только одобренным участникам.", "Владелец"]) {
    await expect(page.getByText(text, { exact: true })).toHaveCount(0);
  }
  await expect(page.locator(".hosted-tools .hosted-balance")).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Ошибки", exact: true })).toHaveCount(0);
  await expect(cost.getByRole("heading", { name: "Списано за API", exact: true })).toBeVisible();
  await expect(page.locator(".owner-overview")).not.toContainText(/до первого токена/i);
  await expect(page.getByRole("button", { name: "С учётом ожидания", exact: true })).toHaveAttribute("aria-pressed", "true");
  for (const [range, hours, label] of [["24h", 24, "24 часа"], ["week", 168, "7 дней"], ["month", 720, "30 дней"], ["all", 0, "Всё время"]] as const) {
    await page.getByRole("button", { name: label, exact: true }).click();
    const { rows } = overviewTimeline(previewSnapshot.requests, range, previewSnapshot.asOf, "all");
    const charge = rows.filter(row => row.accounting === "posted").reduce((sum, row) => sum + (row.billing.postedMicroUsd ?? 0n), 0n);
    expect(usageTotals(rows).charge).toBe(charge);
    await expect(cost.locator(".overview-chart-summary")).toHaveText(formatUsd(charge, "ru"));
    await expect(cost.locator(".hosted-chart-points > li")).toHaveCount(hours === 24 ? 24 : hours === 168 ? 7 : 30);
    await expect(page.locator(".hosted-chart.requests:visible .overview-chart-summary")).toHaveText(String(rows.length));
    await expect(page.getByRole("button", { name: label, exact: true })).toHaveAttribute("aria-pressed", "true");
  }
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  const controls = page.getByRole("group", { name: "Период статистики", exact: true });
  const controlsBounds = await controls.boundingBox();
  if (page.viewportSize()!.width >= 1024) {
    const toolbar = page.locator(".overview-heading");
    const title = await toolbar.getByRole("heading", { level: 1 }).boundingBox();
    const picker = await toolbar.getByRole("combobox").boundingBox();
    const refresh = await toolbar.locator(".report-refresh").boundingBox();
    const tools = await page.locator(".hosted-tools").boundingBox();
    const centerY = ({ y, height }: { y: number; height: number }) => y + height / 2;
    expect(Math.abs(centerY(title!) - centerY(controlsBounds!))).toBeLessThan(2);
    expect(Math.abs(centerY(picker!) - centerY(controlsBounds!))).toBeLessThan(2);
    expect(Math.abs(centerY(refresh!) - centerY(controlsBounds!))).toBeLessThan(2);
    expect(picker!.x + picker!.width).toBeLessThan(controlsBounds!.x);
    expect(controlsBounds!.x + controlsBounds!.width).toBeLessThan(refresh!.x);
    expect(refresh!.x + refresh!.width).toBeLessThan(tools!.x);
  }
  expect(await controls.evaluate(element => element.scrollHeight <= element.clientHeight)).toBe(true);
  for (const button of await controls.getByRole("button").all()) {
    const bounds = await button.boundingBox();
    expect(bounds!.x).toBeGreaterThanOrEqual(0);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(page.viewportSize()!.width + 1);
    expect(bounds!.y).toBeGreaterThanOrEqual(controlsBounds!.y - 1);
    expect(bounds!.y + bounds!.height).toBeLessThanOrEqual(controlsBounds!.y + controlsBounds!.height + 1);
  }
  await page.screenshot({ path: testInfo.outputPath("owner-overview.png"), fullPage: true });
  await page.goto("/app/overview");
  await expect(page.locator(".owner-overview-summary")).toHaveCount(0);
  await expect(page.locator(".hosted-tools .hosted-balance")).toBeVisible();
  await expect(page.locator(".overview-heading > .option-menu")).toBeVisible();
  await expect(page.getByRole("group", { name: "Период статистики", exact: true }).getByRole("button", { name: "Всё время", exact: true })).toHaveCount(0);
  await expect(page.locator(".hosted-chart.cost")).toContainText("Списано за API");
});

test("owner overview opens the matching history and a direct request without losing the filters", async ({ page, baseURL }) => {
  const controlCalls: string[] = [];
  page.on("request", request => { if (new URL(request.url()).pathname.startsWith("/api/hosted/v1/admin/")) controlCalls.push(request.url()); });
  await page.goto("/admin/overview");
  await page.getByRole("combobox", { name: "Модель статистики", exact: true }).click();
  await page.getByRole("option", { name: "demo-claude", exact: true }).click();
  const overview = page.locator(".owner-overview");
  const stats = ownerOverviewFixture({ hours: 24, model: "demo-claude" });
  const from = stats.as_of_ms - 2 * stats.step_ms, to = from + stats.step_ms;
  const window = new URLSearchParams({ from_ms: String(from), to_ms: String(to), model: "demo-claude" });
  const plot = overview.locator(".requests .hosted-chart-canvas");
  await plot.scrollIntoViewIfNeeded();
  await plot.focus();
  await plot.press("End");
  await plot.press("ArrowLeft");
  const tooltip = overview.locator(".requests").getByRole("tooltip");
  await expect(tooltip.locator(".hosted-tooltip-heading")).toHaveText("12:32–13:32");
  await expect(tooltip).not.toContainText("Смотреть запросы");
  await plot.press("Enter");
  await expect(page).toHaveURL(new URL(`/admin/usage?${window}`, baseURL).href);
  await expect(page.getByRole("heading", { name: "Использование", exact: true })).toBeVisible();
  const toggle = page.locator(".owner-usage-filter-trigger");
  await expect(toggle).toHaveText(/1/);
  await toggle.press("Enter");
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByRole("textbox", { name: "Модель", exact: true })).toHaveValue("demo-claude");
  await page.getByRole("combobox", { name: "Проблемы", exact: true }).selectOption("errors");
  await page.getByRole("button", { name: "Применить фильтры", exact: true }).click();
  window.set("tab", "errors");
  await expect(page).toHaveURL(new URL(`/admin/usage?${window}`, baseURL).href);
  await expect(toggle).toHaveText(/2/);
  await toggle.press("Enter");
  await expect(page.getByRole("combobox", { name: "Проблемы", exact: true })).toHaveValue("errors");
  await toggle.press("Enter");
  await expect(page.locator(".owner-usage-filters")).toHaveCount(0);

  const list = page.locator(".request-table tbody");
  await expect(list.locator(".model-name")).toHaveText(["demo-claude"]);
  await expect(page.locator(".owner-usage time:not(.request-table time)")).toHaveCount(0);
  await expect(page.locator(".owner-usage")).not.toContainText("Снимок:");
  await expect(list.getByRole("img", { name: "Ошибка", exact: true })).toBeVisible();
  const failed = list.getByRole("link").filter({ has: page.locator('[data-icon="chevron-right"]') });
  await expect(failed).toHaveCount(1);
  const target = new URL((await failed.getAttribute("href"))!, baseURL);
  await failed.focus();
  await failed.press("Enter");
  await expect(page).toHaveURL(new URL(`/admin/usage?${window}`, baseURL).href);
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе", exact: true });
  const technical = dialog.locator(".request-technical-details");
  await expect(dialog.locator(".request-notice")).toContainText("Чтение ответа прервалось");
  await expect(dialog.getByTestId("request-charge-total")).toHaveText(/^\$/);
  await expect(technical).not.toHaveAttribute("open");
  await expect(technical.locator(".owner-diagnostics")).toBeHidden();
  await technical.locator("summary").click();
  await expect(technical.getByText("upstream_transport_body")).toBeVisible();
  await expect(technical.locator(".request-id code")).toHaveText(target.pathname.split("/").at(-1)!);
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  expect(await technical.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(failed).toBeFocused();

  await page.goto(target.href);
  await page.reload();
  await expect(dialog.locator(".request-notice")).toContainText("Чтение ответа прервалось");
  await expect(technical).not.toHaveAttribute("open");
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
  await expect(page).toHaveURL(new URL(`/admin/usage?${window}`, baseURL).href);
  await expect(failed).toBeVisible();
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await toggle.click();
  await page.getByRole("link", { name: "Сбросить фильтры", exact: true }).click();
  window.delete("tab");
  window.delete("model");
  await expect(page).toHaveURL(new URL(`/admin/usage?${window}`, baseURL).href);
  await expect(toggle).not.toHaveAttribute("data-active");
  expect(controlCalls).toEqual([]);
});

test("a saved issues URL includes accounting issues without marking completed requests failed", async ({ page }) => {
  await page.goto("/admin/usage?hours=168&tab=errors");
  const list = page.locator(".request-table tbody");
  await expect(list.locator("tr")).toHaveCount(3);
  await expect(list.getByRole("img", { name: "Ошибка", exact: true })).toHaveCount(2);
  await expect(list.getByRole("img", { name: "Завершён", exact: true })).toHaveCount(1);
  await expect(list).toContainText("Ожидает данных");
});

test("owner request lookup stays joined and opens a request by ID", async ({ page }) => {
  await page.goto("/admin/usage?hours=720");
  const field = page.getByRole("searchbox", { name: "ID запроса", exact: true });
  const submit = page.getByRole("button", { name: "Найти запрос", exact: true });
  await expect(field).toHaveCSS("border-start-end-radius", "0px");
  await expect(field).toHaveCSS("border-end-end-radius", "0px");
  await expect(submit).toHaveCSS("border-inline-start-width", "0px");
  const fieldBox = (await field.boundingBox())!;
  const buttonBox = (await submit.boundingBox())!;
  expect(buttonBox.x).toBeCloseTo(fieldBox.x + fieldBox.width);
  expect(buttonBox.y).toBeCloseTo(fieldBox.y);
  expect(buttonBox.height).toBe(fieldBox.height);
  expect(buttonBox.width).toBeGreaterThanOrEqual(44);

  await submit.click();
  await expect(page.getByText("Введите полный ID запроса.", { exact: true })).toBeVisible();
  await expect(field).toBeFocused();
  const link = page.locator(".request-details-trigger").first();
  const request = new URL((await link.getAttribute("href"))!, page.url());
  await field.fill(request.pathname.split("/").at(-1)!);
  await field.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе", exact: true });
  await expect(dialog.getByText("Запрос выполняется", { exact: true })).toBeVisible();
});

test("owner usage uses the cabinet receipt and preserves cursor position on close", async ({ page }) => {
  await page.goto("/admin/usage?hours=720");
  const table = page.locator(".request-table");
  const rows = table.locator("tbody tr");
  const pager = page.getByRole("navigation", { name: "Страницы использования" });
  await expect(rows).toHaveCount(8);
  await expect(table.locator("thead th")).toHaveText([
    "Время", "Статус", "Модель", "Рассуждения", "API-ключ", "Первый / всего", "Токены", "Списано", "Сведения",
  ]);
  await expect(rows.first().locator('[data-column="key"]')).toHaveText("Editor");
  await expect(rows.first().locator('[data-column="cost"]')).toHaveText("Удержание");
  await expect(rows.nth(3).locator('[data-column="cost"]')).toHaveText("Ожидает данных");
  await expect(rows.nth(4).locator('[data-column="timing"]')).toHaveText(/0,60\s*с \/ 8,40\s*с/);
  await expect(rows.nth(4).locator('[data-column="tokens"]')).toHaveText(/3\s*тыс\./);
  await expect(rows.nth(4).locator('[data-column="cost"]')).toHaveText("$0,001251");
  const dialog = page.getByRole("dialog", { name: "Сведения о запросе", exact: true });
  await rows.first().getByRole("link").click();
  await expect(dialog).toBeVisible();
  await expect(dialog.getByText("Запрос выполняется", { exact: true })).toBeVisible();
  await expect(dialog.getByTestId("request-charge-total")).toHaveText("—");
  await expect(dialog.locator(".request-technical-details")).not.toHaveAttribute("open");
  await page.keyboard.press("Escape");

  const next = pager.getByRole("button", { name: "Следующая страница" });
  const previous = pager.getByRole("button", { name: "Предыдущая страница" });
  for (const end of [16, 24, 32, 36]) {
    await next.click();
    await expect(pager.getByRole("status")).toHaveText(new RegExp(`–${end}$`));
  }
  await expect(next).toBeDisabled();
  const later = rows.first().getByRole("link");
  await later.focus();
  await later.press("Enter");
  await expect(dialog.locator(".request-token-details")).toBeVisible();
  await expect(dialog.locator(".request-details-metrics dt")).toHaveText(["Списано", "Первый вывод", "Время ответа", "Скорость генерации"]);
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  const box = (await dialog.boundingBox())!;
  await page.mouse.click(box.x / 2, box.y + box.height / 2);
  await expect(dialog).toHaveCount(0);
  await expect(later).toBeFocused();
  await expect(rows).toHaveCount(4);
  await previous.click();
  await expect(pager.getByRole("status")).toHaveText("25–32");
  await expect(rows).toHaveCount(8);
});

test("inventory search, selection, pause, trash and explicit pool membership stay consistent", async ({ page }, testInfo) => {
  await page.goto("/admin/connections");
  const cards = page.locator(".owner-resource-card:visible");
  const code = page.getByRole("article", { name: "Code account", exact: true });
  await page.getByRole("searchbox", { name: "Поиск подключений" }).fill("Code");
  await expect(cards).toHaveCount(1);
  const indicator = code.getByRole("img", { name: "Аккаунт проверен", exact: true });
  await indicator.hover();
  await expect(page.getByRole("tooltip")).toHaveText("Аккаунт проверен");
  const color = await indicator.evaluate(element => getComputedStyle(element).color);
  await page.getByRole("checkbox", { name: "Выбрать все показанные подключения" }).check();
  await page.locator(".owner-resource-bulk:visible").getByRole("button", { name: "Убрать из пула", exact: true }).click();
  await expect(code).toHaveAttribute("data-in-pool", "false");
  await expect(code).toHaveAttribute("data-status", "ready");
  await expect(indicator).toHaveCSS("color", color);
  await page.getByRole("searchbox", { name: "Поиск подключений" }).fill("");
  const membership = page.getByRole("combobox", { name: "Пул", exact: true });
  await membership.click();
  await page.getByRole("option", { name: "Вне пула", exact: true }).click();
  await expect(cards).toHaveCount(1);
  await expect(code).toBeVisible();
  await membership.click();
  await page.getByRole("option", { name: "Все", exact: true }).click();
  await expect(cards).toHaveCount(2);
  await page.getByRole("checkbox", { name: "Выбрать все показанные подключения" }).check();
  await page.locator(".owner-resource-bulk:visible").getByRole("button", { name: "Добавить в пул", exact: true }).click();
  await expect(page.locator('.owner-resource-card:visible[data-in-pool="true"]')).toHaveCount(2);
  const actions = code.getByRole("button", { name: "Действия: Code account", exact: true });
  await actions.click();
  await expect(page.getByRole("menu", { name: "Действия: Code account", exact: true }).getByRole("menuitem"))
    .toHaveText(["Заметки", "Войти заново", "Приостановить", "В корзину"]);
  await page.getByRole("menuitem", { name: "Приостановить", exact: true }).click();
  await expect(code.getByRole("img", { name: "Приостановлен", exact: true })).toBeVisible();
  await expect(code).toHaveAttribute("data-status", "disabled");
  await page.getByRole("searchbox", { name: "Поиск подключений" }).fill("Code");
  await expect(cards).toHaveCount(1);
  await code.getByRole("button", { name: "Действия: Code account", exact: true }).click();
  await page.getByRole("menuitem", { name: "В корзину", exact: true }).click();
  await expect(cards).toHaveCount(0);
  await page.getByRole("button", { name: "Корзина", exact: true }).click();
  await expect(code.locator("time")).toHaveText(/^Удалено: /);
  await code.getByRole("button", { name: "Восстановить", exact: true }).click();
  await expect(page.getByText("Корзина пуста", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Учётные записи", exact: true }).click();
  await expect(code.getByRole("button", { name: "Добавить в пул", exact: true })).toHaveAttribute("aria-pressed", "false");
  await actions.press("ArrowDown");
  await page.keyboard.press("Escape");
  await expect(actions).toBeFocused();
  await page.screenshot({ path: testInfo.outputPath("owner-connections.png"), fullPage: true });
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
});

test("pool order, filtered selection and card actions are usable at every viewport", async ({ page }, testInfo) => {
  await page.goto("/admin/pools");
  const cards = page.locator(".owner-resource-card:visible");
  await page.getByRole("button", { name: "Настройки ротации пула", exact: true }).click();
  await page.getByRole("radio", { name: "По кругу", exact: true }).click();
  await page.getByRole("button", { name: "Переместить Code account вниз", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(cards.locator("h2")).toHaveText(["Text account", "Code account", "Primary API"]);
  await page.getByRole("button", { name: "Настройки ротации пула", exact: true }).click();
  await page.getByRole("button", { name: "Переместить Code account вверх", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(cards.first().locator("h2")).toHaveText("Code account");
  const edit = cards.first().getByRole("button", { name: "Редактировать Code account", exact: true });
  await edit.click();
  await expect(page.getByRole("dialog", { name: "Настройки участника", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(edit).toBeFocused();
  await page.getByRole("button", { name: "Поиск сохранённых подключений", exact: true }).click();
  await page.getByRole("checkbox", { name: "Выбрать все показанные подключения" }).focus();
  await page.keyboard.press("Space");
  await page.locator(".owner-resource-bulk:visible").getByRole("button", { name: "Приостановить", exact: true }).click();
  await expect(page.locator('.owner-resource-card:visible[data-status="disabled"]')).toHaveCount(3);
  await expect(page.getByRole("searchbox", { name: "Поиск подключений" })).toBeFocused();
  await page.getByRole("checkbox", { name: "Выбрать все показанные подключения" }).check();
  await page.locator(".owner-resource-bulk:visible").getByRole("button", { name: "Возобновить", exact: true }).click();
  await expect(page.locator('.owner-resource-card:visible[data-status="ready"]')).toHaveCount(3);
  await page.getByRole("searchbox", { name: "Поиск подключений" }).fill("несуществующий");
  await expect(page.getByText("Участников не найдено", { exact: true })).toBeVisible();
  await expect(page.getByRole("checkbox", { name: "Выбрать все показанные подключения" })).toBeDisabled();
  await page.getByRole("searchbox", { name: "Поиск подключений" }).fill("");
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  for (const card of await cards.all()) expect(await card.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("owner-pool.png"), fullPage: true });
});
