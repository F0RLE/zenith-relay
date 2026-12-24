import { expect, test } from "../../support/bun-playwright";
import { openAccountImport } from "../account-selection";
import { editSource, sourceMenu } from "../source-actions";
import { installTauriMock } from "../tauri-mock";
import { chooseOption, openGatewayApplication, openGatewayRules } from "./helpers";

test("application chrome is not text-selectable", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.keyboard.press("Control+A");

  expect(await page.evaluate(() => window.getSelection()?.toString())).toBe("");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.locator("input").first()).toHaveCSS("user-select", "text");
});

for (const mode of ["local"] as const) {
test(`${mode} WebSocket changes require confirmation in both directions`, async ({ page }) => {
  await installTauriMock(page, { mode, locale: "en", populated: true });
  await page.goto("/");
  await openGatewayApplication(page);

  const settings = page.locator(".integration-chatgpt-settings");
  await expect(settings).toBeVisible();
  await expect(settings.getByRole("heading", { name: "WebSocket", exact: true })).toBeVisible();

  const websocket = settings.getByRole("checkbox", { name: "Use WebSocket in ChatGPT" });
  await expect(websocket).toBeChecked();
  await websocket.click();
  const restartDialog = page.getByRole("dialog", { name: "Restart ChatGPT" });
  await expect(restartDialog).toBeVisible();
  await restartDialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(websocket).toBeChecked();
  await websocket.click();
  await restartDialog.getByRole("button", { name: "Apply and restart" }).click();
  await expect(websocket).not.toBeChecked();
  await expect(websocket).toHaveAccessibleDescription("Disabled · HTTP is used");

  await websocket.click();
  await expect(restartDialog).toBeVisible();
  await restartDialog.getByRole("button", { name: "Apply and restart" }).click();
  await expect(websocket).toBeChecked();
  await expect(websocket).toHaveAccessibleDescription("Enabled");

  const websocketCalls = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { enabled?: boolean } } }>;
  }).__TAURI_TEST_INVOKES__
    .filter((call) => call.command === "set_local_codex_websockets")
    .map((call) => call.args.input?.enabled));
  expect(websocketCalls).toEqual([false, true]);
  const restarts = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.filter((call) => ["stop_managed_codex_profile", "launch_managed_codex_profile"].includes(call.command)).map((call) => call.command));
  expect(restarts).toEqual(["stop_managed_codex_profile", "launch_managed_codex_profile", "stop_managed_codex_profile", "launch_managed_codex_profile"]);
});
}

test("a restart failure keeps the saved WebSocket setting", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, codexWebsocketsFailure: "restart" });
  await page.goto("/");
  await openGatewayApplication(page);

  const websocket = page.getByRole("checkbox", { name: "Use WebSocket in ChatGPT" });
  await expect(websocket).toBeChecked();
  await websocket.click();
  await page.getByRole("dialog", { name: "Restart ChatGPT" }).getByRole("button", { name: "Apply and restart" }).click();

  await expect(page.locator(".global-feedback.error")).toContainText("WebSocket setting saved. If ChatGPT did not restart, reopen it manually.");
  await expect(websocket).toBeEnabled();
  await expect(websocket).not.toBeChecked();
  await page.getByRole("tab", { name: "Claude Desktop", exact: true }).click();
  await openGatewayApplication(page);
  await expect(websocket).not.toBeChecked();
});


for (const mode of ["local"] as const) {
  test(`${mode} API route recovery switch saves and retains its state`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true });
    await page.goto("/");
    await openGatewayRules(page);
    const recovery = page.getByRole("checkbox", { name: "Wait for route recovery", exact: true });
    await expect(recovery).not.toBeChecked();
    await recovery.click();
    await expect(recovery).toBeChecked();
    await page.keyboard.press("Escape");
    await page.getByRole("tab", { name: "Claude Desktop", exact: true }).click();
    await page.getByRole("button", { name: "Request rules", exact: true }).click();
    await expect(recovery).toBeChecked();
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "Overview", exact: true }).click();
    await openGatewayRules(page);
    await expect(recovery).toBeChecked();
    await recovery.click();
    await expect(recovery).not.toBeChecked();
    const values = await page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { enabled?: boolean } } }>;
    }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "set_local_chatgpt_retry_until_available")
      .map((call) => call.args.input?.enabled));
    expect(values).toEqual([true, false]);
  });
}


