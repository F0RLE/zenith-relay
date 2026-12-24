import { expect, test, type Page } from "../../support/bun-playwright";
import type { Locator } from "@playwright/test";
import { installTauriMock } from "../tauri-mock";
import { checkProxyAddress, checkProxyGrid } from "@shared/test-fixtures/proxyCard";

function finishSpeed(page: Page, index: number) {
  return page.evaluate(id => (window as unknown as {
    __TAURI_TEST_FINISH_PROXY_SPEED__: (proxyId: string) => boolean;
  }).__TAURI_TEST_FINISH_PROXY_SPEED__(id), `proxy_synthetic_${index}`);
}

async function launch(page: Page, trigger: Locator) {
  await trigger.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: /^(Начать замер|В очередь|Start test|Queue test)$/ }).click();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
}

for (const locale of ["en", "ru"] as const) {
  for (const width of [1160, 360]) {
    test(`proxy cards preserve their header and action strip with four middle metrics: ${locale} ${width}`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 900 });
      await installTauriMock(page, { locale, theme: locale === "ru" ? "dark" : "light", populated: true, proxyCount: 2, deferProxySpeed: true });
      await page.goto("/");
      await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
      await page.getByRole("tab", { name: locale === "ru" ? "Прокси" : "Proxies", exact: true }).click();
      const row = page.locator(".proxy-storage-row").first();
      const actions = row.locator(".account-card-footer");
      const buttons = actions.getByRole("button");
      const speed = row.getByRole("button", { name: locale === "ru" ? "Тест скорости" : "Test speed", exact: true });
      await expect(buttons).toHaveCount(3);
      await expect(buttons.nth(0)).toHaveAccessibleName(locale === "ru" ? "Проверить прокси" : "Test proxy");
      expect(await buttons.nth(1).getAttribute("class")).toContain("proxy-speed-test");
      await expect(buttons.nth(2)).toHaveAccessibleName(locale === "ru" ? "Управлять привязанными аккаунтами" : "Manage assigned accounts");
      await expect(row.locator(".account-kind-icon")).toBeVisible();
      await expect(row.getByRole("checkbox")).toBeVisible();
      for (const button of await buttons.all()) {
        await expect(button).toHaveText("");
      }
      const initialWidths = await buttons.evaluateAll((elements) => elements.map((element) => element.getBoundingClientRect().width));
      expect(Math.max(...initialWidths) - Math.min(...initialWidths)).toBeLessThanOrEqual(1);
      await expect(row.locator(".proxy-speed-value")).toHaveText("—");
      await expect(row.getByText("http://proxy-1.example.test:10000", { exact: true })).toHaveCount(1);
      await checkProxyAddress(row, "http://proxy-1.example.test:10000", expect);
      await expect(row).not.toContainText("203.0.113.42");
      await row.locator(".account-row-menu summary").click();
      await page.getByRole("menuitem", { name: locale === "ru" ? "Название прокси" : "Rename proxy", exact: true }).click();
      await page.getByRole("textbox", { name: locale === "ru" ? "Название" : "Proxy name", exact: true }).fill(locale === "ru" ? "Рабочий прокси" : "Work proxy");
      await page.getByRole("button", { name: locale === "ru" ? "Сохранить" : "Save", exact: true }).click();
      await expect(page.getByRole("dialog")).toHaveCount(0);
      await expect(row.locator(".account-identity > strong")).toHaveText(locale === "ru" ? "Рабочий прокси" : "Work proxy");
      await expect(row.getByText("http://proxy-1.example.test:10000", { exact: true })).toHaveCount(1);
      await checkProxyAddress(row, "http://proxy-1.example.test:10000", expect);
      const measurements = () => page.evaluate(() => (window as unknown as {
        __TAURI_TEST_INVOKES__: Array<{ command: string; args: unknown }>;
      }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "test_local_stored_proxy_speed"));
      expect(await measurements()).toHaveLength(0);
      await speed.hover();
      await expect(page.getByRole("tooltip")).toHaveText(locale === "ru" ? "Тест скорости" : "Test speed");
      const before = await actions.boundingBox();
      await speed.click();
      await expect(page.getByRole("dialog")).toBeVisible();
      expect(await measurements()).toHaveLength(0);
      await page.getByRole("button", { name: locale === "ru" ? "Начать замер" : "Start test" }).click();
      await page.keyboard.press("Escape");
      await expect(speed).toHaveAttribute("data-state", "pending");
      await speed.dispatchEvent("click");
      await expect(page.getByRole("button", { name: locale === "ru" ? "Остановить" : "Stop", exact: true })).toBeVisible();
      await page.keyboard.press("Escape");
      expect(await finishSpeed(page, 1)).toBe(true);
      await expect(speed).toHaveAttribute("data-state", "success");
      expect(await measurements()).toEqual([expect.objectContaining({ args: {
        proxyId: "proxy_synthetic_1", runId: expect.stringMatching(/^[\da-f-]{36}$/), limitMb: 100, onProgress: expect.stringMatching(/^__CHANNEL__:/),
      } })]);
      await speed.hover();
      await expect(page.getByRole("tooltip")).toHaveText(locale === "ru" ? "25,4 Мбит/с" : "25.4 Mbps");
      await expect(row.locator(".proxy-speed-value > span")).toHaveText(locale === "ru" ? "25,4 Мбит/с" : "25.4 Mbps");
      await expect(row.locator(".proxy-speed-value > small")).toContainText("+315");
      const accounts = row.locator(".proxy-card-accounts");
      await expect(accounts).toHaveText(/^\d+$/);
      await accounts.hover();
      await expect(page.getByRole("tooltip")).toHaveText(locale === "ru" ? "Аккаунты" : "Accounts");
      await page.mouse.move(0, 0);
      const card = (await row.boundingBox())!;
      const header = (await row.locator(".account-card-main").boundingBox())!;
      const middle = (await row.locator(".proxy-card-details").boundingBox())!;
      const location = (await row.locator(".proxy-card-location").boundingBox())!;
      const ping = (await row.locator(".proxy-card-latency").boundingBox())!;
      const speedBox = (await row.locator(".proxy-speed-value").boundingBox())!;
      const accountsBox = (await accounts.boundingBox())!;
      const cells = row.locator(".proxy-card-location, .proxy-card-latency, .proxy-speed-value, .proxy-card-accounts");
      await checkProxyGrid(cells, expect);
      expect(Math.abs(middle.x + middle.width / 2 - card.x - card.width / 2)).toBeLessThanOrEqual(1);
      expect(location.y).toBeGreaterThanOrEqual(header.y + header.height);
      expect(ping.y).toBeGreaterThanOrEqual(header.y + header.height);
      expect(location.x).toBeLessThan(ping.x);
      expect(speedBox.y).toBeGreaterThan(location.y);
      expect(accountsBox.y).toBeGreaterThan(ping.y);
      expect(speedBox.x).toBeLessThan(accountsBox.x);
      expect(Math.abs(speedBox.y + speedBox.height / 2 - accountsBox.y - accountsBox.height / 2)).toBeLessThanOrEqual(1);
      expect((await actions.boundingBox())!.y).toBeGreaterThanOrEqual(middle.y + middle.height);
      expect((await actions.boundingBox())!.height).toBe(before!.height);
      expect(await row.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
      await page.screenshot({ path: testInfo.outputPath(`proxy-speed-${locale}-${width}.png`) });
      await buttons.nth(2).click();
      await expect(page.getByRole("dialog")).toBeVisible();
    });
  }
}

