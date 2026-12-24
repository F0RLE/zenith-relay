import { test, expect } from "../../support/bun-playwright";
import { expectRequestGlyph } from "@shared/test-fixtures/requestReceipt";
import { installTauriMock } from "../tauri-mock";
import { noOutputUsage, setUsageEventOverrides } from "../request-details-fixture";
import { chooseOption } from "../operations/helpers";

for (const locale of ["en", "ru"] as const) {
  for (const category of [null, "upstream_quota_exhausted", "upstream_key_spend_limit", "upstream_daily_quota", "client_cancelled"] as const) {
    test(`request status keeps its reason in a tooltip: ${locale}, category=${category}`, async ({ page }) => {
      await installTauriMock(page, { mode: "local", locale, populated: true, usageFailure: true });
      await page.goto("/");
      await setUsageEventOverrides(page, { errorCategory: category });
      await page.getByRole("button", { name: locale === "ru" ? "Использование" : "Usage", exact: true }).click();
      const label = locale === "ru" ? "Не удалось определить причину сбоя" : "The cause of the failure is unknown";
      const reason = category ? {
        client_cancelled: locale === "ru" ? "Клиент отменил запрос" : "Client cancelled the request",
        upstream_quota_exhausted: locale === "ru" ? "Квота исчерпана" : "Quota exhausted",
        upstream_key_spend_limit: locale === "ru" ? "Исчерпан бюджет ключа API" : "API key budget reached",
        upstream_daily_quota: locale === "ru" ? "Суточная квота исчерпана" : "Daily quota exhausted",
      }[category] : label;
      const status = page.locator('.usage-request-table tbody td[data-column="status"]');
      await expect(status).toHaveText("");
      const icon = status.getByRole("img", { name: reason, exact: true });
      await expect(icon).toHaveAttribute("data-status", category === "client_cancelled" ? "info" : "error");
      await expect(status.locator("small")).toHaveCount(0);
      if (category) {
        await status.locator(".usage-request-result").hover();
        await expect(page.getByRole("tooltip")).toHaveText(reason);
        await page.mouse.move(0, 0);
        await expect(page.getByRole("tooltip")).toHaveCount(0);
      }
      await icon.hover();
      await expect(page.getByRole("tooltip")).toHaveText(reason);
      await icon.focus();
      await expect(page.getByRole("tooltip")).toHaveText(reason);
    });
  }

  test(`successful request status has a hover and keyboard tooltip: ${locale}`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale, populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: locale === "ru" ? "Использование" : "Usage", exact: true }).click();
    const label = locale === "ru" ? "Успешно" : "Success";
    const status = page.locator('.usage-request-table tbody td[data-column="status"]');
    await expect(status).toHaveText("");
    const icon = status.getByRole("img", { name: label, exact: true });
    await expect(icon).toHaveAttribute("data-status", "ready");
    await icon.hover();
    await expect(page.getByRole("tooltip")).toHaveText(label);
    await icon.focus();
    await expect(page.getByRole("tooltip")).toHaveText(label);
  });
}

