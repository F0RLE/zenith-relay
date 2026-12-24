import { expect, test, type Page } from "../../support/bun-playwright";
import { trackOverviewRefresh } from "@shared/test-fixtures/overviewPalette";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

test("Overview restores a hidden route as one card without merging unrelated identical labels", async ({ page }) => {
  await installTauriMock(page, {
    locale: "en", populated: true, accountRouteKinds: ["siwc", "excel_bps", "codex", "codex"],
    accountRouteGroups: [{ members: [0, 1, 2], selected: 0 }],
  });
  await page.addInitScript(() => localStorage.setItem("relay.overviewAnalyticsScope", "account:account_synthetic_2"));
  await page.goto("/");
  await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");
  await expect.poll(() => page.evaluate(() => localStorage.getItem("relay.overviewAnalyticsScope"))).toBe("account:account_synthetic_1");
  await page.getByRole("button", { name: /Analytics connection/ }).click();
  await expect(page.getByRole("option", { name: /^Account ·/ })).toHaveCount(2);
  const reads = await page.evaluate(() => (window as TestWindow).__TAURI_TEST_INVOKES__.filter(call => call.command === "get_local_usage_page"));
  expect(reads.at(-1)?.args.accountCardId).toBe("account_synthetic_1");
  expect(reads.at(-1)?.args.input).not.toHaveProperty("sourceOrAccountQuery");
});

test("first use leads to connection setup without hiding API controls", async ({ page }) => {
  await page.setViewportSize({ width: 840, height: 560 });
  await installTauriMock(page, { mode: "local", locale: "ru", populated: false, gatewayRunning: false });
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Первая настройка: 1 из 3" });
  await expect(trigger).toBeInViewport({ ratio: 1 });
  const add = page.getByRole("button", { name: "Аккаунт или провайдер" });
  await expect(add).toBeHidden();
  await expect(page.getByRole("button", { name: "Запустить API", exact: true })).toBeEnabled();
  await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");
  await expect(page.locator(".overview-no-requests")).toBeVisible();
  await expect(page.locator(".overview-metrics")).toBeVisible();
  await expect(page.locator(".relay-content .setup-panel")).toHaveCount(0);
  await trigger.press("Enter");
  await expect(add).toBeFocused();
  await expect(add).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
  await trigger.click();
  await add.press("Enter");
  await expect(page.locator('[data-action="connection"]')).toBeFocused();
  await expect(add).toBeHidden();
  await expect(page.getByRole("tab", { name: "Источники API", exact: true })).toBeVisible();
  await expect(page.getByRole("tab", { name: "Учётные записи", exact: true })).toBeVisible();
});

test("a quiet period keeps metrics and filters instead of empty request graphs", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, usagePresent: false });
  await page.goto("/");
  await expect(page.getByText("No requests in this period")).toBeVisible();
  await expect(page.locator(".overview-metrics > div").last().locator("strong")).toHaveText("0");
  await expect(page.getByRole("button", { name: /Analytics connection:/ })).toBeVisible();
  await expect(page.locator(".sidebar-setup, .overview-chart:not(.weekly-capacity)")).toHaveCount(0);
});

type TestWindow = Window & {
  __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
  __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
  __ANALYTICS_PENDING__?: boolean;
  __RELEASE_ANALYTICS__?: () => void;
  __FINISH_MEMBERSHIP__?: () => void;
};

const setupCalls = (page: Page) => page.evaluate(() => (window as TestWindow).__TAURI_TEST_INVOKES__.filter(call => [
  "set_local_pool_membership", "start_local_gateway", "attach_codex_to_local_gateway",
  "connect_claude_desktop", "connect_opencode_to_local_gateway", "launch_managed_codex_profile",
  "set_local_codex_text_models", "launch_claude_desktop", "restart_opencode_app",
].includes(call.command)));

