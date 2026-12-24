import { expect, test } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";

const navigation = [
  ["overview", "Overview", "Обзор"],
  ["connections", "Connections", "Подключения"],
  ["pool", "Pool", "Пул"],
  ["integrations", "Access", "Доступ"],
  ["usage", "Usage", "Использование"],
  ["profiles", "Recovery", "Восстановление"],
  ["settings", "Settings", "Настройки"],
  ["help", "Help", "Помощь"],
] as const;

for (const [width, theme, locale] of [[1420, "dark", "ru"], [840, "light", "ru"], [540, "light", "en"]] as const) {
  test(`Desktop tabs share the Overview toolbar at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 820 });
    await installTauriMock(page, { locale, mode: "local", theme, populated: true });
    await page.goto("/");

    const sidebar = page.locator(".relay-sidebar");
    const header = page.locator(".relay-page > .relay-page-header");
    await expect(header.getByRole("heading", { level: 1 })).toBeAttached();
    const geometry = () => header.evaluate(element => {
      const { top, height } = element.getBoundingClientRect();
      return { top, height };
    });
    const overview = await geometry();
    const divider = await header.evaluate(element => getComputedStyle(element).borderBottomColor);

    for (const [id, en, ru] of navigation) {
      const title = locale === "ru" ? ru : en;
      await test.step(title, async () => {
        const link = sidebar.getByRole("button", { name: title, exact: true });
        await link.click();
        await expect(link).toHaveAttribute("aria-current", "page");
        const expanded = width >= 1024;
        if (expanded) await expect(link.locator("span")).toBeVisible();
        else await expect(link.locator("span")).toBeHidden();
        if (id === "help") {
          // The guide owns its heading instead of a separate workspace toolbar.
          await expect(page.locator(".help-page").getByRole("heading", { name: title, level: 1, exact: true })).toBeAttached();
          await expect(page.locator(".help-document h1")).toBeVisible();
          await expect(header).toHaveCount(0);
          return;
        }
        const heading = header.getByRole("heading", { name: title, level: 1, exact: true });
        await expect(heading).toHaveCSS("clip-path", expanded ? "inset(50%)" : "none");
        if (id === "settings" && width >= 1024) {
          await expect(header).toHaveCSS("height", "0px");
          return;
        }

        const toolbar = id === "integrations" ? page.locator(".gateway-page") : header;
        await expect(toolbar).toHaveCSS("border-bottom-width", "1px");
        await expect(toolbar).toHaveCSS("border-bottom-color", divider);
        expect(await header.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
        await expect.poll(async () => (await geometry()).top).toBe(overview.top);
        if (id === "integrations") {
          await expect(header).toHaveCSS("border-bottom-width", "0px");
          const box = (await toolbar.boundingBox())!;
          expect(box.y + box.height).toBeCloseTo((await page.locator(".application-workspace").boundingBox())!.y, 0);
        } else if (expanded) await expect.poll(geometry).toEqual(overview);
      });
    }
  });
}