test("SIWC output limits need no compatibility switch", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await openGatewayRules(page);
  const toggle = page.getByRole("checkbox", { name: /SIWC/ });
  await expect(toggle).toHaveCount(0);
  await expect(page.getByRole("checkbox", { name: "Wait for route recovery", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await openGatewayApplication(page);
  await openGatewayRules(page);
  await expect(toggle).toHaveCount(0);
  const calls = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__);
  expect(calls.some((call) => call.command === "set_local_siwc_output_limit_compatibility")).toBe(false);
  expect(calls.some((call) => ["stop_managed_codex_profile", "launch_managed_codex_profile", "stop_local_gateway"].includes(call.command))).toBe(false);
});

test("Access has no account policy opt-out or worker controls", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", accountRouteKinds: ["codex", "siwc", "siwc", "excel_bps"] });
  await page.setViewportSize({ width: 840, height: 640 });
  await page.goto("/");
  await openGatewayRules(page);
  const settings = page.locator(".integrations-page");
  await expect(settings.getByRole("tab", { name: "Accounts", exact: true })).toHaveCount(0);
  await expect(settings.getByRole("checkbox", { name: "Reject model substitution" })).toHaveCount(0);
  await expect(settings.getByRole("heading", { name: "SIWC transport" })).toHaveCount(0);
  await expect(settings.getByRole("textbox", { name: "Codex CLI for App Server" })).toHaveCount(0);
});