async function firstSignIn(page: Page, method = "SIWC") {
  await page.goto("/");
  await page.getByRole("button", { name: "Account or provider" }).press("Enter");
  const signIn = page.locator('[data-action="connection"]');
  await expect(signIn).toBeFocused();
  await signIn.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Sign in", exact: true });
  await expect(dialog.getByRole("radio", { name: "SIWC" })).toBeChecked();
  if (method !== "SIWC") await dialog.getByText(method, { exact: true }).click();
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
}

async function follow(page: Page, label: string, action: string) {
  const step = page.locator(".setup-panel").getByRole("button", { name: label, exact: true });
  await expect(step).toHaveAccessibleDescription("Pool");
  await step.press("Enter");
  const button = page.locator(`[data-action="${action}"]`);
  await expect(button).toBeFocused();
  await expect(button).toHaveCSS("outline-style", "solid");
  await expect(button).toBeInViewport({ ratio: 1 });
  return button;
}

async function addToPool(page: Page) {
  const add = await follow(page, "Add to pool", "pool-add");
  expect(await setupCalls(page)).toEqual([]);
  await add.click();
  const dialog = page.getByRole("dialog", { name: "Add connections to pool" });
  await dialog.getByRole("checkbox", { name: "Select shown", exact: true }).check();
  await dialog.getByRole("button", { name: "Add selected (1)" }).click();
}

async function selectApp(page: Page, app: string) {
  const connect = await follow(page, "Connect an app", "pool-connect");
  await connect.press("Enter");
  await page.getByRole("dialog", { name: "Connect an application" }).getByRole("button", { name: app, exact: true }).click();
}

test("the guide highlights each prerequisite without changing it or bypassing profile confirmation", async ({ page }) => {
  await installTauriMock(page, { populated: false, gatewayRunning: false, profileSwitchBackupPrompt: true, quotaAvailable: true });
  await firstSignIn(page);
  await addToPool(page);
  await selectApp(page, "ChatGPT");
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator(".setup-glints")).toHaveCount(0);
  expect((await setupCalls(page)).map(call => call.command)).toEqual(["set_local_pool_membership"]);
  await selectApp(page, "ChatGPT");
  await page.getByRole("button", { name: "Save and continue" }).click();
  await expect(page.locator(".setup-panel li[data-done=true]")).toHaveCount(3);
  await expect(page.locator('.setup-panel [aria-current="step"] .setup-glints')).toHaveCount(1);
  const calls = await setupCalls(page);
  expect(calls.map(call => call.command)).toEqual(["set_local_pool_membership", "start_local_gateway", "attach_codex_to_local_gateway", "launch_managed_codex_profile"]);
  expect(calls[0]?.args).toEqual({ input: { accountIds: ["account_synthetic"], sourceIds: [], inPool: true } });
  expect(calls[2]?.args).toEqual({ boundOauthAccountId: null, disableOauthBinding: true });
  await expect(page.locator(".sidebar-setup")).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem("relay.firstSetup"))).toBe("off");
});

test("reduced motion keeps the completed steps and dismisses the guide without animation events", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await installTauriMock(page, { populated: true, gatewayRunning: true });
  await page.addInitScript(() => localStorage.setItem("relay.firstSetup", "active"));
  await page.goto("/");
  const guide = page.locator(".sidebar-setup");
  await expect(guide.locator("li[data-done=true]")).toHaveCount(3);
  await expect(guide.locator(".setup-index svg").last()).toHaveCSS("opacity", "1");
  expect(await guide.evaluate(node => node.getAnimations({ subtree: true }).length)).toBe(0);
  await expect(guide).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem("relay.firstSetup"))).toBe("off");
});

