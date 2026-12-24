import { expect, test } from "@playwright/test";
import { openFeedbackError } from "@shared/test-fixtures/feedback";
import { workspace } from "../support/workspace";
import { envelope } from "../support/usage";

const requestId = "01234567-89ab-4cde-8abc-0123456789ab";
const failed = { status: 503, json: { error: { code: "unavailable", request_id: requestId, message: "PRIVATE BODY" } } };

for (const area of ["admin", "app", "embedded"] as const) {
  test(`one workspace feedback slot keeps ${area} usage stable and retries the selected export`, async ({ page }) => {
    await workspace(page);
    await page.addInitScript(() => {
      let value = "";
      Object.defineProperty(navigator, "clipboard", { value: {
        writeText: async (text: string) => { value = text; }, readText: async () => value,
      } });
    });
    if (area === "embedded") await page.addInitScript(() => Object.assign(window, {
      __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "dark", locale: "ru", sidebarCollapsed: false },
    }));
    const customer = area === "app";
    const requests: string[] = [];
    await page.route(url => customer ? url.pathname.endsWith("/csv") : url.pathname.endsWith("/admin/usage/export"), route => {
      requests.push(route.request().url());
      return route.fulfill(requests.length === 1 ? failed :
        { contentType: customer ? "text/csv" : "application/json", body: customer ? "model\nexample" : "{}" });
    });
    await page.goto(customer ? "/app/usage" : "/admin/usage");
    const row = page.locator(".request-table tbody tr").first();
    await expect(row).toBeAttached();
    await page.evaluate(() => document.fonts.ready);
    const geometry = () => page.evaluate(() => [".sidebar-account-nav a", ".usage-page .request-table", ".usage-page"].map(selector =>
      document.querySelector(selector)?.getBoundingClientRect().top));
    const before = await geometry();
    const download = page.getByRole("button", { name: customer ? "Экспорт использования" : "Скачать JSON", exact: true });
    if (!customer) await expect(download).toHaveAttribute("aria-disabled", "false");
    await download.click();
    if (customer) await page.getByRole("menuitem", { name: "Скачать CSV", exact: true }).click();
    const status = page.locator(".global-feedback.error");
    await expect(status).toHaveText("Отчёт не скачан");
    await expect(status).toBeInViewport();
    const docked = area === "embedded" || page.viewportSize()!.width < 1024;
    await expect(page.locator(docked ? ".workspace-dock .workspace-feedback" : ".relay-sidebar .workspace-feedback")).toBeVisible();
    await expect(page.locator("main .relay-problem")).toHaveCount(0);
    expect(await geometry()).toEqual(before);
    const dialog = await openFeedbackError(page, expect, "Показать ошибку", "Не удалось скачать отчёт");
    await expect(dialog).toContainText("Сервер не смог вернуть данные");
    await expect(dialog.getByText(requestId)).toBeHidden();
    await dialog.getByText("Технические детали").click();
    await expect(dialog.getByText(requestId)).toBeVisible();
    await dialog.getByRole("button", { name: "Скопировать ошибку" }).click();
    await expect(dialog.getByText("Скопировано.", { exact: true })).toBeVisible();
    const copied = await page.evaluate(() => navigator.clipboard.readText());
    expect(copied).toContain(`HTTP 503\nID запроса: ${requestId}`);
    expect(copied).not.toContain("PRIVATE BODY");
    const file = page.waitForEvent("download");
    await dialog.getByRole("button", { name: "Повторить" }).click();
    expect((await file).suggestedFilename()).toBe(customer ? "relay-usage.csv" : "relay-usage.json");
    expect(requests).toEqual([requests[0], requests[0]]);
    await expect(dialog).toHaveCount(0);
    await expect(status).toHaveCount(0);
    await expect(page.locator("main")).toBeFocused();
  });
}

test("a short window keeps Profile, Help and the report in place and moves only the status on resize", async ({ page }) => {
  test.skip(page.viewportSize()!.width < 1024, "An expanded sidebar needs a wide window.");
  await page.setViewportSize({ width: 1100, height: 600 });
  await workspace(page);
  await page.route(url => url.pathname.endsWith("/admin/usage/export"), route => route.fulfill(failed));
  await page.goto("/admin/usage");
  await expect(page.locator(".request-table tbody tr").first()).toBeAttached();
  const download = page.getByRole("button", { name: "Скачать JSON", exact: true });
  await expect(download).toHaveAttribute("aria-disabled", "false");
  await page.evaluate(() => document.fonts.ready);
  const geometry = () => page.evaluate(() => ({
    tops: [".sidebar-account-nav a", ".hosted-help-group", ".request-table"].map(selector =>
      document.querySelector(selector)!.getBoundingClientRect().top),
    height: document.querySelector(".sidebar-navigation")!.scrollHeight,
  }));
  const before = await geometry();
  await download.click();
  await expect(page.locator(".workspace-dock .workspace-feedback")).toBeInViewport({ ratio: 1 });
  expect(await geometry()).toEqual(before);
  await page.setViewportSize({ width: 1024, height: 700 });
  await expect(page.locator(".relay-sidebar .workspace-feedback")).toBeInViewport({ ratio: 1 });
  await expect(page.locator(".global-feedback")).toHaveText("Отчёт не скачан");
});