test("only the centered loader moves during a proxy speed measurement", async ({ page }, testInfo) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await installTauriMock(page, { locale: "ru", theme: "light", populated: true, proxyCount: 1, deferProxySpeed: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("tab", { name: "Прокси", exact: true }).click();
  const card = page.locator(".proxy-storage-row");
  const speed = card.getByRole("button", { name: "Тест скорости" });
  const gauge = speed.locator('[data-icon="speed"]');
  await expect(gauge).toBeVisible();
  const initial = await speed.boundingBox();
  await launch(page, speed);
  await page.mouse.move(0, 0);
  await expect(card.locator(".proxy-speed-value")).toHaveText("Измеряем…");
  await expect(speed).toBeEnabled();
  await expect(speed).toHaveAttribute("aria-busy", "true");
  await expect(speed).toHaveCSS("opacity", "1");
  await expect(gauge).toHaveCount(0);
  const loader = speed.locator("svg.spin");
  await expect(loader).toBeVisible();
  expect(await speed.boundingBox()).toEqual(initial);
  const offsets = await loader.evaluate(icon => {
    const [spin] = icon.getAnimations();
    if (!spin) throw new Error("Expected an active measurement animation");
    spin.pause();
    const duration = Number(spin.effect!.getTiming().duration);
    const button = icon.closest("button")!.getBoundingClientRect();
    return [0, 0.125, 0.25, 0.5, 0.75].map(phase => {
      spin.currentTime = phase * duration;
      const box = icon.getBoundingClientRect();
      return Math.hypot(box.x + box.width / 2 - button.x - button.width / 2, box.y + box.height / 2 - button.y - button.height / 2);
    });
  });
  expect(Math.max(...offsets)).toBeLessThan(1);
  await card.screenshot({ path: testInfo.outputPath("proxy-measuring.png") });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect(loader).toHaveCSS("animation-name", "none");
  expect(await finishSpeed(page, 1)).toBe(true);
  await expect(card.locator(".proxy-speed-value > span")).toHaveText("25,4 Мбит/с");
  await expect(gauge).toBeVisible();
  await expect(speed).toBeEnabled();
  await expect(speed).toHaveAttribute("aria-busy", "false");
});

for (const [proxySpeedError, message] of [
  ["proxy_check_timeout", "Время ожидания истекло"],
  ["proxy_check_rejected", "Сервис не принял запрос"],
] as const) {
  test(`a failed speed test shows only measured data and can be retried: ${proxySpeedError}`, async ({ page }, info) => {
    await installTauriMock(page, { locale: "ru", theme: "dark", populated: true, proxyCount: 1, proxySpeedError });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("tab", { name: "Прокси", exact: true }).click();
    const row = page.locator(".proxy-storage-row").first();
    const speed = row.getByRole("button", { name: "Тест скорости", exact: true });
    await launch(page, speed);
    await expect(speed).toHaveAttribute("data-state", "error");
    await expect(speed.locator('[data-icon="speed"]')).toHaveCSS("animation-name", "none");
    await expect(row.locator(".proxy-speed-value")).not.toBeEmpty();
    await speed.focus();
    await expect(page.getByRole("tooltip")).toContainText(message);
    await expect(row).not.toContainText(message);
    await expect(row).not.toContainText("0 Мбит/с");
    await speed.click();
    const dialog = page.getByRole("dialog");
    const panel = dialog.getByRole("tabpanel");
    await expect(panel).toContainText(message);
    await expect(panel.locator(".proxy-plot")).toHaveCount(0);
    await expect(panel).not.toContainText(/0 МБ|0 с|→/);
    if (proxySpeedError === "proxy_check_rejected") await expect(panel).toContainText("138 мс");
    else await expect(panel).not.toContainText("мс");
    const retry = dialog.getByRole("button", { name: "Повторить", exact: true });
    await expect(retry).toBeEnabled();
    await dialog.screenshot({ path: info.outputPath(`${proxySpeedError}.png`) });
    await retry.click();
    await expect(panel).toContainText(message);
    const count = await page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string }>;
    }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "test_local_stored_proxy_speed").length);
    expect(count).toBe(2);
  });
}

