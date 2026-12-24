import { expect, test } from "@playwright/test";
import { usageStream } from "../support/usage-stream";
import { workspace as setupWorkspace } from "../support/workspace";

const workspaces = [
  ["admin", [
    ["Обзор", "Обзор"], ["Подключения", "Подключения"], ["Пул", "Пул"],
    ["Использование", "Использование"], ["Уведомления", "Уведомления"], ["Рефералы", "Рефералы"], ["Профиль", "Профиль"],
  ]],
  ["app", [
    ["Обзор", "Обзор"], ["API-ключи", "API-ключи"], ["Использование", "Использование"],
    ["Модели", "Модели"], ["Статус", "Статус"], ["Профиль", "Баланс и профиль"],
  ]],
] as const;

for (const [workspace, pages] of workspaces) {
  test(`${workspace}: page titles defer only to a matching label in the expanded sidebar`, async ({ page }) => {
    const missing = new Set<string>();
    await page.route("**/api/hosted/v1/**", route => {
      missing.add(new URL(route.request().url()).pathname);
      return route.fulfill({ status: 404 });
    });
    await usageStream(page, workspace === "admin" ? "owner" : "customer");
    await setupWorkspace(page);
    const { width } = page.viewportSize()!;
    const wide = width >= 1024;
    const sidebar = page.locator(".relay-sidebar");
    await page.goto(`/${workspace}/overview`);

    for (const [label, title] of pages) {
      await test.step(title, async () => {
        if (width < 640) await page.getByRole("button", { name: "Меню", exact: true }).click();
        const item = sidebar.getByRole("link", { name: label, exact: true });
        await item.click();
        const headings = page.getByRole("main").getByRole("heading", { level: 1 });
        await expect(headings).toHaveCount(1);
        await expect(headings).toHaveAccessibleName(title);
        await expect(headings).toHaveCSS("clip-path", wide && label === title ? "inset(50%)" : "none");
        if (wide) await expect(item.locator("span")).toBeVisible();
        else await expect(sidebar.locator('[aria-current="page"] > span')).toBeHidden();

        const fits = await headings.evaluate(heading => {
          const header = heading.closest("header")!;
          const tools = document.querySelector(".hosted-tools")!.getBoundingClientRect();
          const headerBox = header.getBoundingClientRect();
          return headerBox.bottom >= tools.bottom && parseFloat(getComputedStyle(header).borderBlockEndWidth) > 0
            && [...header.querySelectorAll("a, button")].every(action => {
              const box = action.getBoundingClientRect();
              return box.bottom <= tools.top || box.top >= tools.bottom || box.right <= tools.left;
            });
        });
        expect(fits).toBe(true);

        if (wide && (label === "Пул" || label === "API-ключи")) {
          await sidebar.getByRole("button", { name: "Свернуть меню", exact: true }).click();
          await expect(item.locator("span")).toBeHidden();
          await expect(headings).toHaveCSS("clip-path", "none");
          await sidebar.getByRole("button", { name: "Развернуть меню", exact: true }).click();
          await expect(headings).toHaveCSS("clip-path", "inset(50%)");
        }
      });
    }
    expect([...missing]).toEqual([]);
  });
}