for (const mode of ["local"] as const) {
  for (const locale of ["en", "ru"] as const) {
    test(`${mode} ${locale} client cancellation is not displayed as an HTTP 502 provider failure`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await installTauriMock(page, {
        mode, locale, theme: locale === "ru" ? "dark" : "light", populated: true,
        usageFailure: true, usageAttemptOutcome: "client_disconnected",
      });
      await page.goto("/");
      await setUsageEventOverrides(page, {
        errorCategory: "client_cancelled", httpStatus: 502,
        upstreamError: { httpStatus: 429, code: "rate_limit_exceeded", errorType: "tokens", message: "synthetic previous rejection", redacted: false, truncated: false },
      });
      await page.getByRole("button", { name: locale === "en" ? "Usage" : "Использование", exact: true }).click();
      const label = locale === "en" ? "Client cancelled the request" : "Клиент отменил запрос";
      const detailsLabel = locale === "en" ? "Request details" : "Сведения о запросе";
      await expect(page.locator(".usage-request-table").getByRole("img", { name: label })).toHaveAttribute("data-status", "info");
      await page.getByRole("button", { name: `${detailsLabel}: req_synthetic_${mode}` }).click();
      const details = page.getByRole("dialog", { name: detailsLabel });
      await expect(details.locator(".request-details-status")).toHaveAttribute("data-status", "cancelled");
      await expect(details.locator('.request-details-status [data-icon="cancelled"]')).toBeVisible();
      await expectRequestGlyph(details.locator(".relay-problem-copy"), expect, "warning", 20);
      await expect(details.locator(".request-details-status")).toHaveText(label);
      await expect(details.locator(".request-details-error")).toHaveCount(0);
      await expect(details.locator(".request-outcome-note")).toContainText(locale === "ru"
        ? "Провайдер мог продолжить выполнение. Проверьте расход." : "The provider may have continued. Check usage.");
      await details.locator(".request-technical-details > summary").click();
      await expect(details.locator(".request-error-fields")).toHaveCount(0);
      await expect(details).not.toContainText("HTTP 502");
      await expect(details).not.toContainText("synthetic previous rejection");
      await expect.poll(() => details.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
      await details.screenshot({ path: `output/playwright/usage-cancelled-${locale}.png` });
    });

    test(`${mode} ${locale} catalog discovery never displays an HTTP 200 failure`, async ({ page }) => {
      const pendingLabel = locale === "en" ? "Tool lookup" : "Поиск инструментов";
      const detailsLabel = locale === "en" ? "Request details" : "Сведения о запросе";
      await page.setViewportSize({ width: 390, height: 844 });
      await installTauriMock(page, {
        mode, locale, populated: true, usageAttemptOutcome: "tool_discovery",
      });
      await page.goto("/");
      await setUsageEventOverrides(page, { success: false, httpStatus: 200, errorCategory: null, ttftMs: null });
      await page.getByRole("button", { name: locale === "en" ? "Usage" : "Использование", exact: true }).click();
      await expect(page.locator(".usage-request-table").getByRole("img", { name: pendingLabel })).toHaveAttribute("data-status", "info");
      await page.locator(".usage-request-table").getByRole("img", { name: pendingLabel }).hover();
      await expect(page.getByRole("tooltip")).toHaveText(pendingLabel);
      await page.getByRole("button", { name: `${detailsLabel}: req_synthetic_${mode}` }).click();
      const details = page.getByRole("dialog", { name: detailsLabel });
      await expect(details.locator(".request-details-status")).toHaveAttribute("data-status", "pending");
      await expectRequestGlyph(details.locator(".request-details-status"), expect, "running", 16);
      await expect(details.locator(".request-details-status")).toHaveText(pendingLabel);
      await expect(details.locator(".request-details-error")).toHaveCount(0);
      expect(await details.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
      await details.screenshot({ path: `output/playwright/usage-discovery-${mode}-${locale}.png` });
    });
  }
}

for (const mode of ["local"] as const) {
  test(`${mode} shows each send with its own consumption and keeps logical counts`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true, usageAttempts: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Usage", exact: true }).click();
    const history = page.locator(".usage-request-table tbody");
    const rows = history.locator("tr");
    await expect(rows).toHaveCount(3);
    await expect(rows.getByRole("button", { name: /^Request details:/ })).toHaveCount(3);
    await expect(rows.locator('td[data-column="request"]')).toHaveText(["", "", ""]);
    await expect(history).not.toContainText(/\bSend\s+\d+/i);
    await expect(rows.locator('td[data-column="tokens"]')).toHaveText(["84", "56", "28"]);
    await expect(rows.last().getByRole("img", { name: "Tool lookup" })).toHaveAttribute("data-status", "info");
    await expect(rows.nth(1).getByRole("img", { name: "Upstream failure" })).toHaveAttribute("data-status", "error");
    await expect(page.locator(".usage-overview .usage-metric").filter({ hasText: "Client requests" }).locator("strong")).toHaveText("1");
    await expect(page.locator(".usage-token-metric strong")).toHaveText("168");
    await page.screenshot({ path: "output/playwright/usage-physical-sends.png" });
    await rows.first().getByRole("button", { name: /^Request details:/ }).click();
    const details = page.getByRole("dialog", { name: "Request details" });
    await expect(details.getByRole("tab", { name: "Attempts", exact: true })).toHaveCount(0);
    await expect(details.locator(".request-execution")).toHaveCount(0);
    await expect(details.locator('.request-details-status[data-status="success"]')).toHaveAccessibleName("Success");
    await expect(details.locator(".request-details-error")).toHaveCount(0);
    const queries = await page.evaluate(() =>
      (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ args: { input?: Record<string, unknown> } }> })
        .__TAURI_TEST_INVOKES__.map((call) => call.args.input).filter((query) => query?.requestId));
    expect(queries).toHaveLength(0);
    await page.keyboard.press("Escape");
    await rows.last().getByRole("button", { name: /^Request details:/ }).click();
    await expect(details.locator(".request-details-status")).toHaveText("Tool lookup");
    await expect(details.locator(".request-details-error")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await chooseOption(page, page, "Model", "lookup-model");
    await expect(rows.locator('td[data-column="model"]')).toHaveText(["lookup-model"]);
    await expect(page.locator(".usage-overview .usage-metric").filter({ hasText: "Client requests" }).locator("strong")).toHaveText("0");
    await expect(page.locator(".usage-token-totals dd").nth(0)).toHaveText("20");
    await expect(page.locator(".usage-token-totals dd").nth(1)).toHaveText("8");
    await page.getByRole("button", { name: "Clear filters", exact: true }).click();
    await chooseOption(page, page, "Status", "failed");
    await expect(rows).toHaveCount(1);
    await expect(rows.getByRole("img", { name: "Upstream failure" })).toBeVisible();
    await page.getByRole("button", { name: "Clear filters", exact: true }).click();
    await expect(rows).toHaveCount(3);
    await rows.last().getByRole("button", { name: /^Request details:/ }).click();
    await page.setViewportSize({ width: 390, height: 800 });
    expect(await details.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
  });
}