for (const [app, command] of [["OpenCode", "connect_opencode_to_local_gateway"], ["Claude Desktop", "connect_claude_desktop"]]) {
  test(`the guide recognizes a manually added API provider and a confirmed ${app} profile`, async ({ page }) => {
    await installTauriMock(page, { populated: false, gatewayRunning: true });
    await page.addInitScript(() => localStorage.setItem("relay.launchApplicationAfterConnect", "0"));
    await page.goto("/");
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await page.getByRole("button", { name: "New provider", exact: true }).click();
    const form = page.getByRole("dialog", { name: "Add API source", exact: true });
    await form.getByRole("radio", { name: "OpenAI", exact: true }).click();
    await form.getByLabel("Upstream API key", { exact: true }).fill("synthetic-test");
    await form.getByRole("button", { name: "Add source", exact: true }).click();
    await expect(page.locator(".setup-panel li[data-done=true]")).toHaveCount(1);
    await selectApp(page, app);
    await expect(page.locator(".setup-panel li[data-done=true]")).toHaveCount(3);
    expect((await setupCalls(page)).map(call => call.command)).toEqual(["set_local_pool_membership", command]);
  });
}

test("closing persists until Help reopens the guide and never changes a connection", async ({ page }) => {
  await installTauriMock(page, { populated: false, gatewayRunning: false, theme: "dark" });
  await page.goto("/");
  const add = page.getByRole("button", { name: "Account or provider" });
  await add.click();
  const signIn = page.locator('[data-action="connection"]');
  await signIn.press("Enter");
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(signIn).toBeFocused();
  expect(await page.evaluate(() => localStorage.getItem("relay.codexSetup"))).toBeNull();
  await expect(page.locator(".setup-panel button")).toHaveCount(3);
  await expect(page.locator(".setup-panel .relay-language-picker")).toBeVisible();
  await page.getByRole("button", { name: "Don’t show again" }).click();
  await expect(add).toHaveCount(0);
  await expect(signIn).toBeVisible();
  await page.getByRole("button", { name: "Overview", exact: true }).click();
  await expect(add).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem("relay.firstSetup"))).toBe("off");
  await page.reload();
  await expect(page.locator(".overview-no-requests")).toBeVisible();
  await expect(add).toHaveCount(0);
  await page.getByRole("button", { name: "Help", exact: true }).click();
  await page.getByRole("button", { name: "Open guide", exact: true }).press("Enter");
  await expect(add).toBeFocused();
  await add.click();
  await expect(page.getByRole("tab", { name: "Sources" })).toBeVisible();
  expect(await setupCalls(page)).toEqual([]);
});

test("a native Codex sign-in does not grant text routing or pool membership", async ({ page }) => {
  await installTauriMock(page, { populated: false, gatewayRunning: false });
  await firstSignIn(page, "Codex");
  await expect(page.locator("button.setup-step")).toHaveAccessibleName("Review connections");
  expect(await setupCalls(page)).toEqual([]);
});

test("after partial setup a retry keeps membership and a running API", async ({ page }) => {
  await installTauriMock(page, { populated: false, gatewayRunning: false, quotaAvailable: true, profileSwitchError: true });
  await firstSignIn(page);
  await addToPool(page);
  await selectApp(page, "ChatGPT");
  await expect(page.locator(".global-feedback.error")).toBeVisible();
  await selectApp(page, "ChatGPT");
  await expect.poll(async () => (await setupCalls(page)).map(call => call.command)).toEqual([
    "set_local_pool_membership", "start_local_gateway", "attach_codex_to_local_gateway", "attach_codex_to_local_gateway",
  ]);
  await expect(page.locator(".setup-panel li[data-done=true]")).toHaveCount(1);
});

test("a stopped API cannot pass verification; a retry respects the launch opt-out", async ({ page }) => {
  await installTauriMock(page, { populated: false, gatewayRunning: true, quotaAvailable: true });
  await page.addInitScript(() => localStorage.setItem("relay.launchApplicationAfterConnect", "0"));
  await firstSignIn(page);
  await addToPool(page);
  await page.getByRole("button", { name: "Overview", exact: true }).click();
  await page.getByRole("button", { name: "Stop API" }).click();
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
  await expect(page.locator(".setup-glints")).toHaveCount(0);
  await selectApp(page, "ChatGPT");
  await expect(page.locator(".setup-panel li[data-done=true]")).toHaveCount(3);
  expect((await setupCalls(page)).map(call => call.command)).toEqual([
    "set_local_pool_membership", "start_local_gateway", "attach_codex_to_local_gateway",
  ]);
});

