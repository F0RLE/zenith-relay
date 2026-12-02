import { expect, test } from "@playwright/test";
import type { Locator } from "@playwright/test";
import { keyMenu } from "./key-actions";

async function material(control: Locator) {
  return control.evaluate(element => {
    const style = getComputedStyle(element);
    return { font: style.fontFamily, color: style.color, background: style.backgroundColor, border: style.borderTopColor, radius: style.borderRadius, shadow: style.boxShadow, transition: style.transitionDuration };
  });
}

test("Hosted key actions align with utilities without crowding", async ({ page }) => {
  await page.goto("/app/keys");
  const create = page.getByRole("button", { name: "Создать ключ", exact: true });
  await expect(create).toBeVisible();
  const action = (await create.boundingBox())!;
  const tools = (await page.locator(".hosted-tools").boundingBox())!;
  const title = (await page.getByRole("heading", { name: "API-ключи", level: 1 }).boundingBox())!;
  expect(action.height).toBe(page.viewportSize()!.width >= 640 ? 40 : 44);
  for (const control of await page.locator(".hosted-tools > button:visible").all()) {
    const box = (await control.boundingBox())!;
    expect(box.height).toBe(action.height);
    expect(box.y).toBe(tools.y + (page.viewportSize()!.width >= 640 ? 0 : 12));
  }
  if (page.viewportSize()!.width >= 640) {
    expect(tools.x - action.x - action.width).toBeGreaterThanOrEqual(16);
    expect(action.y + action.height > tools.y && tools.y + tools.height > action.y).toBe(true);
  } else {
    expect(action.y - tools.y - tools.height).toBeGreaterThanOrEqual(16);
    expect(action.x).toBe(title.x);
    expect(action.y - title.y - title.height).toBeGreaterThanOrEqual(16);
  }
  expect(action.x >= title.x + title.width + 16 || action.y >= title.y + title.height).toBe(true);
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
  await create.click();
  await expect(page.getByRole("form", { name: "Создать ключ", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(create).toBeFocused();
});

test("customer keys, usage and models center only their titles on phones", async ({ page }) => {
  const mobile = page.viewportSize()!.width < 640;
  for (const path of ["/app/keys", "/app/usage", "/app/models", "/admin/usage"]) {
    await page.goto(path);
    const title = page.locator("#hosted-content").getByRole("heading", { level: 1 });
    await expect(title).toBeVisible();
    if (!mobile || path.startsWith("/admin")) {
      await expect(title).not.toHaveCSS("text-align", "center");
      continue;
    }
    await page.evaluate(() => document.fonts.ready);
    const offset = await title.evaluate(element => {
      const range = document.createRange();
      range.selectNodeContents(element);
      const text = range.getBoundingClientRect();
      const frame = element.closest(".relay-page")!.getBoundingClientRect();
      return (text.left + text.right - frame.left - frame.right) / 2;
    });
    expect(Math.abs(offset), path).toBeLessThan(1);
  }
});

test("Hosted shares the landing type and soft action material", async ({ page }, testInfo) => {
  await page.goto("/app/billing");
  const topUp = page.getByRole("button", { name: "Пополнить на $25", exact: true });
  await expect(topUp).toBeVisible();
  const primary = await material(topUp);
  expect(primary.font).toContain("Golos Text");
  expect(primary.radius).toBe("8px");
  expect(primary.shadow).toBe("none");
  expect(primary.background).toBe("rgb(245, 246, 242)");
  expect(primary.color).toBe("rgb(18, 60, 44)");
  await expect(page.locator(".balance-panel")).toHaveCSS("border-radius", "16px");
  await expect(page.locator(".balance-panel strong")).toHaveText("$42,80");
  await page.screenshot({ path: testInfo.outputPath("branded-billing.png") });
  await expect(page.getByRole("spinbutton", { name: "Сумма, USD", exact: true })).toHaveValue("25");
  await topUp.click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const operation = page.getByRole("region", { name: "Платёжные операции", exact: true }).locator("tbody tr").first();
  await expect(operation).toContainText("+$25,00");
  await expect(operation.getByRole("button")).toHaveCount(0);
  const setup = page.getByRole("button", { name: "Настроить 2FA", exact: true });
  await setup.click();
  const dialog = page.getByRole("dialog");
  const close = dialog.getByRole("button", { name: "Закрыть", exact: true });
  await expect(dialog).toBeVisible();
  const secondary = await material(close);
  expect(secondary.font).toBe(primary.font);
  expect(secondary.radius).toBe("8px");
  expect(secondary.shadow).toBe("none");
  expect(secondary.background).toBe("rgba(0, 0, 0, 0)");
  await expect(dialog).toHaveCSS("border-radius", "16px");
  await page.screenshot({ path: testInfo.outputPath("branded-account-dialog.png") });
  await page.keyboard.press("Escape");
  await expect(setup).toBeFocused();
});

test("Hosted actions support a quiet press, visible keyboard focus and reduced motion", async ({ page }) => {
  await page.goto("/app/billing");
  const topUp = page.getByRole("button", { name: /^Пополнить(?: на \$|$)/ });
  await topUp.hover();
  await expect(topUp).toHaveCSS("transform", "none");
  await expect(topUp).toHaveCSS("box-shadow", "none");
  await page.mouse.down();
  await expect(topUp).toHaveCSS("transform", "matrix(1, 0, 0, 1, 0, 1)");
  await expect(topUp).toHaveCSS("box-shadow", "none");
  await page.mouse.up();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(topUp).toBeDisabled();
  await page.getByRole("button", { name: "$25", exact: true }).click();
  await page.mouse.move(0, 0);
  await page.keyboard.press("Tab");
  await topUp.focus();
  await expect(topUp).toBeFocused();
  await expect(topUp).toHaveCSS("outline-style", "solid");
  await expect(topUp).toHaveCSS("outline-offset", "-4px");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await topUp.hover();
  await expect(topUp).toHaveCSS("transform", "none");
  await expect(topUp).toHaveCSS("transition-duration", "0s");
  await page.mouse.down();
  await expect(topUp).toHaveCSS("transform", "none");
  await expect(topUp).toHaveCSS("box-shadow", "none");
  await page.mouse.up();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(topUp).toBeDisabled();
});

test("shared Hosted design preserves route layouts and semantic states", async ({ page }, testInfo) => {
  for (const [path, title, surface, radius] of [
    ["/app/overview", "Обзор", ".overview-chart.tokens", "16px"],
    ["/app/usage", "Использование", ".usage-overview", "16px"],
    ["/app/keys", "API-ключи", ".key-row", "0px"],
    ["/admin/connections", "Подключения", ".owner-resource-card", "12px"],
    ["/admin/pools", "Пул", ".owner-resource-card", "12px"],
  ]) {
    await page.goto(path!);
    await expect(page.getByRole("heading", { name: title!, level: 1, exact: true })).toBeVisible();
    await expect(page.locator(surface!).first()).toHaveCSS("border-radius", radius!);
    expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    if (path === "/app/usage") {
      await expect(page.locator('.usage-filters [data-icon="close"]')).toHaveCount(0);
      await expect(page.locator(".pagination .icon-button:disabled").first()).toHaveCSS("box-shadow", "none");
      await page.screenshot({ path: testInfo.outputPath("branded-usage.png") });
    }
    if (path === "/app/keys") {
      await keyMenu(page.getByRole("row", { name: "Editor", exact: true })).click();
      const revoke = page.getByRole("menuitem", { name: "Отозвать", exact: true });
      await expect(revoke).toHaveCSS("color-scheme", "dark");
      await expect(revoke).toHaveCSS("color", "rgb(255, 168, 164)");
    }
  }
});

test("sidebar retains pine navigation and cream selection in both themes", async ({ page }) => {
  await page.goto("/app/overview");
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  const app = page.locator(".hosted-app");
  const sidebar = page.locator(".relay-sidebar");
  const selected = sidebar.locator('button[aria-current="page"]');
  for (let pass = 0; pass < 2; pass++) {
    const dark = await app.getAttribute("data-theme") === "dark";
    await expect(sidebar).toHaveCSS("background-color", dark ? "rgb(23, 63, 50)" : "rgb(22, 76, 60)");
    await expect(selected).toHaveCSS("background-color", "rgb(240, 242, 220)");
    await expect(selected).toHaveCSS("color", "rgb(22, 76, 60)");
    if (pass === 0) {
      await page.getByRole("button", { name: dark ? "Светлая тема" : "Тёмная тема", exact: true }).click();
      await expect(app).toHaveAttribute("data-theme", dark ? "light" : "dark");
    }
  }
});

test("chart and usage summaries group data without oversized or detached metrics", async ({ page }) => {
  for (const [path, selector, valueSelector] of [
    ["/app/overview", ".overview-chart.requests:visible", ".overview-chart.requests:visible .overview-chart-summary"],
    ["/app/usage", ".usage-overview:visible", ".usage-overview:visible .usage-metrics strong"],
  ]) {
    await page.goto(path!);
    const summary = page.locator(selector!);
    await expect(summary).toBeVisible();
    await expect(summary).toHaveCSS("border-radius", "16px");
    await page.evaluate(() => document.fonts.ready);
    expect(await page.locator(valueSelector!).evaluateAll(values => values.every(value => {
      const bounds = value.getBoundingClientRect();
      const cell = value.closest(".usage-metric, .hosted-chart-header")!;
      return value.scrollWidth <= value.clientWidth
        && bounds.left >= cell.getBoundingClientRect().left
        && bounds.right <= cell.getBoundingClientRect().right;
    }))).toBe(true);
    if (path === "/app/usage") {
      await expect(summary.locator(".usage-metrics strong").last()).toHaveText("$0,041544");
      await expect(summary.locator(".usage-secondary-metrics")).toHaveCSS("border-radius", "0px");
      const bounds = (await summary.boundingBox())!;
      const details = (await summary.locator(".usage-overview-details").boundingBox())!;
      expect(details.y + details.height).toBeLessThanOrEqual(bounds.y + bounds.height);
      if (bounds.width >= 1000) expect(bounds.height).toBeLessThanOrEqual(180);
    }
  }
});