test("an export error leaves the mobile session warning and its action reachable", async ({ page }) => {
  test.skip(page.viewportSize()!.width >= 640, "Mobile session warning.");
  await workspace(page);
  const session_window = { idle_remaining_ms: 90_000, absolute_remaining_ms: 3_600_000 };
  await page.route("**/api/hosted/v1/admin/overview", route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: ["api_key"], session_window,
  }) }));
  await page.route("**/api/hosted/v1/auth/admin/activity", route => route.fulfill({ json: envelope({ session_window }) }));
  await page.route(url => url.pathname.endsWith("/admin/usage/export"), route => route.fulfill(failed));
  await page.goto("/admin/usage");
  const download = page.getByRole("button", { name: "Скачать JSON", exact: true });
  await expect(download).toHaveAttribute("aria-disabled", "false");
  await download.click();
  const status = page.locator(".workspace-dock .workspace-feedback");
  const warning = page.locator(".owner-session-notice");
  await expect(status).toBeInViewport({ ratio: 1 });
  await expect(warning).toBeInViewport({ ratio: 1 });
  const box = (await status.boundingBox())!;
  expect(box.y + box.height).toBeLessThan((await warning.boundingBox())!.y);
  await warning.getByRole("button", { name: "Продолжить работу" }).click({ trial: true });
  await status.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("dialog", { name: "Не удалось скачать отчёт" })).toBeVisible();
});

test("a saved name appears once outside the form and expires", async ({ page }) => {
  await workspace(page);
  await page.route("**/api/hosted/v1/account/profile", route =>
    route.fulfill({ json: envelope({ display_name: "Alice" }) }));
  await page.goto("/app/profile#security");
  await page.getByRole("button", { name: "Изменить имя" }).click();
  const dialog = page.getByRole("dialog", { name: "Изменить имя" });
  await dialog.getByRole("textbox", { name: "Имя", exact: true }).fill("Alice");
  await dialog.getByRole("button", { name: "Сохранить" }).click();
  await expect(dialog).toHaveCount(0);
  const status = page.locator(".global-feedback.success");
  await expect(status).toHaveText("Сохранено");
  await expect(status).toBeInViewport();
  await expect(page.getByText("Сохранено", { exact: true })).toHaveCount(1);
  await expect(status).toHaveCount(0, { timeout: 6000 });
});

test("repeated failures stay in one slot across sidebar and viewport changes, not the next report", async ({ page }) => {
  const viewport = page.viewportSize()!;
  test.skip(viewport.width < 1024, "The manual sidebar grip requires a wide window.");
  await workspace(page);
  let requests = 0;
  await page.route(url => url.pathname.endsWith("/admin/usage/export"), route => {
    requests++;
    return route.fulfill(failed);
  });
  await page.goto("/admin/usage");
  const download = page.getByRole("button", { name: "Скачать JSON", exact: true });
  const status = page.locator(".global-feedback.error");
  await expect(download).toHaveAttribute("aria-disabled", "false");
  for (let count = 1; count <= 2; count++) {
    await download.click();
    await expect.poll(() => requests).toBe(count);
    await expect(status).toHaveText("Отчёт не скачан");
  }
  await page.locator(".sidebar-grip").press("Enter");
  await expect(page.locator(".workspace-dock .workspace-feedback")).toBeInViewport();
  await page.locator(".sidebar-grip").press("Enter");
  await expect(page.locator(".relay-sidebar .workspace-feedback")).toBeInViewport();
  const dialog = await openFeedbackError(page, expect, "Показать ошибку", "Не удалось скачать отчёт");
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.locator(".workspace-dock .workspace-feedback")).toHaveCount(1);
  await expect(dialog).toBeInViewport();
  await page.keyboard.press("Escape");
  await expect(status).toHaveCount(0);
  await expect(page.locator("main")).toBeFocused();
  await page.setViewportSize(viewport);
  await download.click();
  await expect(status).toBeVisible();
  await page.getByRole("combobox", { name: "Период, UTC" }).click();
  await page.getByRole("option", { name: "Всё время" }).click();
  await expect(status).toHaveCount(0);
  await expect(download).toHaveAttribute("aria-disabled", "false");
  await download.click();
  await expect(status).toBeVisible();
  await page.locator('.relay-sidebar a[href="/admin/overview"]').click();
  await expect(page.locator(".owner-overview")).toBeVisible();
  await expect(status).toHaveCount(0);
  expect(requests).toBe(4);
});
