import { expect, test, type Page } from "../../support/bun-playwright";
import { checkEmailOnlyDetails, checkQuotaSignInChoices } from "@shared/test-fixtures/accountActions";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";
import type { AccountSummary, CandidateRuntimeSnapshot, PoolRotationView, RuntimeSnapshot } from "@/features/relay/api/types";

async function openSiwc(page: Page, locale = "en") {
  await page.goto("/");
  await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
}

function invocations(page: Page) {
  return page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
  }).__TAURI_TEST_INVOKES__);
}

for (const [surface, kind, locale] of [["connections", "codex", "en"], ["pool", "excel_bps", "ru"]] as const) {
  test(`unknown SIWC quota offers ${kind} sign-in without changing the ${surface} route`, async ({ page }, testInfo) => {
    const russian = locale === "ru";
    await page.clock.install();
    await installTauriMock(page, {
      populated: true, usageActive: false, locale, theme: russian ? "dark" : "light",
      accountRouteKinds: ["siwc"], quotaAvailable: true, oauthCompletedRouteKind: kind,
      accountRouteProxies: [{ proxyMode: russian ? "account" : "common" }], commonProxyConfigured: !russian,
      proxyCount: 0,
    });
    await page.goto("/");
    await page.getByRole("button", {
      name: surface === "pool" ? "Пул" : "Connections", exact: true,
    }).click();
    const card = page.locator(surface === "pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
    await expect(card.getByRole("button", { name: russian ? "Войти заново через SIWC" : "Sign in again with SIWC", exact: true })).toHaveCount(0);
    const signIn = card.getByRole("group", { name: russian ? "Войти для квоты" : "Sign in to see quota" });
    const excel = signIn.getByRole("button", { name: russian ? "Войти через Excel" : "Sign in with Excel" });
    const codex = signIn.getByRole("button", { name: russian ? "Войти через Codex" : "Sign in with Codex" });
    for (const width of [480, 1160]) {
      await page.setViewportSize({ width, height: 760 });
      const [panel, group, left, right] = await Promise.all([
        card.locator(".compact-quota-layout").boundingBox(), signIn.boundingBox(), excel.boundingBox(), codex.boundingBox(),
      ]);
      if (!panel || !group || !left || !right) throw new Error("Quota sign-in and both choices must be visible");
      expect(group.y + group.height / 2).toBeCloseTo(panel.y + panel.height / 2, 0);
      const rightEdge = right.x + right.width;
      expect((left.x + rightEdge) / 2).toBeCloseTo(panel.x + panel.width / 2, 0);
      expect(rightEdge - left.x).toBeLessThan(group.width);
      expect(right.x - (left.x + left.width)).toBeCloseTo(1, 0);
      expect(left.y).toBeCloseTo(right.y, 0);
      expect(left.width).toBeCloseTo(right.width, 0);
      if (process.env.PLAYWRIGHT_CAPTURE_QUOTA_SIGN_IN) {
        await card.screenshot({ path: testInfo.outputPath(`quota-sign-in-${width}.png`), animations: "disabled" });
      }
    }
    await checkQuotaSignInChoices(signIn, expect);
    expect((await invocations(page)).some((call) => call.command === "start_codex_oauth")).toBe(false);
    const proxyReads = async () => (await invocations(page)).filter(({ command }) => command === "get_local_proxy_pool").length;
    const before = await proxyReads();
    const client = kind === "excel_bps" ? excel : codex;
    await (kind === "excel_bps" ? codex : excel).focus();
    await page.keyboard.press(kind === "excel_bps" ? "Shift+Tab" : "Tab");
    await expect(client).toBeFocused();
    await expect(client).toHaveCSS("outline-style", "solid");
    await client.press("Enter");
    const dialog = page.getByRole("dialog", { name: russian ? "Войти" : "Sign in", exact: true });
    await expect(dialog).toBeVisible();
    await page.clock.fastForward(11 * 60_000);
    const timer = dialog.getByRole("timer");
    const starts = async () => (await invocations(page)).filter(({ command }) => command === "start_codex_oauth");
    expect(await starts()).toHaveLength(0);
    await expect(timer).toHaveCount(0);
    await expect(dialog.getByRole("radio")).toHaveCount(0);
    if (russian) await page.setViewportSize({ width: 390, height: 760 });
    const open = dialog.getByRole("button", { name: russian ? "Войти через Excel с прокси" : "Continue with Codex via proxy", exact: true });
    await expect(open).toBeInViewport({ ratio: 1 });
    await expect(dialog.locator(".oauth-open-lock")).toHaveCount(0);
    expect(await open.locator("span").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    if (process.env.PLAYWRIGHT_CAPTURE_QUOTA_SIGN_IN) {
      await dialog.screenshot({ path: testInfo.outputPath(`quota-proxy-${locale}.png`), animations: "disabled" });
    }
    await expect(dialog.locator(".oauth-copy-link")).toHaveCount(0);
    await open.click();
    if (kind === "codex") await page.clock.fastForward(30_000);
    await expect(dialog.getByRole("region", { name: russian ? "Страница входа" : "Sign-in page" })).toBeVisible();
    await expect(dialog.locator(".oauth-open-lock")).toHaveCount(0);
    expect(await proxyReads()).toBe(before);
    await expect(timer).toHaveText(kind === "codex" ? /9:(?:30|2\d)$/ : /(?:10:00|9:5\d)$/);
    expect((await starts()).map(({ args }) => args)).toEqual([
      { clientKind: kind, routeAccountId: "account_synthetic_1", quotaOwner: "account_synthetic_1", presentation: { openWindow: false, embedded: true } },
    ]);
    await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
    await expect(dialog).toHaveCount(0);
    await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", kind === "codex" ? /Codex/ : /Excel/);
    await expect(signIn).toHaveCount(0);
    expect((await invocations(page)).find((call) => call.command === "select_local_account_route")?.args).toEqual({
      accountId: "account_synthetic_1", connectionId: "account_synthetic_route", attach: true, quotaOnly: true,
    });
  });
}

for (const proxyMode of ["direct", "account"] as const) {
  test(`a card with ${proxyMode === "direct" ? "direct access" : "an unavailable proxy"} keeps its proxy choice separate from new accounts`, async ({ page }) => {
    await installTauriMock(page, {
      populated: true, usageActive: false, accountRouteKinds: ["siwc"], proxyCount: 2,
      accountRouteProxies: [{ proxyMode, proxyAvailable: proxyMode === "direct" }],
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await page.evaluate(() => localStorage.setItem("relay.signInProxyId", "proxy_synthetic_2"));
    await page.getByRole("button", { name: "Sign in with Excel", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Sign in", exact: true });
    await expect(dialog.getByRole("button", { name: "Continue with Excel", exact: true })).toBeVisible();
    await dialog.getByRole("button", { name: "Sign in with a proxy" }).click({ button: "right" });
    const chooser = page.getByRole("dialog", { name: "Sign in with a proxy" });
    const confirm = chooser.getByRole("button", { name: "Sign in", exact: true });
    await expect(confirm).toBeDisabled();
    expect((await invocations(page)).some(({ command }) => command === "start_codex_oauth")).toBe(false);
    await chooser.getByRole("radio").first().check();
    await confirm.click();
    await expect(dialog.getByRole("timer")).toBeVisible();
    expect((await invocations(page)).filter(({ command }) => command === "start_codex_oauth").map(({ args }) => args))
      .toEqual([{ clientKind: "excel_bps", routeAccountId: "account_synthetic_1", quotaOwner: "account_synthetic_1", proxyId: "proxy_synthetic_1", presentation: { openWindow: true, embedded: true } }]);
    expect(await page.evaluate(() => localStorage.getItem("relay.signInProxyId"))).toBe("proxy_synthetic_2");
  });
}

for (const quotaOnly of [false, true]) {
  test(`SIWC to Excel ${quotaOnly ? "quota" : "route"} failure stays in one dialog without a proxy retry`, async ({ page }) => {
    await installTauriMock(page, {
      populated: true, usageActive: false, locale: "ru", theme: quotaOnly ? "dark" : "light",
      accountRouteKinds: ["siwc"], quotaAvailable: true, oauthCompletedRouteKind: "excel_bps", proxyCount: 1,
      accountRouteProxies: [{ proxyMode: "account", proxyId: "proxy_synthetic_1" }],
    });
    await page.addInitScript((tokenRejected) => {
      const { __TAURI_INTERNALS__: host } = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
      };
      const invoke = host.invoke.bind(host);
      let attempt = 0;
      host.invoke = async (command, args) => {
        if (command === "complete_codex_oauth" && args?.loginId === "attempt_1") {
          if (tokenRejected) throw { code: "invalid_state", message: "Synthetic rejection", diagnostic: { reason: "invalid_grant", status: 400 } };
          throw { code: "conflict", message: "Synthetic route conflict", diagnostic: { reason: "card_identity_unconfirmed" } };
        }
        const result = await invoke(command, args);
        return command === "start_codex_oauth" ? { ...result as object, loginId: `attempt_${++attempt}` } : result;
      };
    }, quotaOnly);
    if (quotaOnly) await page.setViewportSize({ width: 480, height: 760 });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    const card = page.locator(".account-card");
    const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
    if (quotaOnly) {
      await card.getByRole("button", { name: "Войти через Excel" }).click();
      await dialog.getByRole("button", { name: "Войти через Excel с прокси", exact: true }).click();
    } else {
      await card.locator(".account-route-selector > button").click();
      await page.getByRole("option", { name: "Excel · Подключить", exact: true }).click();
    }
    await expect(dialog.getByRole("timer")).toBeVisible();
    const callback = (loginId: string) => emitTauriEvent(page, "relay-oauth-status", { loginId, status: "callback_received" });
    await callback("attempt_1");
    const failed = page.getByRole("dialog", { name: "Ошибка входа" });
    await expect(failed.getByRole("alert")).toContainText(quotaOnly ? "Сервер отклонил запрос" : "Не удалось привязать");
    await expect(failed.getByRole("button", { name: "Войти с прокси" })).toHaveCount(0);
    await expect(page.locator(".global-feedback.error")).toHaveCount(0);
    await failed.locator("summary").click();
    await expect(failed.locator("details")).toContainText(quotaOnly ? "invalid_grant" : "card_identity_unconfirmed");
    if (quotaOnly) await expect(failed.locator("details")).toContainText("400");
    const starts = async () => (await invocations(page)).filter(({ command }) => command === "start_codex_oauth");
    expect(await starts()).toHaveLength(1);
    expect((await invocations(page)).some(({ command }) => ["cancel_codex_oauth", "select_local_account_route"].includes(command))).toBe(false);
    await failed.getByRole("button", { name: "Закрыть", exact: true }).click();
    await expect(failed).toHaveCount(0);
    expect((await invocations(page)).filter(({ command }) => command === "cancel_codex_oauth").map(({ args }) => args))
      .toEqual([{ loginId: "attempt_1" }]);
    await callback("attempt_1");
    await expect(dialog).toHaveCount(0);
    await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    expect((await invocations(page)).some(({ command }) => command === "select_local_account_route")).toBe(false);
  });
}

test("a sign-in denial moves only the targeted quota reader to trash, not its SIWC card", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, quotaAvailable: true, distinctAccountIdentityHints: true, accountRouteKinds: ["siwc", "excel_bps"],
    accountRoutesGrouped: true, accountRouteReauthIndexes: [1], accountRouteReauthReason: "invalidated_refresh_token",
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const card = page.locator(".account-card");
  await card.getByRole("button", { name: "Sign in again with Excel" }).click();
  const dialog = page.getByRole("dialog", { name: "Sign in", exact: true });
  await dialog.getByRole("button", { name: "Continue with Excel" }).click();
  await expect(dialog.getByRole("timer")).toBeVisible();
  await emitTauriEvent(page, "relay-oauth-status", {
    loginId: "oauth_synthetic", status: "pending", signInPage: { generation: 1, issue: "account_deactivated" },
  });
  const failed = page.getByRole("dialog", { name: "Account deactivated" });
  await expect(failed.getByRole("alert")).toContainText("p***@example.test · Excel");
  await expect(failed).not.toContainText("Synthetic shared account");
  await failed.getByRole("button", { name: "Move to trash" }).click();
  await expect(card.getByRole("button", { name: "Sign in with Excel", exact: true })).toBeVisible();
  await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  const calls = await invocations(page);
  expect(calls.filter(call => call.command === "trash_local_accounts").map(call => call.args))
    .toEqual([{ accountIds: ["account_synthetic_2"] }]);
  expect(calls.some(call => call.command === "select_local_account_route")).toBe(false);
});

test("a SIWC model authorization failure offers separate SIWC and quota sign-ins", async ({ page }, testInfo) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, locale: "ru", theme: "dark", quotaAvailable: true,
    accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true,
    accountRouteProxies: [{ proxyMode: "direct" }, { proxyMode: "account" }],
    accountRouteReauthIndexes: [1], accountRouteReauthReason: "invalidated_refresh_token",
  });
  await page.addInitScript(() => {
    const { __TAURI_INTERNALS__: host } = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, ...args: unknown[]) => Promise<unknown> };
    };
    const invoke = host.invoke.bind(host);
    let siwcRejected = true;
    host.invoke = async (command, ...args) => {
      if (command === "reveal_local_account_login") {
        const { accountId } = args[0] as { accountId: string };
        return { accountId, email: `${accountId}@example.test`, phone: null, password: null, totpSecret: null };
      }
      const result = await invoke(command, ...args);
      if (command === "complete_codex_oauth" &&
        (result as { account: { id: string } }).account.id === "account_synthetic_1") siwcRejected = false;
      if (command === "get_local_runtime_state" && siwcRejected) {
        const siwc = (result as RuntimeSnapshot).accounts.find((account) => account.oauthClientKind === "siwc")!;
        Object.assign(siwc, {
          authState: { state: "error" }, health: "unhealthy", operationalStatus: "unavailable",
          routingBlockReason: "auth_error", lastErrorCode: "models_unauthorized",
          refreshState: { models: "stale", quota: "fresh" },
          credentialDiagnostics: { status: "auth_failed", expiresAtMs: null, hasRefreshToken: true, recovery: "retry_later" },
        } satisfies Partial<AccountSummary>);
      }
      return result;
    };
  });
  await page.goto("/");
  const modelError = /Не удалось подтвердить доступ к списку моделей/;
  const quotaSignIn = "Войти для квоты";
  const readerSignIn = "Войти заново через Excel";
  const routeSignIn = "Войти заново через SIWC";
  for (const [name, selector] of [["Подключения", ".account-card"], ["Пул", '.pool-member-card[data-member-kind="account"]']] as const) {
    if (name === "Пул") await page.setViewportSize({ width: 480, height: 760 });
    await page.getByRole("button", { name, exact: true }).click();
    const card = page.locator(selector);
    await expect(card.getByRole("button", { name: modelError })).toBeVisible();
    await expect(card.getByRole("group", { name: quotaSignIn }).getByRole("button", { name: readerSignIn })).toBeEnabled();
    await expect(card.locator(".quota-stack")).toHaveCount(0);
    if (process.env.PLAYWRIGHT_CAPTURE_QUOTA_SIGN_IN) {
      await card.screenshot({ path: testInfo.outputPath(`siwc-quota-sign-in-${name === "Пул" ? "pool" : "connections"}.png`), animations: "disabled" });
    }
    await expect(card.getByRole("button", { name: routeSignIn, exact: true })).toBeEnabled();
    await expect(card.getByRole("group", { name: quotaSignIn }).getByRole("button", { name: routeSignIn, exact: true })).toHaveCount(0);
  }

  const card = page.locator('.pool-member-card[data-member-kind="account"]');
  const siwcSignIn = card.getByRole("button", { name: routeSignIn, exact: true });
  const linkedSignIn = card.getByRole("group", { name: quotaSignIn });
  const starts = async () => (await invocations(page)).filter((call) => call.command === "start_codex_oauth").map((call) => call.args);
  await page.context().setOffline(true);
  await expect.poll(() => page.evaluate(() => navigator.onLine)).toBe(false);
  await expect(siwcSignIn).toHaveCount(0);
  await expect(linkedSignIn).toHaveCount(0);
  await expect(card.getByRole("button", { name: modelError })).toBeVisible();
  await page.context().setOffline(false);
  await expect(siwcSignIn).toBeEnabled();
  await expect(linkedSignIn).toBeVisible();

  expect(await starts()).toHaveLength(0);
  await linkedSignIn.getByRole("button", { name: readerSignIn }).click();
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("timer")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Войти с прокси" })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Войти через Excel с прокси", exact: true })).toBeEnabled();
  await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
  await expect(dialog.getByLabel("Почта", { exact: true })).toHaveValue("account_synthetic_2@example.test");
  await checkEmailOnlyDetails(dialog, expect, "Вставить ссылку");
  expect(await starts()).toHaveLength(0);
  await expect(dialog.getByRole("button", { name: "Скопировать ссылку входа" })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Войти через Excel с прокси", exact: true }).click();
  await expect(dialog.getByRole("timer")).toBeVisible();
  expect(await starts()).toMatchObject([{ accountId: "account_synthetic_2", quotaOwner: "account_synthetic_1", clientKind: "excel_bps" }]);
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
  await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Excel/);
  await expect(linkedSignIn).toHaveCount(0);
  await expect(card.getByRole("button", { name: modelError })).toBeVisible();
  await expect(siwcSignIn).toBeEnabled();
  await siwcSignIn.press("Enter");
  await expect(dialog).toBeVisible();
  expect(await starts()).toMatchObject([
    { accountId: "account_synthetic_2", clientKind: "excel_bps" },
    { accountId: "account_synthetic_1", clientKind: "siwc" },
  ]);
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
  await expect(siwcSignIn).toHaveCount(0);
  await expect(card.getByRole("button", { name: modelError })).toHaveCount(0);
  await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Excel/);
  await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  expect((await invocations(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
});

for (const [result, methods] of [
  ["timeout", ["siwc", "excel_bps"]], ["timeout", ["siwc", "excel_bps", "codex"]], ["empty", ["siwc", "excel_bps"]],
] as const) {
  test(`${result} with ${methods.length - 1} linked readers and no meters offers a retry, not another login`, async ({ page }) => {
    await installTauriMock(page, { accountRouteKinds: [...methods], accountRoutesGrouped: true });
    await page.addInitScript(timeout => {
      const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
      const read = host.invoke.bind(host);
      host.invoke = async (name, args) => {
        const result = await read(name, args);
        if (name === "get_local_runtime_state") for (const reader of (result as RuntimeSnapshot).accounts.slice(1)) {
          reader.quotaRefreshStatus = timeout ? "failed" : "updated";
          reader.quota.primary = reader.quota.secondary = null;
          reader.quota.error = timeout ? { code: "quota_timeout", occurredAtMs: Date.now() } : null;
        }
        return result;
      };
    }, result === "timeout");
    await page.goto("/");
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    const card = page.locator('.pool-member-card[data-member-kind="account"]');
    await expect(card.locator(".account-quota-refresh-state")).toHaveText(result === "timeout" ? "Update failed" : "Quota not provided");
    await expect(card.locator(".account-quota-sign-in")).toHaveCount(0);
    await expect(card.getByRole("button", { name: "Refresh", exact: true })).toBeEnabled();
    await expect(card.locator(".account-value-strip dd").nth(1)).toHaveText("—");
  });
}

test("an access-only reader expiring mid-confirmation loses its plan, date, quota, forecast and reset action together", async ({ page }) => {
  const now = Date.now();
  await page.clock.install({ time: now });
  await installTauriMock(page, { accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true, quotaAvailable: true });
  await page.addInitScript(end => {
    const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const read = host.invoke.bind(host);
    host.invoke = async (name, args) => {
      const result = await read(name, args);
      if (name === "get_local_runtime_state") {
        const reader = (result as RuntimeSnapshot).accounts[1]!;
        reader.credentialDiagnostics = { expiresAtMs: end, hasRefreshToken: false, status: "not_expired", recovery: "none" };
        reader.quota.resetCreditsAvailable = 1;
      }
      return result;
    };
  }, now + 44_000);
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const card = page.locator('.pool-member-card[data-member-kind="account"]');
  await expect(card.locator(".account-plan-badge")).toHaveText("Plus");
  await expect(card.locator(".account-value-strip dd").nth(1)).toHaveText("≈$6.4");
  await card.locator(".reset-credits-control").click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.clock.fastForward(45_000);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(card.locator(".reset-credits-control,.account-plan-badge,.account-subscription-line,.quota-stack")).toHaveCount(0);
  await expect(card.getByRole("button", { name: "Sign in again with Excel" })).toBeVisible();
  await expect(card.locator(".account-value-strip dd").nth(1)).toHaveText("—");
  await expect(page.locator('[data-metric="api-remaining"] strong')).toHaveText("—");
  expect((await invocations(page)).some(call => call.command === "consume_local_reset_credit")).toBe(false);
});

for (const failure of ["expired", "access_only_expired", "missing_credentials", "quota_unauthorized", "quota_timeout"] as const) {
  test(`a linked reader's ${failure} during a SIWC limit only reauthenticates the reader if needed`, async ({ page }) => {
    await installTauriMock(page, {
      populated: true, usageActive: false, quotaAvailable: true,
      accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true,
    });
    await page.addInitScript((failure) => {
      const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } };
      const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
        const result = await original(command, args, options);
        if (command === "get_local_runtime_state") {
          const { accounts } = result as RuntimeSnapshot;
          const siwc = accounts.find((account) => account.oauthClientKind === "siwc")!;
          const reader = accounts.find((account) => account.oauthClientKind === "excel_bps")!;
          siwc.quota.limitReached = true;
          siwc.operationalStatus = "quotaWait";
          siwc.routingBlockReason = "quota_exhausted";
          if (failure === "expired") reader.quotaRefreshStatus = "requires_reauth";
          else if (failure === "access_only_expired") reader.credentialDiagnostics = {
            status: "not_expired", expiresAtMs: Date.now() - 1000, hasRefreshToken: false, recovery: "none",
          };
          else if (failure === "missing_credentials") reader.secretAvailable = false;
          else {
            reader.quotaRefreshStatus = "failed";
            reader.quota.error = { code: failure, occurredAtMs: Date.now() };
            if (failure === "quota_timeout" && reader.quota.primary?.windowMinutes === 300) {
              const { primary, secondary } = reader.quota;
              reader.quota.primary = { ...secondary!, kind: "primary" };
              reader.quota.secondary = { ...primary, kind: "secondary", availableBasisPoints: 1 };
            }
          }
        }
        return result;
      };
    }, failure);
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const card = page.locator(".account-card");
    await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    await expect(card.locator(".account-kind-icon")).toHaveAttribute("aria-label", /SIWC limit reached/);
    const excel = card.getByRole("button", { name: "Sign in again with Excel", exact: true });
    if (failure === "quota_timeout") {
      await expect(card.locator(".quota-stack")).toHaveAttribute("data-stale", "true");
      await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Excel.*Stale.*5-hour estimate: 0\.01%/);
      await expect(card.locator(".quota-meter strong")).toHaveText(["64%", "<1%"]);
      await expect(card.locator(".quota-meter-heading > span").last()).toHaveText("5 hours");
      await expect(card.locator(".quota-meter small").last()).toHaveText(/^1 h \d+ min$/);
      await expect(excel).toHaveCount(0);
      return;
    }
    await expect(card.locator(".quota-stack")).toHaveCount(0);
    await excel.click();
    const dialog = page.getByRole("dialog", { name: "Sign in", exact: true });
    await expect(dialog).toBeVisible();
    expect((await invocations(page)).some(({ command }) => command === "start_codex_oauth")).toBe(false);
    const name = failure === "missing_credentials" ? "Continue with Excel" : "Continue with Excel via proxy";
    await dialog.getByRole("button", { name, exact: true }).click();
    await expect(dialog.getByRole("timer")).toBeVisible();
    expect((await invocations(page)).find((call) => call.command === "start_codex_oauth")?.args)
      .toMatchObject({ accountId: "account_synthetic_2", clientKind: "excel_bps", presentation: { openWindow: false } });
    expect((await invocations(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
  });
}