for (const locale of ["en", "ru"] as const) {
  test(`speed tests queue across cards in click order without overlapping: ${locale}`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await installTauriMock(page, { locale, theme: "dark", populated: true, proxyCount: 3, deferProxySpeed: true });
    await page.goto("/");
    await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
    await page.getByRole("tab", { name: locale === "ru" ? "Прокси" : "Proxies", exact: true }).click();
    const cards = page.locator(".proxy-storage-row");
    const controls = cards.locator(".proxy-speed-test");
    await launch(page, controls.nth(0));
    await expect(controls.nth(0)).toHaveAttribute("data-state", "pending");
    await launch(page, controls.nth(1));
    await launch(page, controls.nth(2));
    await expect(controls.nth(1)).toHaveAttribute("data-state", "queued");
    await expect(controls.nth(2)).toHaveAttribute("data-state", "queued");
    await expect(controls.nth(1).locator('[data-icon="speed"]')).toHaveCSS("animation-name", "none");
    await expect(cards.nth(1).locator(".proxy-speed-value")).toHaveText(locale === "ru" ? "В очереди…" : "Queued…");
    await controls.nth(1).click();
    await expect(page.getByRole("button", { name: locale === "ru" ? "Убрать из очереди" : "Remove from queue" })).toBeVisible();
    await page.keyboard.press("Escape");
    await page.screenshot({ path: testInfo.outputPath(`proxy-speed-queue-${locale}.png`) });
    expect(await finishSpeed(page, 2)).toBe(false);
    expect(await finishSpeed(page, 1)).toBe(true);
    await expect(controls.nth(0)).toHaveAttribute("data-state", "success");
    await expect(controls.nth(1)).toHaveAttribute("data-state", "pending");
    await expect(controls.nth(1).locator("svg.spin")).toBeVisible();
    await expect(controls.nth(2)).toHaveAttribute("data-state", "queued");
    expect(await finishSpeed(page, 2)).toBe(true);
    await expect(controls.nth(1)).toHaveAttribute("data-state", "success");
    await expect(controls.nth(2)).toHaveAttribute("data-state", "pending");
    expect(await finishSpeed(page, 3)).toBe(true);
    await expect(controls.nth(2)).toHaveAttribute("data-state", "success");
    const ids = await page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { proxyId: string } }>;
    }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "test_local_stored_proxy_speed").map((call) => call.args.proxyId));
    expect(ids).toEqual(["proxy_synthetic_1", "proxy_synthetic_2", "proxy_synthetic_3"]);
    await expect(cards.locator('.proxy-speed-value[data-state="error"]')).toHaveCount(0);
  });
}

