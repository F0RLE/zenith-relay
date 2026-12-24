import { expect, test } from "../../support/bun-playwright";
import { checkModelListRefusal } from "@shared/test-fixtures/accountActions";
import { installTauriMock } from "../tauri-mock";
import { connectPoolToChatGPT } from "./helpers";

test("empty pool catalogs expose a specific localized IPC error", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, gatewayRunning: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.evaluate(() => {
    const internals = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    internals.invoke = (command, args, options) => command === "attach_codex_to_local_gateway"
      ? Promise.reject({
        code: "pool_models_unavailable",
        message: "Synthetic empty pool model catalog",
        diagnostic: { reason: "empty_model_catalog", route: "/v1/models" },
      })
      : invoke(command, args, options);
  });
  await connectPoolToChatGPT(page);
  const feedback = page.locator(".global-feedback.error");
  await feedback.locator(".global-feedback-error-trigger").click();
  const details = page.getByRole("dialog", { name: "Error details" });
  await expect(details).toContainText("No ChatGPT pool models. Refresh models for enabled connections and check access errors.");
  await details.locator("summary").press("Enter");
  await expect(details.locator("dd")).toContainText(["pool_models_unavailable", "empty_model_catalog"]);
  await expect(details).not.toContainText("The current state conflicts");
});

test("Excel model warnings keep details on the card indicator without repeating below quota", async ({ page }, testInfo) => {
  await installTauriMock(page, {
    mode: "local", locale: "ru", populated: true, quotaAvailable: true,
    accountOAuthClientKind: "excel_bps", accountHealth: "degraded", accountModelErrorCode: "models_transport",
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  const card = page.locator(".account-card");
  const indicator = card.locator("button.connection-card-indicator");
  await expect(indicator).toHaveAttribute("data-status", "warning");
  await expect(indicator).toHaveAccessibleName(/Не удалось подключиться для обновления моделей/);
  await expect(card.locator(".quota-stack")).toBeVisible();
  await expect(card.locator(".account-issue")).toHaveCount(0);
  await expect(card).not.toContainText("Модели не обновлены");
  await card.screenshot({ path: testInfo.outputPath("excel-model-warning-ru.png"), animations: "disabled" });
  await indicator.press("Enter");
  const details = page.getByRole("dialog", { name: "Детали ошибки" });
  await expect(details.locator(".global-feedback-dialog-summary")).toContainText("Список моделей может быть устаревшим");
  await expect(details.locator("dl")).toBeHidden();
  await details.screenshot({ path: testInfo.outputPath("model-guidance.png"), animations: "disabled" });
  await details.getByText("Технические данные").click();
  await expect(details.locator("dd")).toHaveText(["models_transport"]);
});

test("a refused catalog check identifies the permission without requiring another sign-in", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "ru", populated: true,
    accountHealth: "degraded", accountModelErrorCode: "models_forbidden" });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await checkModelListRefusal(page.locator(".account-card"), expect,
    "Нет доступа к списку моделей", "Проверьте права аккаунта у провайдера.");
});

test("saved BPS model errors distinguish current proxy settings from unknown request context", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true, accountCount: 1,
    accountOAuthClientKind: "excel_bps", accountHealth: "degraded",
    accountModelErrorCode: "models_forbidden",
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const account = page.locator('[data-member-label="Personal Plus"]');
  await account.getByRole("button", { name: /Access to the model list was denied/ }).click();
  const details = page.getByRole("dialog", { name: "Error details" });
  await details.getByText("Technical data").click();
  await expect(details.locator("dd")).toHaveText(["models_forbidden"]);
  await details.getByRole("button", { name: "Copy diagnostics" }).click();
  await expect(details.getByRole("status")).toHaveText("Copied");
  const payload = JSON.parse(await page.evaluate(() => navigator.clipboard.readText()));
  expect(payload).toMatchObject({
    code: "models_forbidden",
    connection_kind: "excel_bps",
    observed_at: null,
    failed_request_route: null,
    error_scope: "models",
    current_route: { proxy_mode: "common", configuration_valid: true },
  });
  expect(payload).not.toHaveProperty("proxy_mode");
  expect(payload).not.toHaveProperty("proxy_available");
});

test("a missing model endpoint warns without marking the whole account unavailable", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true, accountCount: 1,
    accountOAuthClientKind: "excel_bps", accountHealth: "degraded",
    accountModelErrorCode: "models_endpoint_not_found",
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const account = page.locator('[data-member-label="Personal Plus"]');
  const indicator = account.locator(".pool-member-kind-icon");
  await expect(indicator).toHaveAttribute("data-status", "warning");
  await expect(indicator).toHaveAttribute("aria-label", /Model catalog unavailable \(HTTP 404\)/);
  await account.getByRole("button", { name: /HTTP 404/ }).click();
  const details = page.getByRole("dialog", { name: "Error details" });
  await details.locator("summary").press("Enter");
  await expect(details.locator("dd")).toHaveText(["models_endpoint_not_found"]);
  await details.getByRole("button", { name: "Copy diagnostics" }).click();
  await expect(details.getByRole("status")).toHaveText("Copied");
  expect(JSON.parse(await page.evaluate(() => navigator.clipboard.readText()))).toMatchObject({
    code: "models_endpoint_not_found", error_scope: "models",
  });
});