test("an account-wide SIWC limit shows all models and still offers a quota sign-in", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, locale: "ru", accountRouteKinds: ["siwc"],
    accountRouteProxies: [{ proxyMode: "direct" }],
    quotaAvailable: true, oauthCompletedRouteKind: "codex", proxyCount: 1,
  });
  await page.addInitScript(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } };
    const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    const models = ["gpt-synthetic-one", "gpt-synthetic-two"];
    const retryAtMs = Date.now() + 600_000;
    const project = (order: CandidateRuntimeSnapshot[] | undefined) => {
      const state = order?.find((item) => item.memberKey === "account:account_synthetic_1");
      if (state) Object.assign(state, { available: false, quotaWait: true, nextRetryAtMs: retryAtMs,
        allModelsHaveRetry: true, modelRetries: models.map((model) => ({ model, retryAtMs })) });
    };
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await original(command, args, options);
      if (command === "get_local_runtime_state") {
        const { accounts, gateway } = result as RuntimeSnapshot;
        const siwc = accounts[0]!;
        siwc.models = models;
        siwc.quota.limitReached = true;
        siwc.operationalStatus = "quotaWait";
        siwc.routingBlockReason = "quota_exhausted";
        project(gateway.routingOrder);
      } else if (command === "get_local_runtime_order") {
        project((result as { routingOrder: CandidateRuntimeSnapshot[] }).routingOrder);
      }
      return result;
    };
  });
  await page.goto("/");
  for (const [name, selector] of [["Подключения", ".account-card"], ["Пул", '.pool-member-card[data-member-kind="account"]']] as const) {
    await page.getByRole("button", { name, exact: true }).click();
    const card = page.locator(selector);
    const indicator = card.locator(".account-kind-icon, .pool-member-kind-icon");
    await expect(indicator).toHaveAttribute("aria-label", /Лимит SIWC достигнут.*Все модели: повтор после/);
    await expect(indicator).not.toHaveAttribute("aria-label", /gpt-synthetic/);
    await expect(card.getByRole("group", { name: "Войти для квоты" }).getByRole("button", { name: "Войти через Codex" })).toBeEnabled();
    await expect(card.getByRole("button", { name: "Требуется вход" })).toHaveCount(0);
  }
  const card = page.locator('.pool-member-card[data-member-kind="account"]');
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await card.getByRole("button", { name: "Войти через Excel" }).click();
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect((await invocations(page)).some(({ command }) => ["start_codex_oauth", "cancel_codex_oauth"].includes(command))).toBe(false);
  await card.getByRole("button", { name: "Войти через Codex" }).click();
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "Войти с прокси", exact: true }).click();
  await expect(dialog.getByRole("timer")).toBeVisible();
  expect((await invocations(page)).filter(({ command }) => command === "start_codex_oauth").map(({ args }) => args))
    .toEqual([{ clientKind: "codex", routeAccountId: "account_synthetic_1", quotaOwner: "account_synthetic_1", proxyId: "proxy_synthetic_1", presentation: { openWindow: true, embedded: true } }]);
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
  await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  await expect(card.locator(".pool-member-kind-icon")).toHaveAttribute("aria-label", /Лимит SIWC достигнут.*Все модели/);
  await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Codex/);
  await expect(card.getByRole("group", { name: "Войти для квоты" })).toHaveCount(0);
});