test("manual diagnostics: measurements, comparison, IP sources, consent, history and focus", async ({ page }, info) => {
  await installTauriMock(page, { locale: "ru", theme: "dark", populated: true, proxyCount: 2 });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("tab", { name: "Прокси", exact: true }).click();
  const cards = page.locator(".proxy-storage-row");
  const dialog = page.getByRole("dialog");
  const tab = (name: string) => dialog.getByRole("tab", { name, exact: true });
  const start = dialog.getByRole("button", { name: "Начать замер" });
  const calls = (name: string) => page.evaluate(command => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === command).map(call => call.args), name);
  const trigger = cards.first().locator(".proxy-speed-test");
  await trigger.click();
  await expect(tab("Скорость")).toBeFocused();
  await expect(dialog.locator(".proxy-plot")).toHaveCount(0);
  await dialog.screenshot({ path: info.outputPath("ready.png") });
  await start.click();
  await expect(dialog.locator(".proxy-metric").first()).toContainText("25,4");
  await dialog.locator(".proxy-selector button").click();
  await page.getByRole("option", { name: /proxy-2/ }).click();
  await dialog.locator(".proxy-limit button").click();
  await page.getByRole("option", { name: "250 МБ", exact: true }).click();
  await start.click();
  await dialog.locator(".proxy-compare button").click();
  await page.getByRole("option", { name: /proxy-1/ }).click();
  await expect(dialog.locator("polyline.proxy-secondary")).toHaveCount(2);
  await dialog.screenshot({ path: info.outputPath("comparison.png") });
  await dialog.getByRole("button", { name: "Убрать сравнение" }).click();
  await expect(dialog.locator("polyline.proxy-secondary")).toHaveCount(0);
  await tab("История").click();
  await expect(dialog.locator(".proxy-check-bars span")).toHaveCount(1);
  await dialog.screenshot({ path: info.outputPath("history.png") });
  await dialog.locator(".proxy-record").click();
  await expect(tab("Скорость")).toHaveAttribute("aria-selected", "true");
  expect(await calls("test_local_stored_proxy_speed")).toMatchObject([{ limitMb: 100 }, { limitMb: 250 }]);
  await tab("Сеть и IP").click();
  await expect(dialog).toContainText("AS64500");
  await expect(dialog).toContainText("Europe/Amsterdam");
  expect(await calls("check_local_stored_proxy")).toHaveLength(0);
  await dialog.screenshot({ path: info.outputPath("network.png") });
  await page.keyboard.press("ArrowRight");
  await expect(tab("Репутация")).toHaveAttribute("aria-selected", "true");
  await expect(tab("Репутация")).toBeFocused();
  const focusEdge = await tab("Репутация").evaluate(el => {
    const { outlineOffset, outlineWidth } = getComputedStyle(el);
    return parseFloat(outlineOffset) + parseFloat(outlineWidth);
  });
  expect(focusEdge).toBeLessThanOrEqual(0);
  const run = dialog.getByRole("button", { name: "Запустить проверку" });
  await dialog.getByRole("button", { name: /Проверить: Spamhaus/ }).click();
  expect(await calls("check_local_proxy_reputation")).toHaveLength(0);
  await run.click();
  await expect(dialog).toContainText("Диапазона нет в списке");
  await dialog.getByRole("button", { name: "Проверить: AbuseIPDB" }).click();
  await dialog.getByLabel("Ключ API AbuseIPDB", { exact: true }).fill("empty-fixture");
  await run.click();
  await expect(dialog).toContainText("За 30 дней жалоб нет");
  await expect(dialog).not.toContainText("авторов: 0");
  await dialog.getByRole("button", { name: /Проверить: CrowdSec/ }).click();
  await expect(dialog).toContainText("ключ Community бесплатный");
  await expect(dialog.locator("input")).toHaveValue("");
  await expect(run).toBeDisabled();
  const keyBox = (await dialog.locator("input").boundingBox())!;
  const submitBox = (await run.boundingBox())!;
  expect(keyBox.x + keyBox.width).toBeLessThan(submitBox.x);
  expect(Math.abs(keyBox.y - submitBox.y)).toBeLessThanOrEqual(1);
  await dialog.screenshot({ path: info.outputPath("crowdsec.png") });
  await dialog.getByRole("button", { name: /Отмена: CrowdSec/ }).click();
  for (const service of ["AbuseIPDB", "CrowdSec CTI"]) {
    await dialog.getByRole("button", { name: `Проверить: ${service}` }).click();
    await expect(run).toBeDisabled();
    await dialog.getByLabel(`Ключ API ${service}`, { exact: true }).fill("synthetic-fixture");
    await run.click();
    await expect(dialog.locator("input")).toHaveCount(0);
  }
  await expect(dialog).toContainText("Жалоб: 2");
  await expect(dialog).toContainText("HTTP Scan");
  await expect(dialog).toContainText("3 из 3");
  expect(await calls("check_local_proxy_reputation")).toEqual(["spamhaus", "abuseIpdb", "abuseIpdb", "crowdSec"].map(source =>
    ({ input: { ip: "203.0.113.42", source, proxyId: "proxy_synthetic_2" } })));
  await dialog.screenshot({ path: info.outputPath("reputation.png") });
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
  await cards.first().locator(".proxy-card-location").click();
  await expect(tab("Сеть и IP")).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Escape");
  await page.getByRole("tab", { name: "Учётные записи", exact: true }).click();
  await page.getByRole("tab", { name: "Прокси", exact: true }).click();
  await expect(cards.first().locator(".proxy-speed-value")).toContainText("25,4");
  await cards.first().screenshot({ path: info.outputPath("card.png") });
  await page.getByRole("button", { name: "Диагностика прокси", exact: true }).click();
  await expect(dialog.locator(".proxy-metric").first()).toContainText("25,4");
  expect(await calls("test_local_stored_proxy_speed")).toHaveLength(2);
});