for (const problem of ["profile", "models", "launch"] as const) {
  test(`the local check distinguishes a ${problem} failure from successful setup`, async ({ page }) => {
    await installTauriMock(page, { populated: false, gatewayRunning: false, quotaAvailable: true, theme: "dark" });
    await firstSignIn(page);
    await addToPool(page);
    await page.evaluate(problem => {
      const host = window as TestWindow;
      const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      let fail = true;
      let attached = false;
      host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
        if (fail && problem === "launch" && command === "launch_managed_codex_profile") {
          fail = false;
          throw { code: "io_error", message: "Synthetic launch error" };
        }
        const result = await invoke(command, args, options);
        if (problem !== "launch" && command === "attach_codex_to_local_gateway") {
          attached = fail;
          fail = false;
        }
        if (attached && command === "get_application_upstream_protocol" && (args as {application:string}).application === "chatgpt") {
          return { ...result as object, ...(problem === "models" ? { available: ["auto"] } : { reconnectRequired: true }) };
        }
        return result;
      };
    }, problem);
    await selectApp(page, "ChatGPT");
    if (problem === "launch") {
      await page.locator(".global-feedback-error-trigger").click();
      await expect(page.locator(".global-feedback-error-dialog")).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(page.locator(".global-feedback.error, .global-feedback-error-dialog")).toHaveCount(0);
    }
    await expect(page.locator("button.setup-step")).toHaveAccessibleName(problem === "models" ? "Check models" : "Connect an app");
    await expect(page.locator(".setup-panel li[data-done=true]")).toHaveCount(1);
    if (problem === "models") {
      await page.getByRole("button", { name: "Check models" }).click();
      await expect(page.locator('.relay-page[data-view="models"]')).toBeVisible();
      await page.locator('[data-action="pool-connect"]').click();
      await page.getByRole("dialog").getByRole("button", { name: "ChatGPT" }).click();
    } else await selectApp(page, "ChatGPT");
    await expect(page.locator(".setup-panel li[data-done=true]")).toHaveCount(3);
    const calls = await setupCalls(page);
    expect(calls.filter(call => call.command === "attach_codex_to_local_gateway")).toHaveLength(2);
    expect(calls.filter(call => call.command === "set_local_pool_membership")).toHaveLength(1);
  });
}

test("pending membership does not advance the guide or start the API on navigation", async ({ page }) => {
  await installTauriMock(page, { populated: false, gatewayRunning: false, quotaAvailable: true });
  await firstSignIn(page);
  await page.evaluate(() => {
    const host = window as TestWindow;
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "set_local_pool_membership") await new Promise<void>(resolve => { host.__FINISH_MEMBERSHIP__ = resolve; });
      return result;
    };
  });
  await addToPool(page);
  await expect.poll(() => page.evaluate(() => !!(window as TestWindow).__FINISH_MEMBERSHIP__)).toBe(true);
  await expect(page.locator("button.setup-step")).toHaveAccessibleName("Add to pool");
  expect((await setupCalls(page)).map(call => call.command)).toEqual(["set_local_pool_membership"]);
  await page.evaluate(() => (window as TestWindow).__FINISH_MEMBERSHIP__?.());
  await expect(page.getByRole("dialog", { name: "Add connections to pool" })).toBeHidden();
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.getByRole("button", { name: "Import", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Overview", exact: true }).click();
  await expect(page.locator("button.setup-step")).toHaveAccessibleName("Connect an app");
  expect((await setupCalls(page)).map(call => call.command)).toEqual(["set_local_pool_membership"]);
});