test("a quota sign-in survives removal of its action and navigation; only explicit close cancels it", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, quotaAvailable: true,
    accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true,
    accountRouteProxies: [{ proxyMode: "account" }, { proxyMode: "direct" }],
  });
  await page.addInitScript(() => {
    const host = window as unknown as {
      showQuotaReader?: boolean;
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    };
    const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await original(command, args, options);
      if (command === "get_local_runtime_state" && !host.showQuotaReader) {
        const reader = (result as RuntimeSnapshot).accounts.find((item) => item.oauthClientKind === "excel_bps")!;
        reader.quotaRefreshStatus = "requires_reauth";
      }
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const card = page.locator(".account-card");
  const signInAction = card.getByRole("button", { name: "Sign in again with Excel" });
  await signInAction.click();
  const dialog = page.getByRole("dialog", { name: "Sign in", exact: true });
  await expect(dialog).toBeVisible();
  await expect(dialog.locator(".oauth-open-lock")).toHaveCount(0);
  await dialog.getByRole("button", { name: "Continue with Excel", exact: true }).click();
  const placement = async () => (await invocations(page)).findLast(({ command }) => command === "update_codex_oauth_view")?.args.bounds;
  await expect.poll(placement).toBeTruthy();

  await page.evaluate(() => { Object.assign(window, { showQuotaReader: true }); });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(card.locator(".quota-stack")).toBeVisible();
  await expect(signInAction).toHaveCount(0);
  await expect(dialog).toBeVisible();
  await page.getByRole("button", { name: "Pool", exact: true }).dispatchEvent("click");
  await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "pool");
  await expect(dialog).toBeVisible();
  await expect.poll(placement).toBeTruthy();

  const setHidden = (hidden: boolean) => page.evaluate((value) => {
    Object.defineProperty(document, "hidden", { configurable: true, value });
    document.dispatchEvent(new Event("visibilitychange"));
  }, hidden);
  await setHidden(true);
  await expect.poll(placement).toBeNull();
  await setHidden(false);
  await expect.poll(placement).toBeTruthy();
  const cancelled = async () => (await invocations(page)).filter(({ command }) => command === "cancel_codex_oauth");
  expect(await cancelled()).toHaveLength(0);
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect.poll(placement).toBeNull();
  expect(await cancelled()).toMatchObject([{ args: { loginId: "oauth_synthetic" } }]);
});