test("proxy reputation requires a recent exit and a separate confirmation per IP", async ({ page }) => {
  const now = new Date("2026-12-19T12:00:00Z");
  await page.clock.setFixedTime(now);
  await installTauriMock(page, { locale: "en", populated: true, proxyCount: 1, proxyLocationError: "proxy_location_conflict" });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  await page.locator(".proxy-speed-test").click();
  const dialog = page.getByRole("dialog");
  await page.clock.setFixedTime(new Date(now.getTime() + 900_000));
  await dialog.getByRole("tab", { name: "Reputation" }).click();
  await expect(dialog.getByText(/15 minutes/)).toBeVisible();
  await expect(dialog.getByRole("button", { name: /Spamhaus/ })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Test proxy", exact: true }).click();
  const exit = dialog.getByRole("button", { name: /^Exit IP:/ });
  await dialog.getByRole("button", { name: /AbuseIPDB/ }).click();
  await dialog.locator("input").fill("discarded-fixture");
  await exit.click();
  await page.getByRole("option", { name: "2001:db8::42" }).click();
  await expect(dialog.locator("form")).toHaveCount(0);
  await dialog.getByRole("button", { name: /AbuseIPDB/ }).click();
  await expect(dialog.locator("input")).toHaveValue("");
  await expect(dialog.locator("form")).toContainText("2001:db8::42");
  await dialog.locator("input").fill("synthetic-fixture");
  await dialog.getByRole("button", { name: "Run check" }).click();
  await expect(dialog).toContainText("Reports: 2");
  await exit.click();
  await page.getByRole("option", { name: "203.0.113.42" }).click();
  await expect(dialog).not.toContainText("Reports: 2");
  const calls = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: unknown }>;
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === "check_local_proxy_reputation").map(call => call.args));
  expect(calls).toEqual([{ input: { proxyId: "proxy_synthetic_1", ip: "2001:db8::42", source: "abuseIpdb" } }]);
});