test("a saved profile cannot complete the guide while the API is stopped", async ({ page }) => {
  await installTauriMock(page, { populated: true, gatewayRunning: false });
  await page.addInitScript(() => localStorage.setItem("relay.firstSetup", "active"));
  await page.goto("/");
  const connect = await follow(page, "Connect an app", "pool-connect");
  await connect.press("Enter");
  await expect(page.getByRole("dialog", { name: "Connect an application" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(connect).toBeFocused();
  await expect(page.locator("button.setup-step")).toHaveAccessibleName("Connect an app");
  expect(await setupCalls(page)).toEqual([]);
  expect(await page.evaluate(() => localStorage.getItem("relay.firstSetup"))).toBe("active");
});

for (const mode of ["local"] as const) {
  test(`${mode} usage revalidates cached reports after the system clock moves back`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Usage", exact: true }).click();
    await expect(page.locator(".usage-request-table tbody tr")).toHaveCount(1);
    const command = "get_local_usage_page";
    const before = await page.evaluate((command) => (window as TestWindow).__TAURI_TEST_INVOKES__.filter((call) => call.command === command).length, command);
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await expect(page.getByRole("button", { name: "Connections", exact: true })).toHaveAttribute("aria-current", "page");
    await page.evaluate(() => { const now = Date.now; Date.now = () => now() - 60_000; });
    await page.getByRole("button", { name: "Usage", exact: true }).click();
    await expect.poll(() => page.evaluate((command) => (window as TestWindow).__TAURI_TEST_INVOKES__.filter((call) => call.command === command).length, command)).toBeGreaterThan(before);
  });
}

test("a write on Pool invalidates even a just-read Overview without polling offscreen", async ({ page }) => {
  await page.clock.setFixedTime(new Date("2026-10-21T12:30:00Z"));
  await installTauriMock(page, { locale: "en", populated: true });
  await page.goto("/");
  const errors = page.locator(".overview-metrics > div").last().locator("strong");
  const reads = () => page.evaluate(() => (window as TestWindow).__TAURI_TEST_INVOKES__
    .filter(call => call.command === "get_local_usage_page").length);
  await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");
  const initial = await reads();
  const pool = async () => {
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "pool");
  };
  const overview = async () => {
    await page.getByRole("button", { name: "Overview", exact: true }).click();
    await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");
  };
  await pool();
  await overview();
  expect(await reads()).toBe(initial);
  await pool();
  await page.evaluate(() => {
    const native = (window as TestWindow).__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    native.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "get_local_usage_page") {
        const { totals } = result as { totals: { requests: number; successfulRequests: number } };
        totals.requests = totals.successfulRequests + 7;
      }
      return result;
    };
  });
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  expect(await reads()).toBe(initial);
  await overview();
  await expect(errors).toHaveText("7");
  expect(await reads()).toBe(initial + 1);
});

test("a new connection filter clears the previous report while loading", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await expect(page.locator(".overview-chart.tokens .overview-chart-summary")).toHaveText("28");
  const charts = await trackOverviewRefresh(page, expect);
  await page.evaluate(() => {
    const host = window as TestWindow;
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = (command, args, options) => {
      if (command !== "get_local_usage_page") return invoke(command, args, options);
      host.__ANALYTICS_PENDING__ = true;
      return new Promise((resolve, reject) => {
        host.__RELEASE_ANALYTICS__ = () => { void invoke(command, args, options).then(resolve, reject); };
      });
    };
  });
  await page.getByRole("button", { name: /Analytics connection:/ }).click();
  await page.getByRole("option", { name: "API · Example compatible API", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as TestWindow).__ANALYTICS_PENDING__)).toBe(true);
  await expect(page.locator(".overview-analytics")).not.toHaveClass(/has-data/);
  await expect(page.locator(".overview-chart.tokens")).toHaveCount(0);
  await expect(page.locator(".overview-loading.tokens")).toBeVisible();
  await charts.pending();
  await page.evaluate(() => (window as TestWindow).__RELEASE_ANALYTICS__?.());
  await expect(page.locator(".overview-analytics")).toHaveClass(/has-data/);
  await expect(page.locator(".overview-analytics")).toHaveAttribute("aria-busy", "false");
  await charts.ready();
});

