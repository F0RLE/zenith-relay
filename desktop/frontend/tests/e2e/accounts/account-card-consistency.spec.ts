import { expect, test, type Locator } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";

async function cardStyles(card: Locator) {
  return card.evaluate((element) => {
    const read = (selector: string, properties: string[]) => {
      const node = element.querySelector(selector);
      if (!node) throw new Error(`Missing card element: ${selector}`);
      const style = getComputedStyle(node);
      return Object.fromEntries(properties.map((property) => [property, style.getPropertyValue(property)]));
    };
    const text = ["font-family", "font-size", "font-weight", "line-height"];
    return {
      indicator: read(".connection-card-indicator", ["width", "height", "border-inline-end-width"]),
      identity: read(".connection-card-identity", ["padding", "row-gap"]),
      name: read(".connection-card-identity > strong", text),
      selection: read(".connection-card-controls input", ["width", "height"]),
      quota: read(".compact-quota-layout", ["min-height", "padding"]),
      stack: read(".quota-stack", ["row-gap", "column-gap"]),
      meter: read(".quota-meter", ["padding", "row-gap"]),
      label: read(".quota-meter-heading > span", text),
      value: read(".quota-meter-heading > strong", text),
      reset: read(".quota-meter-heading small", text),
      track: read(".quota-track", ["height", "margin-top"]),
      expiry: read(".account-token-expiry", [...text, "padding", "margin"]),
      subscription: read(".account-subscription-line", [...text, "padding", "margin"]),
      economicsLabel: read(".account-value-strip dt", text),
      economicsValue: read(".account-value-strip dd", text),
      footer: read(".account-card-footer, .pool-member-card-footer", ["min-height", "padding"]),
    };
  });
}