test("cancelling waiting and active jobs does not create a history result", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true, proxyCount: 2, deferProxySpeed: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  const controls = page.locator(".proxy-speed-test");
  await launch(page, controls.first());
  await launch(page, controls.last());
  await controls.last().click();
  await page.getByRole("button", { name: "Remove from queue" }).click();
  await expect(controls.last()).toHaveAttribute("data-state", "idle");
  await page.keyboard.press("Escape");
  await controls.first().click();
  await page.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(controls.first()).toHaveAttribute("data-state", "idle");
  await page.getByRole("tab", { name: "History", exact: true }).click();
  await expect(page.locator(".proxy-record")).toHaveCount(0);
});

for (const locale of ["ru", "en"] as const) {
  test(`short samples, narrow diagnostics and failed reputation requests: ${locale}`, async ({ page }, info) => {
    await page.setViewportSize({ width: 320, height: 640 });
    await installTauriMock(page, { locale, theme: "light", populated: true, proxyCount: 1, proxySpeedError: "proxy_speed_short" });
    await page.goto("/");
    await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
    await page.getByRole("tab", { name: locale === "ru" ? "Прокси" : "Proxies", exact: true }).click();
    await page.locator(".proxy-speed-test").click();
    const dialog = page.getByRole("dialog");
    await dialog.locator("footer .primary").click();
    await expect(dialog.locator(".proxy-measure-note")).toContainText(/3 (полные|full)/);
    await expect(dialog.locator(".proxy-metric").first()).not.toContainText("25");
    await expect(dialog.locator(".proxy-measure-meta")).toContainText(/100 (МБ|MB)/);
    await expect(dialog.locator(".proxy-plot polyline")).toHaveCount(2);
    await dialog.screenshot({ path: info.outputPath("short.png") });
    for (const tab of await dialog.getByRole("tab").all()) {
      await tab.click();
      if (await tab.textContent() === (locale === "ru" ? "Репутация" : "Reputation")) {
        await dialog.getByRole("button", { name: /AbuseIPDB/ }).click();
        await dialog.locator("input").fill("invalid-fixture");
        await dialog.locator("form .primary").click();
        await expect(dialog).toContainText(/Access denied|Доступ отклонён/);
        await expect(dialog).not.toContainText("invalid-fixture");
        await dialog.getByRole("button", { name: /CrowdSec/ }).click();
        await expect(dialog.locator("form .primary")).toBeDisabled();
        await dialog.locator("form .primary").scrollIntoViewIfNeeded();
        await dialog.screenshot({ path: info.outputPath("crowdsec-narrow.png") });
      }
      if (await tab.textContent() === (locale === "ru" ? "История" : "History")) {
        await expect(dialog.locator(".proxy-record")).toHaveCount(0);
      }
      const overflow = await dialog.evaluate(el => [el, ...el.querySelectorAll(".proxy-diagnostic-tabs, .proxy-diagnostic-panel, header, footer")]
        .filter(e => e.scrollWidth > e.clientWidth + 1).map(e => e.className));
      expect(overflow).toEqual([]);
    }
  });
}