for (const locale of ["en", "ru"] as const) {
  for (const donor of ["codex", "excel_bps"] as const) {
    test(`only BPS exhaustion changes SIWC's rotation status ${donor} ${locale}`, async ({ page }) => {
      const theme = locale === "ru" ? "dark" : "light";
      await installTauriMock(page, {
        populated: true, usageActive: false, locale, theme,
        accountRouteKinds: [donor, "siwc"], accountRoutesGrouped: true,
        exhaustedQuotaWindow: "secondary",
      });
      if (donor === "excel_bps") await page.addInitScript(() => {
        const host = window as unknown as {
          bpsQuotaRecovered?: boolean;
          __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
        };
        const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
        let siwcId: string | undefined;
        const project = (view: { routingOrder?: CandidateRuntimeSnapshot[]; poolRotation?: PoolRotationView | null }) => {
          const candidate = view.routingOrder?.find((item) => item.candidateId === siwcId);
          if (!candidate) return;
          const waits = !host.bpsQuotaRecovered;
          Object.assign(candidate, { available: !waits, quotaWait: waits, linkedQuotaWait: waits,
            nextRetryAtMs: waits ? Date.now() + 600_000 : null });
          if (view.poolRotation?.memberStatuses) {
            view.poolRotation.memberStatuses[`account:${siwcId}`] = waits ? "quotaWait" : "rotation";
          }
        };
        host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
          const result = await original(command, args, options);
          if (command === "get_local_runtime_state") {
            const snapshot = result as RuntimeSnapshot;
            const account = snapshot.accounts.find((item) => item.oauthClientKind === "siwc")!;
            siwcId = account.id;
            if (!account.routeInactive) account.operationalStatus = host.bpsQuotaRecovered ? "rotation" : "quotaWait";
            if (host.bpsQuotaRecovered) {
              const source = snapshot.accounts.find((item) => item.oauthClientKind === "excel_bps")!;
              source.quota.secondary!.availableBasisPoints = 6400;
            }
            project(snapshot.gateway);
          } else if (command === "get_local_runtime_order") {
            project(result as { routingOrder: CandidateRuntimeSnapshot[]; poolRotation?: PoolRotationView });
          }
          return result;
        };
      });
      await openSiwc(page, locale);
      const client = donor === "codex" ? "Codex" : "Excel";
      const rotation = locale === "ru" ? "В ротации" : "In rotation";
      const waiting = locale === "ru" ? "Общая недельная квота исчерпана" : "Shared weekly quota exhausted";
      const text = donor === "excel_bps" ? waiting : rotation;
      for (const surface of ["connections", "pool"] as const) {
        if (surface === "pool") await page.getByRole("button", { name: locale === "ru" ? "Пул" : "Pool", exact: true }).click();
        const card = page.locator(surface === "pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
        const indicator = card.locator(".account-kind-icon, .pool-member-kind-icon");
        await expect(indicator).toHaveAttribute("data-status", donor === "excel_bps" ? "warning" : "ready");
        await expect(indicator).toHaveAttribute("aria-label", text);
        await expect(card.getByText(waiting, { exact: true })).toHaveCount(0);
        await expect(card.locator(".account-quota-sign-in")).toHaveCount(0);
        await indicator.hover();
        await expect(page.getByRole("tooltip")).toContainText(text);
        await page.mouse.move(1, 1);
        await expect(page.getByRole("tooltip")).toHaveCount(0);
        await indicator.focus();
        await page.keyboard.press("Tab");
        await page.keyboard.press("Shift+Tab");
        await expect(indicator).toBeFocused();
        await expect(page.getByRole("tooltip")).toContainText(text);
        await indicator.blur();
        await page.mouse.move(1, 1);
        await expect(page.getByRole("tooltip")).toHaveCount(0);
        await expect(card.locator(".quota-stack")).toHaveAttribute("data-stale", "false");
        await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", new RegExp(client));
        await expect(card.locator(".quota-meter strong").first()).toHaveText("72%");
        await expect(card.locator(".quota-meter-heading > span").last()).toHaveText(locale === "ru" ? "Неделя" : "Weekly");
        await expect(card.locator(".quota-meter strong").last()).toHaveText("0%");
        await expect(card.locator(".quota-meter-heading small").last()).toHaveText(/\d/);
        await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
        for (const width of [480, 1160]) {
          await page.setViewportSize({ width, height: 760 });
          await expect(indicator).toBeVisible();
          await expect(card.getByText(waiting, { exact: true })).toHaveCount(0);
        }
      }
      const state = await page.evaluate(async () => {
        const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string) => Promise<{ accounts: AccountSummary[] }> } };
        const account = (await host.__TAURI_INTERNALS__.invoke("get_local_runtime_state")).accounts.find((item) => item.oauthClientKind === "siwc")!;
        return { status: account.operationalStatus, quota: account.quota, auth: account.authState.state };
      });
      expect(state.status).toBe(donor === "excel_bps" ? "quotaWait" : "rotation");
      expect(state.auth).toBe("active");
      expect(state.quota.primary).toBeNull();
      expect(state.quota.secondary).toBeNull();
      expect(state.quota.limitReached).toBe(false);
      if (donor === "excel_bps") {
        await page.evaluate(() => { Object.assign(window, { bpsQuotaRecovered: true }); });
        await emitTauriEvent(page, "zenith-state-changed", null);
        await expect(page.locator('.pool-member-card[data-member-kind="account"] .pool-member-kind-icon')).toHaveAttribute("aria-label", rotation);
        await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
        await expect(page.locator(".account-card .account-kind-icon")).toHaveAttribute("data-status", "ready");
        await expect(page.locator(".account-card .quota-meter strong").last()).toHaveText("64%");
      }
    });
  }
}