test("local commands are reachable from the operational UI", async ({ page }) => {
  await installTauriMock(page, {
    platform: "linux",
    mode: "local", locale: "en", populated: true, accountOAuthClientKind: "excel_bps",
    importDescription: "# Seller package\n\n- Two Business accounts",
    sourceDetectedModelPrices: {
      "gpt-5.4": {
        inputMicroUsdPerMillion: 1_000_000,
        cachedInputMicroUsdPerMillion: 250_000,
        outputMicroUsdPerMillion: 2_000_000,
      },
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.getByRole("tab", { name: "Accounts" })).toBeVisible();
  await expect(page.getByRole("tab").allTextContents()).resolves.toEqual(["Accounts", "Sources", "Proxies", "Automations", "Trash"]);
  await page.getByRole("tab", { name: "Sources" }).click();
  const sourceRow = page.locator(".source-card").filter({ hasText: "Example compatible API" });
  await sourceRow.getByRole("button", { name: "Launch", exact: true }).click();
  await page.getByRole("dialog", { name: "Where do you want to launch this source?" }).getByRole("button", { name: "ChatGPT", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string }> }).__TAURI_TEST_INVOKES__.some((call) => call.command === "launch_codex_source"))).toBe(true);
  await editSource(sourceRow);
  const sourceDialog = page.getByRole("dialog", { name: "Edit source" });
  await expect(sourceDialog.locator('[role="tablist"]').first().getByRole("tab")).toHaveText(["General", "Generation", "Pricing"]);
  await expect(sourceDialog.locator(".source-routing-disclosure")).toHaveCount(0);
  await expect(sourceDialog.locator(".source-price-section")).toHaveCount(0);
  await expect(sourceDialog.locator(".source-protocol-availability")).toHaveCount(0);
  await expect(sourceDialog.getByRole("radiogroup", { name: "API source role" })).toHaveCount(0);
  await expect(sourceDialog.locator("[data-member-model-id]")).toHaveCount(0);
  await sourceDialog.getByRole("tab", { name: "Pricing" }).click();
  await expect(sourceDialog.locator(".source-price-group")).toHaveAttribute("open", "");
  await sourceDialog.getByRole("textbox", { name: "Input token price for gpt-5.4", exact: true }).fill("1.25");
  await sourceDialog.getByRole("textbox", { name: "Output token price for gpt-5.4", exact: true }).fill("3.5");
  await sourceDialog.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => page.evaluate(() => {
    const call = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { modelPriceOverrides?: Record<string, unknown> } } }> }).__TAURI_TEST_INVOKES__.findLast((item) => item.command === "update_local_source");
    return call?.args.input?.modelPriceOverrides?.["gpt-5.4"];
  })).toEqual({
    inputMicroUsdPerMillion: 1_250_000,
    cachedInputMicroUsdPerMillion: 250_000,
    outputMicroUsdPerMillion: 3_500_000,
  });
  await page.getByRole("tab", { name: "Accounts" }).click();
  await page.getByRole("button", { name: "Sign in" }).first().click();
  const oauthDialog = page.getByRole("dialog", { name: "Sign in" });
  await expect(oauthDialog.getByRole("timer")).toHaveCount(0);
  await expect(oauthDialog.getByRole("radio", { name: "Codex", exact: true })).toBeChecked();
  await oauthDialog.getByText("SIWC", { exact: true }).click();
  await expect(oauthDialog.getByRole("button", { name: "Copy sign-in link" })).toHaveCount(0);
  const open = oauthDialog.getByRole("button", { name: "Open sign-in window", exact: true });
  await expect(open).toBeEnabled();
  await open.click();
  await expect(oauthDialog.getByRole("timer")).toBeVisible();
  const reopen = oauthDialog.getByRole("button", { name: /Open again in|Reopen sign-in window/ });
  await expect(reopen).toBeDisabled();
  await expect(reopen).toBeEnabled({ timeout: 4_000 });
  await reopen.click();
  await expect(reopen).toBeDisabled();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string }> }).__TAURI_TEST_INVOKES__.some((call) => call.command === "resume_codex_oauth"))).toBe(true);
  await expect(oauthDialog.getByText("Sign-in did not finish automatically", { exact: true })).toHaveCount(0);
  await oauthDialog.getByRole("button", { name: "Close" }).click();

  const importDialog = await openAccountImport(page, "files");
  await importDialog.getByRole("button", { name: "Options" }).click();
  await expect(importDialog.getByText("Package description")).toBeVisible();
  await importDialog.getByText("Package description", { exact: true }).click();
  await expect(importDialog.getByRole("heading", { name: "Seller package" })).toBeVisible();
  const imported = importDialog.getByLabel("Select Imported account for import");
  const secondImported = importDialog.getByLabel("Select Second imported account for import");
  const existing = importDialog.getByLabel("Select Existing account for import");
  await expect(imported).toBeChecked();
  await expect(secondImported).toBeChecked();
  await expect(existing).not.toBeChecked();
  await importDialog.getByLabel("Add selected to pool after import", { exact: true }).check();
  await expect(importDialog.getByLabel("Assign a stored proxy")).not.toBeChecked();
  await importDialog.getByRole("button", { name: "Add 2 accounts", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Add a regular account to the pool?", exact: true })).toHaveCount(0);
  await expect(importDialog).toBeHidden();
  const importCalls = await page.evaluate(() => {
    const calls = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { selectedItemIds?: string[]; addToPool?: boolean; discoverModels?: boolean; probeQuota?: boolean } } }> }).__TAURI_TEST_INVOKES__;
    const confirmation = calls.findLast((call) => call.command === "confirm_local_account_import")?.args.input;
    return {
      filePreviewCalls: calls.filter((call) => call.command === "preview_local_account_import_files").length,
      selected: confirmation?.selectedItemIds,
      addToPool: confirmation?.addToPool,
      discoverModels: confirmation?.discoverModels,
      probeQuota: confirmation?.probeQuota,
      assignedFree: calls.filter((call) => call.command === "assign_free_local_account_proxies").length,
    };
  });
  expect(importCalls.filePreviewCalls).toBe(1);
  expect(importCalls.selected).toEqual([
    "import_0123456789abcdef",
    "import_1111222233334444",
  ]);
  expect(importCalls.addToPool).toBe(true);
  expect(importCalls.discoverModels).toBe(false);
  expect(importCalls.probeQuota).toBe(false);
  expect(importCalls.assignedFree).toBe(0);

  await page.getByRole("tab", { name: "Automations" }).click();
  await page.getByRole("button", { name: "Edit" }).click();
  const automation = page.getByRole("dialog", { name: "Edit automation" });
  await chooseOption(page, automation, "Accounts", "account_ids");
  await automation.getByLabel("Personal Plus").check();
  await chooseOption(page, automation, "Model", "gpt-5.4-mini");
  await automation.getByRole("button", { name: "Save" }).click();
  const automationRow = page.getByRole("table", { name: "Automations" })
    .getByRole("row").filter({ hasText: "Start quota countdown" });
  await expect(automationRow).toContainText("Personal Plus");
  await expect(page.getByRole("columnheader", { name: "Quota" })).toHaveCount(0);
  await expect(automationRow).not.toContainText("Relay sends a short request");
  await expect(automationRow).not.toContainText("Secondary");
  await automationRow.getByText("Start quota countdown", { exact: true }).hover();
  await expect(page.getByRole("tooltip")).toContainText("Relay sends a short request after the primary quota recovers.");
  await expect(page.getByRole("tooltip")).toContainText("gpt-5.4-mini");
  await expect(automationRow.getByRole("button", { name: "Test" })).toHaveCount(0);

  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Pool member policy: Example compatible API" }).click();
  const sourcePolicy = page.getByRole("dialog", { name: "Pool member policy", exact: true });
  await sourcePolicy.getByRole("switch", { name: "Allow gpt-5.4", exact: true }).uncheck();
  await sourcePolicy.getByRole("tab", { name: "Settings", exact: true }).click();
  await chooseOption(page, sourcePolicy, "Recovery check", "60");
  await expect(sourcePolicy.getByRole("switch", { name: "Assign new requests" })).toHaveCount(0);
  await sourcePolicy.getByRole("button", { name: "Save policy" }).click();
  await page.getByRole("button", { name: "Pool member policy: Personal Plus" }).click();
  await page.getByRole("switch", { name: "Allow gpt-5.4", exact: true }).uncheck();
  await page.getByRole("dialog").getByRole("tab", { name: "Settings", exact: true }).click();
  await page.getByRole("switch", { name: "Assign new requests" }).uncheck();
  await page.getByLabel("Subscription cost").fill("25.50");
  await page.getByRole("button", { name: "Save policy" }).click();
  await expect(page.getByText("Saved.")).toBeVisible();

  await page.getByRole("button", { name: "Access", exact: true }).click();
  await expect(page.locator(".gateway-page")).toBeVisible();
  await page.getByRole("button", { name: "Restart API" }).click();
  await page.getByRole("button", { name: "Port and network", exact: true }).click();
  await page.getByRole("spinbutton", { name: "Port" }).fill("15001");
  await page.getByRole("spinbutton", { name: "Port" }).press("Enter");
  await expect(page.getByRole("spinbutton", { name: "Port" })).toHaveValue("15001");
  await expect(page.getByText("http://127.0.0.1:15001/v1")).toBeVisible();
  await page.keyboard.press("Escape");
  await openGatewayApplication(page);
  await expect(page.locator(".integration-chatgpt-settings")).toBeVisible();
  const accountBinding = page.getByRole("button", { name: /^Account:/ });
  await expect(accountBinding).toHaveAttribute("data-value", "none");
  await accountBinding.click();
  // No Excel account can be used for voice. The existing Codex login is independent.
  await expect(page.getByRole("option")).toHaveText(["Current Codex account", "Without account"]);
  await page.keyboard.press("Escape");
  const gatewayCalls = await page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: { port?: number } }> }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "restart_local_gateway" || call.command === "update_local_gateway_port"));
  expect(gatewayCalls).toEqual([{ command: "restart_local_gateway", args: {} }, { command: "update_local_gateway_port", args: { port: 15001 } }]);
  const policyCalls = await page.evaluate(() => {
    const calls = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }> }).__TAURI_TEST_INVOKES__;
    return Object.fromEntries(calls
      .filter((call) => ["update_local_source", "test_quota_wake_automation", "update_local_account"].includes(call.command))
      .map((call) => [call.command, call.args]));
  });
  expect(policyCalls.update_local_source).toMatchObject({ input: { wireApi: "responses", protocolBindings: [{ wireApi: "responses", modelIds: ["gpt-5.4", "gpt-5.4-mini"] }], models: ["gpt-5.4", "gpt-5.4-mini"], allowedModels: [], excludedModels: ["gpt-5.4"], priority: 10, weight: 100, recoveryDelaySeconds: 60 } });
  expect(policyCalls.test_quota_wake_automation).toBeUndefined();
  expect(policyCalls.update_local_account).toMatchObject({ input: { draining: true, allowedModels: [], excludedModels: ["gpt-5.4"], purchaseCostMicroUsd: 25_500_000 } });
});