test("connection cards share their frame but fit the actions and content of each resource", async ({ page }, info) => {
  await page.setViewportSize({ width: 1160, height: 900 });
  await installTauriMock(page, { locale: "ru", theme: "dark", populated: true, accountCount: 1,
    accountOAuthClientKind: "siwc", quotaAvailable: true, proxyCount: 0 });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const card = page.locator(".account-card:visible").first();
  async function capture(kind: string, count: number) {
    await expect(card.locator(".account-card-actions > *")).toHaveCount(count);
    await expect(card).toHaveCSS("border-radius", "12px");
    await expect(card.locator(".connection-card-indicator")).toHaveCSS("width", "46px");
    const layout = await card.evaluate(element => {
      const box = element.getBoundingClientRect();
      const actions = [...element.querySelectorAll("footer button")].map(button => button.getBoundingClientRect());
      return {
        fits: element.scrollWidth <= element.clientWidth && actions.every(action =>
          Math.abs(action.width - (box.width - 2) / actions.length) < 1 && action.height >= 44),
        edge: getComputedStyle(element).borderTopColor,
        footer: element.querySelector("footer")!.getBoundingClientRect().height,
      };
    });
    expect(layout.fits).toBe(true);
    await page.mouse.move(1, 1);
    await card.screenshot({ path: info.outputPath(`${kind}.png`), animations: "disabled" });
    return layout;
  }
  const frame = await capture("account", 3);
  const edit = card.locator("footer button").last();
  const surface = await edit.evaluate(el => getComputedStyle(el).backgroundColor);
  await edit.hover();
  await expect(edit).not.toHaveCSS("background-color", surface);
  await page.setViewportSize({ width: 320, height: 900 });
  await card.screenshot({ path: info.outputPath("narrow-account.png") });
  const payback = card.locator(".account-value-strip dt").last();
  await expect(payback).toHaveText("Окупаемость");
  expect(await payback.evaluate(el => el.scrollWidth <= el.clientWidth
    && el.scrollHeight <= parseFloat(getComputedStyle(el).lineHeight))).toBe(true);
  expect(await card.locator(".account-subscription-line span, .quota-meter-heading small, .account-value-strip dd")
    .evaluateAll(items => items.every(el => el.scrollWidth <= el.clientWidth))).toBe(true);
  await page.setViewportSize({ width: 1160, height: 900 });
  await page.getByRole("tab", { name: "Источники API", exact: true }).click();
  expect(await capture("api", 3)).toEqual(frame);
  await page.getByRole("tab", { name: "Прокси", exact: true }).click();
  await page.getByRole("button", { name: "Импортировать", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Каждый прокси с новой строки").fill("http://203.0.113.242:50100");
  await dialog.getByRole("button", { name: /Импортировать.*1/ }).click();
  await dialog.getByRole("button", { name: "Готово", exact: true }).click();
  const host = card.locator(".proxy-address-host");
  await expect(host).toHaveText("203.0.113.242");
  await expect(card.locator(".proxy-address-port")).toHaveText(":50100");
  expect(await capture("proxy", 3)).toEqual(frame);
  for (const width of [1160, 320]) {
    await page.setViewportSize({ width, height: 900 });
    if (width === 320) await card.screenshot({ path: info.outputPath("narrow.png") });
    const size = await host.evaluate(el => ({
      host: el.scrollWidth, available: el.clientWidth,
      top: el.getBoundingClientRect().top, portTop: el.nextElementSibling!.getBoundingClientRect().top,
    }));
    expect(size.host).toBeLessThanOrEqual(size.available);
    expect(size.top).toBe(size.portTop);
  }
  await page.setViewportSize({ width: 1160, height: 900 });
  await page.getByRole("tab", { name: "Учётные записи", exact: true }).click();
  await card.getByRole("checkbox").check();
  await page.getByRole("button", { name: "Удалить выбранные записи", exact: true }).click();
  await page.getByRole("tab", { name: "Корзина", exact: true }).click();
  expect(await capture("trash", 2)).toEqual(frame);
  await expect(card.locator("header + footer")).toBeVisible();
  await expect(card.locator("header")).toHaveCSS("border-bottom-width", "0px");
});

for (const locale of ["ru", "en"] as const) {
  for (const theme of ["dark", "light"] as const) {
    for (const width of [1160, 390]) {
      test(`connection account cards match pool typography and spacing: ${locale} ${theme} ${width}`, async ({ page }, testInfo) => {
        const now = Date.UTC(2026, 9, 25, 12);
        await page.setViewportSize({ width, height: 900 });
        await page.clock.setFixedTime(now);
        await installTauriMock(page, {
          locale, theme, populated: true, accountCount: 1,
          accountOAuthClientKind: "excel_bps", subscriptionExpiresInMs: 28 * 86_400_000,
          accountCredentialDiagnostics: {
            status: "not_expired", expiresAtMs: now + 10 * 86_400_000,
            hasRefreshToken: true, recovery: "none",
          },
        });
        await page.goto("/");
        await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
        const connection = page.locator(".account-card").first();
        await expect(connection.locator(".account-value-strip")).toBeVisible();
        await expect(connection.locator(".connection-card-indicator")).toHaveCSS("width", "46px");
        const controlSize = width <= 639 ? "44px" : "40px";
        await expect(connection.getByRole("checkbox")).toHaveCSS("width", controlSize);
        await expect(connection.locator(".connection-card-controls summary")).toHaveCSS("width", controlSize);
        const styles = await cardStyles(connection);
        expect(await connection.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
        await page.screenshot({ path: testInfo.outputPath("connections.png"), animations: "disabled" });
        await page.getByRole("button", { name: locale === "ru" ? "Пул" : "Pool", exact: true }).click();
        const pool = page.locator('.pool-member-card[data-member-kind="account"]').first();
        await expect(pool.locator(".account-value-strip")).toBeVisible();
        expect(await pool.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
        await page.screenshot({ path: testInfo.outputPath("pool.png"), animations: "disabled" });
        expect(styles).toEqual(await cardStyles(pool));
      });
    }
  }
}