for (const condition of ["stale", "stale_positive", "failed", "small_positive"] as const) {
  test(`linked quota ${condition} does not become current exhaustion`, async ({ page }) => {
    await installTauriMock(page, {
      populated: true, usageActive: false, accountRouteKinds: ["excel_bps", "siwc"],
      accountRoutesGrouped: true, exhaustedQuotaWindow: "secondary",
    });
    await page.addInitScript((condition) => {
      const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } };
      const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
        const result = await original(command, args, options);
        if (command === "get_local_runtime_state") {
          const source = (result as { accounts: AccountSummary[] }).accounts.find((account) => account.oauthClientKind === "excel_bps")!;
          if (condition === "stale" || condition === "stale_positive") {
            for (const window of [source.quota.primary, source.quota.secondary]) {
              if (window) window.observedAtMs = Date.now() - 21 * 60_000;
            }
            if (condition === "stale_positive") {
              source.quota.primary!.availableBasisPoints = 10_000;
              source.quota.secondary!.availableBasisPoints = 6_800;
              source.quota.limitReached = false;
            }
          } else if (condition === "failed") {
            source.quotaRefreshStatus = "failed";
          } else {
            source.quota.secondary!.availableBasisPoints = 1;
            source.quota.limitReached = false;
          }
        }
        return result;
      };
    }, condition);
    await openSiwc(page);
    for (const surface of ["connections", "pool"] as const) {
      if (surface === "pool") await page.getByRole("button", { name: "Pool", exact: true }).click();
      const card = page.locator(surface === "pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
      const indicator = card.locator(".account-kind-icon, .pool-member-kind-icon");
      await expect(card.getByText("Waiting for quota", { exact: true })).toHaveCount(0);
      await expect(indicator).toHaveAttribute("data-status", "ready");
      await expect(indicator).toHaveAttribute("aria-label", /In rotation/);
      await expect(indicator).not.toHaveAttribute("aria-label", /quota exhausted|Stale|Source:/);
      await expect(card.locator(".quota-stack")).toHaveAttribute("data-stale", condition === "small_positive" ? "false" : "true");
      if (condition !== "small_positive") await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Source: Excel.*Stale/);
      await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    }
  });
}

