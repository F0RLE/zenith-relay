import { expect, test } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { chooseOption } from "./helpers";

for (const locale of ["en", "ru"] as const) {
  test(`weekly threshold stays opt-in and saves the typed IPC value (${locale})`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale, theme: "dark", populated: true });
    await page.setViewportSize(locale === "ru" ? { width: 840, height: 560 } : { width: 1160, height: 760 });
    await page.goto("/");
    await page.getByRole("button", { name: locale === "en" ? "Connections" : "Подключения", exact: true }).click();
    await page.getByRole("tab", { name: locale === "en" ? "Automations" : "Автоматизация" }).click();
    await page.getByRole("button", { name: locale === "en" ? "Edit" : "Изменить", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByText(locale === "en" ? "Reset weekly quota" : "Сбросить недельную квоту", { exact: true }).click();
    const timing = locale === "en" ? "Reset timing" : "Когда сбрасывать";
    await expect(dialog.getByRole("spinbutton")).toHaveCount(0);
    await chooseOption(page, dialog, timing, "threshold");
    const threshold = dialog.getByRole("spinbutton");
    await threshold.hover();
    await expect(page.getByRole("tooltip")).toContainText(locale === "en" ? "0 or blank" : "0 или пустое поле");
    const save = dialog.getByRole("button", { name: locale === "en" ? "Save" : "Сохранить", exact: true });
    await threshold.fill("101");
    await expect(save).toBeDisabled();
    await threshold.fill("20");
    await expect(save).toBeEnabled();
    expect(await dialog.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return rect.left >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight
        && element.scrollWidth <= element.clientWidth;
    })).toBe(true);
    await page.screenshot({ path: `output/playwright/weekly-threshold-${locale}.png` });
    await save.click();
    const call = await page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: Record<string, unknown> } }>;
    }).__TAURI_TEST_INVOKES__.findLast((item) => item.command === "update_quota_wake_automation"));
    expect(call?.args.input).toMatchObject({
      trigger: { kind: "weekly" }, weeklyResetRemainingBasisPoints: 2_000,
    });
    const table = page.getByRole("table");
    await expect(table.getByText(/20%/)).toHaveCount(0);
    await table.locator(".automation-identity").hover();
    await expect(page.getByRole("tooltip")).toContainText("20%");
  });
}

for (const [outcome, status, message] of [
  ["confirmed", "ready", "Недельная квота восстановлена"],
  ["unconfirmed", "warning", "Восстановление недельной квоты не подтверждено"],
  ["failed", "error", "Провайдер отклонил сброс недельной квоты"],
] as const) {
  test(`weekly reset shows the actual ${outcome} event`, async ({ page }) => {
    await installTauriMock(page, {
      mode: "local", locale: "ru", populated: true,
      automation: { trigger: { kind: "weekly" }, windowKinds: ["secondary"] },
      wakeHistoryTrigger: "weekly", wakeOutcome: outcome,
    });
    await page.setViewportSize({ width: 840, height: 560 });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("tab", { name: "Автоматизация" }).click();
    const row = page.getByRole("row").filter({ hasText: "Сбросить недельную квоту" });
    await expect(row.locator(".automation-rule-icon")).toHaveAttribute("data-status", status);
    const time = row.locator("time");
    await expect(time).toBeVisible();
    await row.locator(".automation-identity").press("Tab");
    await expect(time).toBeFocused();
    await expect(page.getByRole("tooltip")).toHaveText(message);
    if (outcome === "failed") {
      await page.screenshot({ path: "output/playwright/weekly-reset-failed-ru.png" });
    }
  });
}

test("successful HTTP envelopes do not turn a terminal failure into a successful receipt", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "en", theme: "dark", populated: true, usageFailure: true,
    diagnosticDebug: true,
    usageTransportDiagnostics: {
      upstream: "http", mode: "native", responseFormat: "sse",
      upstreamHttpStatus: 200, downstreamHttpStatus: 200, failureKind: "upstream",
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await page.getByRole("button", { name: /^Request details:/ }).first().click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.locator(".request-details-status")).toHaveAttribute("data-status", "error");
  const notice = dialog.getByRole("region", { name: "Error", exact: true });
  await expect(notice.getByRole("heading")).toHaveText("Upstream failure");
  await expect(notice).not.toContainText(/200|502/);
  await dialog.getByText("Technical details", { exact: true }).click();
  await expect(dialog.locator(".request-error-fields > div").filter({
    has: page.getByText("HTTP status", { exact: true }),
  }).locator("dd")).toHaveText("502");
  await expect(dialog.locator(".request-technical-body")).not.toContainText("200");
  await page.screenshot({ path: "output/playwright/http-failure-evidence-en.png" });
});