for (const locale of ["ru", "en"] as const) {
  test(`proxy names are saved through IPC, searchable and clearable: ${locale}`, async ({ page }) => {
    await installTauriMock(page, { locale, populated: true, proxyCount: 1 });
    await page.goto("/");
    const open = async () => {
      await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
      await page.getByRole("tab", { name: locale === "ru" ? "Прокси" : "Proxies", exact: true }).click();
    };
    await open();
    const row = page.locator(".proxy-storage-row").first();
    const save = async (name: string) => {
      await row.locator(".account-row-menu summary").click();
      await page.getByRole("menuitem", { name: locale === "ru" ? "Название прокси" : "Rename proxy", exact: true }).click();
      await page.getByRole("textbox", { name: locale === "ru" ? "Название" : "Proxy name", exact: true }).fill(name);
      await page.getByRole("button", { name: locale === "ru" ? "Сохранить" : "Save", exact: true }).click();
      await expect(page.getByRole("dialog")).toHaveCount(0);
    };
    await save("  Work proxy  ");
    await expect(row.locator(".account-identity > strong")).toHaveText("Work proxy");
    const pool = await page.evaluate(async () => (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string) => Promise<{ entries: Array<{ label?: string }> }> };
    }).__TAURI_INTERNALS__.invoke("get_local_proxy_pool"));
    expect(pool.entries[0]?.label).toBe("Work proxy");
    await page.locator(".proxy-controls").getByRole("searchbox").fill("Work proxy");
    await expect(row).toBeVisible();
    await page.locator(".proxy-controls").getByRole("searchbox").fill("");
    await page.getByRole("button", { name: locale === "ru" ? "Настройки" : "Settings", exact: true }).click();
    await open();
    await expect(row.locator(".account-identity > strong")).toHaveText("Work proxy");
    await save("");
    await expect(row.locator(".account-identity > strong")).toHaveText("http://proxy-1.example.test:10000");
    await expect(row.locator(".proxy-card-endpoint")).toHaveCount(0);
  });
}