test("reset credits are visible and require explicit account confirmation", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();

  const reset = page.getByRole("button", { name: "Reset available: 1 · Reset weekly quota", exact: true });
  await expect(reset).toBeVisible();
  const now = new Date("2026-11-20T12:00:00Z");
  await page.clock.install({ time: now });
  await page.clock.pauseAt(new Date(now.getTime() + 1_000));
  await reset.click();
  const dialog = page.getByRole("dialog", { name: "Do you want to reset the weekly quota?" });
  await expect(dialog.getByRole("button")).toHaveCount(2);
  await expect(dialog.locator(".relay-dialog-body")).toBeHidden();
  const yes = dialog.getByRole("button", { name: /^Yes/ });
  await expect(yes).toHaveText("Yes (3)");
  await expect(yes).toBeDisabled();
  await page.keyboard.press("Enter");
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "No", exact: true })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "No", exact: true })).toBeFocused();
  await page.clock.runFor(1_000);
  await expect(yes).toHaveText("Yes (2)");
  await page.clock.runFor(1_000);
  await expect(yes).toHaveText("Yes (1)");
  await page.clock.runFor(999);
  await expect(yes).toBeDisabled();
  await page.clock.runFor(1);
  await expect(yes).toHaveText("Yes");
  await expect(yes).toBeEnabled();
  expect(await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "consume_local_reset_credit"))).toHaveLength(0);
  await dialog.getByRole("button", { name: "No", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(reset).toBeVisible();

  await reset.click();
  await expect(yes).toHaveText("Yes (3)");
  await expect(yes).toBeDisabled();
  await page.clock.runFor(3_000);
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  await expect(yes).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("button", { name: /Reset available: 0/ })).toHaveCount(0);

  const calls = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { accountId?: string } }>;
  }).__TAURI_TEST_INVOKES__);
  expect(calls.filter((call) => call.command === "get_local_reset_credits")).toHaveLength(0);
  expect(calls.filter((call) => call.command === "consume_local_reset_credit")).toHaveLength(1);
  expect(calls.filter((call) => call.command === "consume_local_reset_credit").at(-1)?.args.accountId).toBe("account_synthetic");
});