test("SIWC own zero quota counters remain authoritative over linked available counters", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, quotaAvailable: true,
    accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true,
  });
  await page.addInitScript(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } };
    const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await original(command, args, options);
      if (command === "get_local_runtime_state") {
        const { accounts } = result as RuntimeSnapshot;
        const account = accounts.find((item) => item.oauthClientKind === "siwc")!;
        const reader = accounts.find((item) => item.oauthClientKind === "codex")!;
        account.quota.limitReached = true;
        account.quota.primary = { ...reader.quota.primary!, availableBasisPoints: 0 };
        account.operationalStatus = "quotaWait";
        account.routingBlockReason = "quota_exhausted";
      }
      return result;
    };
  });
  await openSiwc(page);
  for (const surface of ["connections", "pool"] as const) {
    if (surface === "pool") await page.getByRole("button", { name: "Pool", exact: true }).click();
    const card = page.locator(surface === "pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
    await expect(card.locator(".quota-meter strong").first()).toHaveText("0%");
    await expect(card.locator(".quota-stack")).not.toHaveAttribute("data-relay-tooltip", /Source: Codex/);
    await expect(card.locator(".account-quota-sign-in")).toHaveCount(0);
    await expect(card.locator(".account-kind-icon, .pool-member-kind-icon")).toHaveAttribute("aria-label", /SIWC limit reached/);
  }
});