test("an incomplete native projection does not replace Overview with empty analytics", async ({ page }) => {
  // Keep the two reads in the same hourly scope.
  await page.clock.setFixedTime(new Date("2026-10-21T12:30:00Z"));
  await installTauriMock(page, { locale: "en", populated: true });
  await page.goto("/");
  const overview = page.locator(".overview-analytics");
  const usage = overview.locator(".overview-chart.tokens .overview-chart-summary");
  await expect(usage).toHaveText("28");
  await page.evaluate(() => {
    const host = window as TestWindow;
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "get_local_usage_page") delete (result as { buckets?: unknown }).buckets;
      return result;
    };
  });
  await emitTauriEvent(page, "zenith-usage-recorded", null);
  await expect(overview.getByRole("alert")).toBeVisible();
  await expect(usage).toHaveText("28");
  await page.getByRole("tab", { name: "7 days", exact: true }).click();
  await expect(overview.getByRole("alert")).toBeVisible();
  await expect(overview).not.toHaveClass(/has-data/);
  await expect(usage).toHaveCount(0);
});

for (const legacy of [false, true]) {
  test(`${legacy ? "legacy" : "current"} valid persisted analytics remain available offline`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true });
    await page.goto("/");
    await expect(page.locator(".overview-chart.tokens .overview-chart-summary")).toHaveText("28");
    await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("relay.overviewAnalyticsCache.v1") ?? "[]").length)).toBeGreaterThan(0);
    if (legacy) await page.evaluate(() => {
      const key = "relay.overviewAnalyticsCache.v1";
      const entries = JSON.parse(localStorage.getItem(key)!) as Array<{ value: {
        totals: Record<string, unknown>; buckets: Array<{ totals: Record<string, unknown> }>;
      } }>;
      for (const { value } of entries) {
        for (const totals of [value.totals, ...value.buckets.map((bucket) => bucket.totals)]) {
          delete totals["cacheWriteInputTokens"];
          delete totals["cacheWriteInputSamples"];
          delete totals["cacheRateInputTokens"];
          delete totals["cacheRateCachedInputTokens"];
        }
      }
      localStorage.setItem(key, JSON.stringify(entries));
    });
    await page.addInitScript(() => {
      const host = window as TestWindow;
      const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      host.__TAURI_INTERNALS__.invoke = (command, args, options) => command === "get_local_usage_page"
        ? Promise.reject(new Error("Synthetic offline analytics")) : invoke(command, args, options);
    });
    await page.reload();
    await expect(page.locator(".overview-analytics").getByRole("alert")).toBeVisible();
    await expect(page.locator(".overview-chart.tokens .overview-chart-summary")).toHaveText("28");
  });
}

for (const invalid of ["bucket", "totals"] as const) {
  test(`a persisted invalid ${invalid} cannot crash Overview`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true });
    await page.goto("/");
    await expect(page.locator(".overview-analytics")).toHaveClass(/has-data/);
    await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("relay.overviewAnalyticsCache.v1") ?? "[]").length)).toBeGreaterThan(0);
    await page.evaluate((invalid) => {
      const key = "relay.overviewAnalyticsCache.v1";
      const entries = JSON.parse(localStorage.getItem(key)!) as Array<{ value: { totals: unknown; buckets: unknown[] } }>;
      for (const entry of entries) {
        if (invalid === "bucket") entry.value.buckets = [null];
        else entry.value.totals = {};
      }
      localStorage.setItem(key, JSON.stringify(entries));
    }, invalid);
    await page.addInitScript(() => {
      const host = window as TestWindow;
      const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      host.__TAURI_INTERNALS__.invoke = (command, args, options) => command === "get_local_usage_page"
        ? Promise.reject(new Error("Synthetic offline analytics")) : invoke(command, args, options);
    });
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.reload();
    await expect(page.getByRole("heading", { name: "Overview", exact: true })).toBeVisible();
    await expect(page.locator(".overview-analytics").getByRole("alert")).toBeVisible();
    await expect(page.locator(".overview-analytics")).not.toHaveClass(/has-data/);
    expect(errors).toEqual([]);
  });
}