test("send details no longer depend on a second history request", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, usageAttempts: true, usageAttemptsFail: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await page.getByRole("button", { name: "Request details: req_synthetic_local" }).first().click();
  const details = page.getByRole("dialog", { name: "Request details" });
  await expect(details.locator(".request-execution")).toHaveCount(0);
  await expect(details.getByText("No attempts found.", { exact: false })).toHaveCount(0);
  await expect(details.locator('.request-details-status[data-status="success"]')).toHaveAccessibleName("Success");
  await expect(details.getByRole("button", { name: "Refresh", exact: true })).toHaveCount(0);
});

test("single successful requests omit history and empty diagnostic sections", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await page.getByRole("button", { name: "Request details: req_synthetic_local" }).click();
  const details = page.getByRole("dialog", { name: "Request details" });
  await expect(details.locator(".request-execution")).toHaveCount(0);
  await expect(details.getByRole("tab", { name: "Attempts", exact: true })).toHaveCount(0);
  await expect(details.locator(".request-tool-details")).toHaveCount(0);
  await expect(details.getByRole("button", { name: "Refresh attempts", exact: true })).toHaveCount(0);
});

for (const mode of ["local"] as const) {
  test(`${mode} failures before output omit unknown metrics and empty tabs`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true, usageFailure: true });
    await page.goto("/");
    await setUsageEventOverrides(page, {
      ...noOutputUsage, requestedReasoningEffort: null, effectiveReasoningEffort: null,
      serviceTier: null, appliedServiceTier: null, toolUse: null,
    });
    await page.getByRole("button", { name: "Usage", exact: true }).click();
    const timing = page.locator('.usage-request-table tbody td[data-column="timing"]');
    await expect(timing).toHaveText(mode === "local" ? "— / 428 ms" : "— / 512 ms");
    await page.getByRole("button", { name: `Request details: req_synthetic_${mode}` }).click();
    const details = page.getByRole("dialog", { name: "Request details" });
    await expect(details.locator(".request-token-details")).toHaveCount(0);
    await expect(details.locator(".request-tool-details")).toHaveCount(0);
    await expect(details.locator(".request-details-metric")).toHaveCount(1);
    await expect(details.locator(".request-details-metric")).toContainText("Response time");
    await expect(details.locator(".request-details-identity")).toContainText("Failed");
    await expect(details.locator(".request-details-error")).not.toContainText("502");
    await details.locator(".request-technical-details > summary").click();
    await expect(details.locator(".request-error-fields")).toContainText("502");
  });
}