for (const dismissal of ["No", "Escape", "backdrop"] as const) {
  test(`reset countdown cancels through ${dismissal} and restarts on reopening`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const reset = page.locator(".reset-credits-control");
    const now = new Date("2026-11-20T12:00:00Z");
    await page.clock.install({ time: now });
    await page.clock.pauseAt(new Date(now.getTime() + 1_000));
    await reset.click();
    const dialog = page.getByRole("dialog", { name: "Do you want to reset the weekly quota?" });
    await page.clock.runFor(1_000);
    await expect(dialog.getByRole("button", { name: "Yes (2)", exact: true })).toBeDisabled();
    if (dismissal === "No") await dialog.getByRole("button", { name: "No", exact: true }).click();
    else if (dismissal === "Escape") await page.keyboard.press("Escape");
    else await page.locator(".relay-modal-backdrop").click({ position: { x: 4, y: 4 } });
    await expect(dialog).toBeHidden();
    await expect(reset).toBeFocused();
    await page.clock.runFor(3_000);
    await reset.click();
    await expect(dialog.getByRole("button", { name: "Yes (3)", exact: true })).toBeDisabled();
    await page.clock.runFor(2_000);
    await expect(dialog.getByRole("button", { name: "Yes (1)", exact: true })).toBeDisabled();
    await page.keyboard.press("Escape");
    expect(await page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string }>;
    }).__TAURI_TEST_INVOKES__.filter((call) => call.command === "consume_local_reset_credit"))).toHaveLength(0);
  });
}

