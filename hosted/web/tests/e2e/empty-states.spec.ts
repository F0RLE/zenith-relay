import { expect, test, type Page } from "@playwright/test";

async function expectEmpty(page: Page, title: string, icon: string) {
  const empty = page.getByRole("main").locator(".workspace-empty:visible");
  const status = empty.getByRole("status");
  const symbol = status.locator("svg");
  await expect(empty).toHaveCount(1);
  await expect(status.getByText(title, { exact: true })).toBeVisible();
  await expect(symbol).toHaveAttribute("data-icon", icon);
  await expect(symbol).toHaveAttribute("aria-hidden", "true");
  await expect(symbol).toHaveCSS("width", "24px");
  await expect(symbol).toHaveCSS("height", "24px");
  await expect(empty).toHaveCSS("text-align", "center");
  await expect(empty).toHaveCSS("min-block-size", "224px");
  await expect(empty).toHaveCSS("border-block-start-width", "0px");
  const box = (await empty.boundingBox())!;
  const glyph = (await symbol.boundingBox())!;
  expect(glyph.x + glyph.width / 2).toBeCloseTo(box.x + box.width / 2, 0);
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  return empty;
}

test("empty owner pages use the same layout and keep their controls", async ({ page }, testInfo) => {
  for (const [path, title, icon, action] of [
    ["/admin/connections?tab=trash", "Корзина пуста", "trash"],
    ["/admin/connections?tab=automations", "Нет автоматизаций", "duration", "Добавить автоматизацию"],
    ["/admin/connections?tab=proxies", "Прокси пока нет", "proxy", "Импорт прокси"],
    ["/admin/notifications", "Черновиков уведомлений пока нет", "notifications"],
    ["/admin/usage?model=missing-fixture-model", "Запросов не найдено", "search"],
  ] as const) {
    await test.step(title, async () => {
      await page.goto(path);
      await expectEmpty(page, title, icon);
      if (action) {
        const button = page.getByRole("button", { name: action, exact: true });
        await expect(button).toHaveCount(1);
        await expect(button).toBeEnabled();
      }
      await page.screenshot({ path: testInfo.outputPath(`empty-${icon}.png`), animations: "disabled" });
    });
  }
});

test("no results use the shared state without hiding filters or filled lists", async ({ page }, testInfo) => {
  for (const [path, search, title] of [
    ["/admin/connections?tab=api", "Поиск подключений", "Подключений не найдено"],
    ["/admin/pools?tab=models", "Найти модель", "Модели не найдены."],
    ["/app/usage", "ID запроса или клиент", "Запросов не найдено"],
    ["/app/status", "Поиск моделей", "Модели не найдены"],
  ] as const) {
    await test.step(path, async () => {
      await page.goto(path);
      const field = page.getByRole("searchbox", { name: search, exact: true });
      await field.fill("missing-fixture-item");
      const empty = await expectEmpty(page, title, "search");
      await expect(field).toBeVisible();
      if (path.startsWith("/app/")) {
        await page.screenshot({ path: testInfo.outputPath(`empty-${path.split("/").at(-1)}.png`), animations: "disabled" });
      }
      await field.fill("");
      await expect(empty).toHaveCount(0);
    });
  }
});