for (const [category, status, title, hint] of [
  ["account_auth", 401, "Нет доступа к аккаунту", "Войдите в аккаунт снова."],
  ["account_token_persistence", 503, "Не удалось сохранить данные входа", "Проверьте доступ к хранилищу на устройстве."],
  ["models_timeout", 502, "Истекло время проверки моделей", "Проверьте подключение к сервису и прокси."],
  ["upstream_access_program_not_enabled", 403, "Режим доступа не подключён", "Проверьте доступные для модели режимы."],
  ["thread_continue_in_flight", 400, "Ответ уже создаётся", "Дождитесь текущего ответа."],
  ["upstream_transport_timeout", 502, "Время ожидания соединения истекло", "Проверьте адрес источника и прокси."],
] as const) {
  test(`known rejection explains what to fix without a charge warning: ${category}`, async ({ page }, info) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installTauriMock(page, {
      mode: "local", locale: "ru", populated: true, usageFailure: true, usageAttemptOutcome: "returned_failure",
      ...(category === "upstream_transport_timeout" && {
        theme: "dark", usageTransportDiagnostics: { upstream: "http", mode: "native", failureKind: "connection" },
      }),
    });
    await page.goto("/");
    await setUsageEventOverrides(page, {
      ...noOutputUsage, errorCategory: category, httpStatus: status,
      wireApi: category.startsWith("thread_") ? "messages" : "responses",
    });
    await page.getByRole("button", { name: "Использование", exact: true }).click();
    await page.getByRole("button", { name: "Сведения о запросе: req_synthetic_local" }).click();
    const details = page.getByRole("dialog", { name: "Сведения о запросе" });
    const notice = details.getByRole("alert");
    await expect(notice.getByRole("heading")).toHaveText(title);
    await expect(notice.locator(".request-outcome-note")).toHaveText(hint);
    await expect(notice).not.toContainText(/расход|не удалось определить/i);
    expect(await notice.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
    await details.screenshot({ path: info.outputPath(`${category}.png`), animations: "disabled" });
  });
}

for (const [category, status, title] of [
  ["image_output_missing", 502, "Получены не все изображения"],
  ["compaction_response_invalid", 502, "Не удалось сжать историю"],
  ["relay_outcome_pending", 503, "Результат не подтверждён"],
  ["relay_upstream_failed", 503, "Ответ завершился с ошибкой"],
  ["upstream_gateway_timeout", 504, "Сервис не ответил вовремя"],
  ["upstream_transport_timeout", 502, "Время ожидания ответа истекло"],
] as const) {
  test(`uncertain requests show one short reason, not the provider's retry advice: ${category}`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installTauriMock(page, {
      mode: "local", locale: "ru", populated: true, usageFailure: true,
      usageAttemptOutcome: "execution_uncertain",
      usageUpstreamError: { httpStatus: status, code: category, errorType: "server_error",
        message: "Synthetic overload. Retry now.", redacted: false, truncated: false },
    });
    await page.goto("/");
    await setUsageEventOverrides(page, { ...noOutputUsage, errorCategory: category, httpStatus: status });
    await page.getByRole("button", { name: "Использование", exact: true }).click();
    await page.getByRole("button", { name: "Сведения о запросе: req_synthetic_local" }).click();
    const details = page.getByRole("dialog", { name: "Сведения о запросе" });
    const notice = details.getByRole("region", { name: "Ошибка" });
    await expect(notice.getByRole("heading")).toHaveText(title);
    await expect(notice.locator(".request-outcome-note")).toHaveText("Проверьте расход: запрос мог выполниться.");
    await expect(details).not.toContainText("Retry now");
    expect(await notice.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
    await details.screenshot({ path: testInfo.outputPath(`${category}.png`), animations: "disabled" });
  });
}

test("an unknown reason and guidance never expose a raw code or tell the user to retry", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "ru", populated: true, usageFailure: true });
  await page.goto("/");
  await setUsageEventOverrides(page, { ...noOutputUsage, errorCategory: "future_failure", categoryRecovery: "futureAction" });
  await page.getByRole("button", { name: "Использование", exact: true }).click();
  await page.getByRole("button", { name: "Сведения о запросе: req_synthetic_local" }).click();
  const notice = page.getByRole("dialog").getByRole("alert");
  await expect(notice.getByRole("heading")).toHaveText("Не удалось определить причину сбоя");
  await expect(notice.locator(".request-outcome-note")).toHaveText("Сверьте результат и расход у провайдера.");
  await expect(notice).not.toContainText(/future|usage\./);
});