test("pool summary shows the total provider credits across pooled accounts", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, accountCount: 2, providerCredits: 2.5 });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();

  const summary = page.locator(".pool-summary");
  const credits = summary.locator('[data-summary="provider-credits"]');
  await expect(summary).toHaveAttribute("data-has-provider-credits", "true");
  await expect(credits).toHaveAttribute("aria-label", "Total credits");
  await expect(credits.locator("strong")).toHaveText("5");
});

test("reset action is absent when no reset credit is available", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, resetCreditsAvailable: 0 });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.locator(".reset-credits-control")).toHaveCount(0);
});

test("source launch picker starts the selected source in OpenCode", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();

  const sourceRow = page.locator(".source-card").filter({ hasText: "Example compatible API" });
  await sourceRow.getByRole("button", { name: "Launch", exact: true }).click();
  const picker = page.getByRole("dialog", { name: "Where do you want to launch this source?" });
  await picker.getByRole("button", { name: "OpenCode", exact: true }).click();
  await expect(page.getByText("Client launched.", { exact: true })).toBeVisible();

  const calls = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
  }).__TAURI_TEST_INVOKES__);
  expect(calls.find((call) => call.command === "launch_opencode_source")?.args).toEqual({ sourceId: "source_synthetic" });
  expect(calls.map((call) => call.command)).not.toContain("launch_codex_source");
  await expect.poll(() => page.evaluate(() => localStorage.getItem("relay.directSourceId"))).toBe("source_synthetic");
});

for (const nav of ["Connections", "Pool"] as const) {
  test(`${nav} keeps reset refresh failures visible after the last credit is consumed`, async ({ page }) => {
    await installTauriMock(page, {
      mode: "local", locale: "en", populated: true,
      resetCreditsRefreshError: "Quota unavailable: token=synthetic-reset-secret",
    });
    await page.goto("/");
    await page.getByRole("button", { name: nav, exact: true }).click();
    await page.locator(".reset-credits-control").click();
    await page.getByRole("dialog", { name: "Do you want to reset the weekly quota?" }).getByRole("button", { name: "Yes", exact: true }).click();
    const error = page.locator(".reset-credits-inline-error");
    await expect(error).toContainText("Reset was applied, but quota refresh failed");
    await expect(error).toContainText("instead of using another reset");
    await expect(error).not.toContainText("Quota unavailable");
    await expect(error).not.toContainText("synthetic-reset-secret");
    await expect(page.locator(".reset-credits-control")).toHaveCount(0);
  });
}

test("reset rejection uses redacted diagnostics and leaves the credit available", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true,
    resetCreditsError: 'Reset rejected: {"token":"synthetic-reset-secret"}',
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.locator(".reset-credits-control").click();
  await page.getByRole("dialog", { name: "Do you want to reset the weekly quota?" }).getByRole("button", { name: "Yes", exact: true }).click();
  const error = page.locator(".reset-credits-inline-error");
  await expect(error).toContainText("Reset not confirmed. Refresh the quota and check remaining resets");
  await expect(error).not.toContainText("Reset rejected");
  await expect(error).not.toContainText("synthetic-reset-secret");
  await expect(page.getByRole("button", { name: "Reset available: 1 · Reset weekly quota", exact: true })).toBeEnabled();
});