test("SIWC keeps linked readings and reset times on the meters and the retry on the status icon", async ({ page }, testInfo) => {
  await page.clock.install();
  await installTauriMock(page, {
    populated: true, usageActive: false, locale: "ru", theme: "dark", quotaAvailable: true,
    accountQuotaLimitControls: true, resetCreditsAvailable: 0,
    accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true,
  });
  await page.addInitScript(() => {
    const host = window as unknown as {
      siwcRecovered?: boolean;
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    };
    const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    let siwcId: string | undefined;
    const retryAtMs = Date.now() + 90_000;
    const project = (order: CandidateRuntimeSnapshot[] | undefined) => {
      const candidate = order?.find((item) => item.candidateId === siwcId);
      if (candidate) Object.assign(candidate, {
        available: Boolean(host.siwcRecovered), quotaWait: !host.siwcRecovered,
        nextRetryAtMs: host.siwcRecovered ? null : retryAtMs,
      });
    };
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await original(command, args, options);
      if (command === "get_local_runtime_state") {
        const snapshot = result as RuntimeSnapshot;
        const account = snapshot.accounts.find((item) => item.oauthClientKind === "siwc")!;
        const reader = snapshot.accounts.find((item) => item.oauthClientKind === "codex")!;
        reader.quota.primary!.availableBasisPoints = 100;
        siwcId = account.id;
        if (!account.routeInactive) account.operationalStatus = "quotaWait";
        project(snapshot.gateway.routingOrder);
      } else if (command === "get_local_runtime_order") {
        project((result as { routingOrder: CandidateRuntimeSnapshot[] }).routingOrder);
      }
      return result;
    };
  });
  await openSiwc(page, "ru");
  for (const surface of ["connections", "pool"] as const) {
    if (surface === "pool") await page.getByRole("button", { name: "Пул", exact: true }).click();
    await page.setViewportSize({ width: surface === "pool" ? 390 : 1160, height: 780 });
    const card = page.locator(surface === "pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
    const indicator = card.locator(".account-kind-icon, .pool-member-kind-icon");
    await expect(indicator).toHaveAttribute("data-status", "warning");
    const wait = /Лимит SIWC достигнут.*Повтор после 1 мин/;
    await expect(indicator).toHaveAttribute("aria-label", wait);
    const stack = card.locator(".quota-stack");
    const estimate = /Codex.*Оценка за 5 часов: 1\s*%/;
    await expect(stack).toHaveAttribute("aria-label", estimate);
    await expect(stack).not.toHaveAttribute("aria-label", /Лимит SIWC достигнут|Повтор после/);
    await expect(stack.locator(".quota-meter-heading > span")).toHaveText(["5 часов", "Неделя"]);
    await expect(stack.locator(".quota-meter strong")).toHaveText(["1%", "64%"]);
    const short = stack.locator(".quota-meter").first();
    await expect(short.locator(".quota-reset-label")).toHaveText(/^1 ч \d+ мин$/);
    await expect(short.locator(".quota-track span")).toHaveAttribute("style", /width: 1%/);
    await expect(short.getByRole("slider", { name: "Оставить квоту: 5 часов" })).toHaveAttribute("aria-description", /^Сброс: 1 ч/);
    expect(await short.locator("strong").evaluate(el => el.scrollWidth <= el.parentElement!.clientWidth && el.clientHeight <= 22)).toBe(true);
    await card.screenshot({ path: testInfo.outputPath(`siwc-wait-${surface}.png`), animations: "disabled" });
    if (surface === "pool") await short.locator("strong").hover();
    else {
      await short.getByRole("slider").press("Shift+Tab");
      await expect(stack).toBeFocused();
    }
    await expect(page.getByRole("tooltip")).toContainText(estimate);
    if (surface === "pool") await indicator.hover();
    else await indicator.focus();
    await expect(page.getByRole("tooltip")).toContainText(wait);
  }
  await page.clock.fastForward(91_000);
  const poolStack = page.locator('.pool-member-card[data-member-kind="account"] .quota-stack');
  await expect(poolStack.locator(".quota-reset-label").first()).toHaveText(/^1 ч \d+ мин$/);
  await expect(poolStack.locator("strong").first()).toHaveText("1%");
  const poolIndicator = page.locator('.pool-member-card[data-member-kind="account"] .pool-member-kind-icon');
  await expect(poolIndicator).toHaveAttribute("aria-label", /Лимит SIWC достигнут/);
  await expect(poolIndicator).not.toHaveAttribute("aria-label", /Повтор после/);
  await page.evaluate(() => { Object.assign(window, { siwcRecovered: true }); });
  await expect(poolIndicator).toHaveAttribute("aria-label", /В ротации/, { timeout: 10_000 });
  await expect(poolIndicator).toHaveAttribute("data-status", "ready");
  await expect(poolStack.locator("strong")).toHaveText(["1%", "64%"]);
  await expect(poolStack).not.toHaveAttribute("data-relay-tooltip", /Оценка|Повтор/);
  await expect(poolStack.locator(".quota-track span").first()).toHaveAttribute("style", /width: 1%/);
  await page.setViewportSize({ width: 1160, height: 780 });
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await expect(page.locator(".account-card .account-kind-icon")).toHaveAttribute("aria-label", /В ротации/);
  await expect(page.locator(".account-card .quota-meter strong")).toHaveText(["1%", "64%"]);
  expect((await invocations(page)).some(({ command }) => command === "update_local_account_quota_limit")).toBe(false);
});