for (const outcome of ["execution_uncertain", "client_disconnected", null] as const) {
  test(`failed requests explain their recorded stop decision: ${outcome}`, async ({ page }) => {
    await installTauriMock(page, {
      mode: "local", locale: "en", populated: true, usageAttempts: true, usageFailure: true,
      usageAttemptOutcome: outcome,
      usageUpstreamError: { httpStatus: 502, code: "synthetic_failure", errorType: null,
        message: "Synthetic provider failure", redacted: false, truncated: false },
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Usage", exact: true }).click();
    await page.getByRole("button", { name: "Request details: req_synthetic_local" }).first().click();
    const details = page.getByRole("dialog", { name: "Request details" });
    await expect(details.locator(".request-execution-list > li")).toHaveCount(0);
    await expect(details.locator(".request-outcome-note")).toContainText(
      outcome === "execution_uncertain" ? "the request may have run" :
      outcome === "client_disconnected" ? "The provider may have continued. Check usage." :
      "Check the result and usage before resending.");
    await expect(details).not.toContainText("Synthetic provider failure");
    await details.locator(".request-technical-details > summary").click();
    if (outcome === "client_disconnected") {
      await expect(details.locator(".request-details-error")).toHaveCount(0);
      await expect(details.locator(".request-details-status")).toHaveAttribute("data-status", "cancelled");
      await expect(details.locator(".request-details-identity")).toContainText("Client cancelled the request");
      await expect(details).not.toContainText("Synthetic provider failure");
    } else {
      await expect(details.locator(".request-upstream-message")).toContainText("Synthetic provider failure");
      await expect(details.locator(".request-details-identity")).toContainText("Failed");
      await expect(details.locator(".request-error-fields")).toContainText("502");
    }
  });
}

test("partial history does not invent missing sends", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, usageAttempts: true, usageAttemptsPartial: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await page.getByRole("button", { name: "Request details: req_synthetic_local" }).click();
  const details = page.getByRole("dialog", { name: "Request details" });
  await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(1);
  await expect(details.locator(".request-execution")).toHaveCount(0);
  await expect(details.locator(".request-execution-list > li")).toHaveCount(0);
  await expect(details.locator('.request-details-status[data-status="success"]')).toHaveAccessibleName("Success");
});

test("different client request IDs stay separate and have distinguishable labels", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, usageFailure: true, usageRepeatedRequests: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  const records = page.locator(".usage-request-table tbody tr");
  await expect(records).toHaveCount(4);
  const ids = await records.getByRole("button", { name: /^Request details:/ }).evaluateAll((buttons) => buttons.map((button) => button.getAttribute("aria-label")));
  expect(new Set(ids).size).toBe(4);
  const status = records.first().locator('td[data-column="status"]');
  await expect(status).toHaveText("");
  await expect(status.getByRole("img", { name: "Upstream failure", exact: true })).toHaveAttribute("data-status", "error");
  await expect(records.first().locator('.usage-request-result')).toHaveAttribute("data-relay-tooltip", "Upstream failure");
  await expect(records.first().locator('td[data-column="connection"]')).not.toContainText("Upstream failure");
  for (const record of await records.all()) {
    const button = record.getByRole("button", { name: /^Request details:/ });
    await expect(button).toHaveText("");
    const id = await button.getAttribute("data-relay-tooltip");
    expect(id).toBeTruthy();
    await button.click();
    const details = page.getByRole("dialog", { name: "Request details" });
    await details.locator(".request-technical-details > summary").click();
    await expect(details.getByText(id!, { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
  }
});

for (const theme of ["dark", "light"] as const) {
  for (const width of [390, 1160]) {
    test(`Russian request activity fits ${theme} ${width}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 1000 });
      await installTauriMock(page, { mode: "local", locale: "ru", theme, populated: true, usageAttempts: true,
        usageFailure: true, usageAttemptOutcome: "execution_uncertain" });
      await page.goto("/");
      await page.getByRole("button", { name: "Использование", exact: true }).click();
      await expect(page.locator(".usage-request-table tbody")).not.toContainText(/Отправка\s+\d+/);
      await page.getByRole("button", { name: "Сведения о запросе: req_synthetic_local" }).first().click();
      const details = page.getByRole("dialog", { name: "Сведения о запросе" });
      await expect(details.locator(".request-execution")).toHaveCount(0);
      await expect(details.locator(".request-outcome-note")).toBeVisible();
      expect(await details.locator(".relay-dialog-body, .request-send-content, .request-history-notice, .request-details-list dd")
        .evaluateAll((elements) => elements.every((element) => element.scrollWidth <= element.clientWidth + 1))).toBe(true);
      await page.screenshot({ path: `output/playwright/request-balanced-execution-${theme}-${width}.png` });
    });
  }
}