test("secret fields expose themed copy and reveal controls without native duplicates", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await page.getByRole("button", { name: "Add source", exact: true }).click();
  await page.getByRole("radio", { name: /^OpenAI/ }).click();
  await expect(page.locator(".secret-field")).toHaveCount(1);
  await expect(page.locator(".secret-field-actions button")).toHaveCount(2);
  await expect(page.locator(".secret-field-actions button[aria-pressed]")).toHaveCount(1);
  await expect(page.locator(".secret-field-actions button[data-copied]")).toBeDisabled();
  const secret = page.locator(".secret-field input");
  await secret.fill("synthetic-api-key");
  await secret.press("ControlOrMeta+A");
  await secret.press("ControlOrMeta+C");
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("synthetic-api-key");
  await page.locator(".secret-field-actions button[data-copied]").click();
  await expect(secret).toHaveAttribute("type", "password");
});

for (const mode of ["local"] as const) {
  test(`${mode} mixed rotation reorders accounts and API providers and retains weights`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true, sourceCount: 2 });
    await page.goto("/");
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await page.getByRole("button", { name: "Pool rotation settings", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Pool rotation", exact: true });
    await dialog.getByRole("radio", { name: "Round robin", exact: true }).click();
    const order = dialog.getByRole("list", { name: "Member order" });
    await expect(order.getByRole("listitem")).toHaveCount(3);
    const api = order.locator('[data-member-id="source:source_synthetic"]');
    const account = order.locator('[data-member-id="account:account_synthetic"]');
    await api.getByRole("button", { name: "Reorder Example compatible API" }).dragTo(account);
    await expect(order.getByRole("listitem").first()).toContainText("Example compatible API");
    await dialog.getByRole("radio", { name: "Automatic", exact: true }).click();
    await dialog.getByLabel("Request share: Example compatible API", { exact: true }).fill("3");
    await dialog.getByLabel("Concurrent requests: Example compatible API", { exact: true }).fill("2");
    await dialog.getByRole("button", { name: "Close", exact: true }).last().click();
    await expect(dialog).toBeHidden();
    await page.getByRole("button", { name: "Pool rotation settings", exact: true }).click();
    await expect(dialog.getByRole("radio", { name: "Automatic", exact: true })).toHaveAttribute("aria-checked", "true");
    await expect(dialog.getByLabel("Request share: Example compatible API", { exact: true })).toHaveValue("3");
    await expect(dialog.getByLabel("Concurrent requests: Example compatible API", { exact: true })).toHaveValue("2");
    await dialog.getByRole("radio", { name: "Round robin", exact: true }).click();
    await expect(order.getByRole("listitem").first()).toContainText("Example compatible API");
    await expect(dialog.getByLabel("Request share: Example compatible API", { exact: true })).toHaveCount(0);
    await dialog.getByRole("button", { name: "Close", exact: true }).last().click();
  });
}

test("dialogs keep editable focus and close a nested option list before the dialog", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("tab", { name: "Sources" }).click();

  const sourceRow = page.locator(".source-card").filter({ hasText: "Example compatible API" });
  const sourceEdit = sourceMenu(sourceRow);
  await editSource(sourceRow);
  const sourceDialog = page.getByRole("dialog", { name: "Edit source" });
  const name = sourceDialog.getByRole("textbox", { name: "Name" });
  await name.focus();
  await page.keyboard.type("x");
  await page.keyboard.press("Backspace");
  await expect(name).toHaveValue("Example compatible API");
  await expect(name).toBeFocused();

  const save = sourceDialog.getByRole("button", { name: "Save" });
  await save.focus();
  await page.keyboard.press("Tab");
  await expect(sourceDialog.getByRole("button", { name: "Close" })).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(save).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(sourceDialog).toBeHidden();
  await expect(sourceEdit).toBeFocused();

  await page.getByRole("tab", { name: "Automations" }).click();
  const automationEdit = page.getByRole("button", { name: "Edit", exact: true });
  await automationEdit.click();
  const automationDialog = page.getByRole("dialog", { name: "Edit automation" });
  const accounts = automationDialog.getByRole("button", { name: /^Accounts:/ });
  await accounts.click();
  const list = page.getByRole("listbox", { name: "Accounts" });
  await expect(list).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(list).toBeHidden();
  await expect(automationDialog).toBeVisible();
  await expect(accounts).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(automationDialog).toBeHidden();
  await expect(automationEdit).toBeFocused();
});
