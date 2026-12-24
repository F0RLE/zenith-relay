import { expect, test, type Page } from "../../support/bun-playwright";
import { checkRequiredSignIn } from "@shared/test-fixtures/accountActions";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

async function openAccounts(page: Page, locale = "en") {
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
}

async function calls(page: Page) {
  return page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }> }).__TAURI_TEST_INVOKES__);
}

test("an active account can sign in again without starting a separate connection", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountOAuthClientKind: "excel_bps", locale: "ru" });
  await openAccounts(page, "ru");
  const card = page.locator(".account-card");
  await card.locator(".account-row-menu summary").click();
  await page.getByRole("menuitem", { name: "Войти заново", exact: true }).press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Войти через Excel с прокси", exact: true })).toBeEnabled();
  await expect(dialog.getByRole("radio")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Способы входа", exact: true })).toHaveCount(0);
  expect((await calls(page)).find((call) => call.command === "start_codex_oauth")?.args)
    .toMatchObject({ accountId: "account_synthetic", presentation: { openWindow: false } });
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
  await expect(card).toHaveCount(1);
  expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
});

test("filters accounts by their selected sign-in method, not linked methods", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc", "excel_bps"],
    accountRouteGroups: [{ members: [0, 1], selected: 1 }], locale: "ru", theme: "dark",
  });
  await openAccounts(page, "ru");
  const filter = page.getByRole("button", { name: /^Фильтр по авторизации:/ });
  const cards = page.locator(".account-card");
  await expect(cards).toHaveCount(2);
  await filter.press("Enter");
  await expect(page.getByRole("option", { name: "Все (2)", exact: true })).toBeVisible();
  await expect(page.getByRole("option", { name: "SIWC (1)", exact: true })).toBeVisible();
  await page.getByRole("option", { name: "Codex (0)", exact: true }).click();
  await expect(cards).toHaveCount(0);
  await filter.click();
  await page.getByRole("option", { name: "Excel (1)", exact: true }).click();
  await expect(cards.locator(".account-route-selector > button")).toHaveAttribute("data-value", "excel_bps");
  await filter.click();
  await page.getByRole("option", { name: "SIWC (1)", exact: true }).click();
  await expect(cards.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);

  await cards.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "Codex", exact: true }).click();
  await expect(cards).toHaveCount(0);
  await page.getByRole("button", { name: "Сбросить фильтры", exact: true }).click();
  await expect(filter).toHaveAttribute("data-value", "all");
  await expect(cards).toHaveCount(2);
  await expect(cards.locator('.account-route-selector > button[data-value="codex"]')).toHaveCount(1);
});

test("refreshing SIWC keeps its model discovery identity when quota comes from a linked route", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc"],
    accountRouteGroups: [{ members: [0, 1], selected: 1 }],
  });
  await openAccounts(page);
  const card = page.locator(".account-card");
  await expect(card).toHaveCount(1);
  await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  await card.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect.poll(async () => (await calls(page))
    .filter((call) => call.command === "refresh_local_account_quota")
    .map((call) => call.args)).toEqual([{ accountId: "account_synthetic_2" }]);
});

test("a SIWC model update with skipped quota does not claim that the quota was updated", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["siwc"] });
  await openAccounts(page);
  const card = page.locator(".account-card");
  const action = card.getByRole("button", { name: "Refresh", exact: true });
  await action.click();
  await expect.poll(async () => (await calls(page)).filter(call => call.command === "refresh_local_account_quota")).toHaveLength(1);
  await expect(action).toBeEnabled();
  await expect(card.getByRole("group", { name: "Sign in to see quota" })).toBeVisible();
  await expect(page.locator(".global-feedback.success, .account-quota-refresh-state.updated")).toHaveCount(0);
});

test("account quota refresh stays pending when switching from Connections to Pool", async ({ page }) => {
  await installTauriMock(page, { populated: true, poolMembers: true, sourceCount: 0, usageActive: false });
  await openAccounts(page);
  const command = "refresh_local_account_quota";
  const release = "relay-test-release-quota-refresh";
  await page.evaluate(({ command, release }) => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    let holdFirstRefresh = true;
    native.invoke = async (name, args, options) => {
      const result = invoke(name, args, options);
      if (name === command && holdFirstRefresh) {
        holdFirstRefresh = false;
        await new Promise<void>((resolve) => window.addEventListener(release, () => resolve(), { once: true }));
      }
      return result;
    };
  }, { command, release });
  const refreshArgs = async () => (await calls(page)).filter((call) => call.command === command).map((call) => call.args);
  const connectionRefresh = page.locator(".account-card").getByRole("button", { name: "Refresh", exact: true });
  await connectionRefresh.click();
  await expect(connectionRefresh).toBeDisabled();

  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const poolRefresh = page.locator('.pool-member-card[data-member-kind="account"]').getByRole("button", { name: "Refresh", exact: true });
  await expect(poolRefresh).toBeDisabled();
  await expect(poolRefresh).toHaveAttribute("aria-busy", "true");
  expect(await refreshArgs()).toEqual([{ accountId: "account_synthetic" }]);

  await page.evaluate((event) => window.dispatchEvent(new Event(event)), release);
  await expect(poolRefresh).toBeEnabled();
  await poolRefresh.click();
  await expect.poll(refreshArgs).toEqual([{ accountId: "account_synthetic" }, { accountId: "account_synthetic" }]);
});

test("two cards settle independently and pool refresh never includes a parked account", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountCount: 2, sourceCount: 0 });
  await openAccounts(page);
  await page.evaluate(() => {
    const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const original = host.invoke.bind(host);
    let first = true;
    host.invoke = async (command, args) => {
      const result = await original(command, args);
      if (command === "refresh_local_account_quota" && first) {
        first = false;
        await new Promise<void>(resolve => window.addEventListener("release-first", () => resolve(), { once: true }));
        throw { code: "quota_refresh_failed" };
      }
      return result;
    };
  });
  const cards = page.locator(".account-card");
  const refresh = cards.getByRole("button", { name: "Refresh", exact: true });
  await refresh.first().click();
  await refresh.last().click();
  await expect(refresh.last()).toBeEnabled();
  await expect(refresh.first()).toBeDisabled();
  const all = page.locator(".connections-account-controls").getByRole("button", { name: "Refresh", exact: true });
  await expect(all).toBeDisabled();
  await page.evaluate(() => window.dispatchEvent(new Event("release-first")));
  await expect(refresh.first()).toHaveClass(/danger/);
  const error = page.locator(".global-feedback.error");
  await expect(error).toBeVisible();
  await expect(all).toBeEnabled();
  await refresh.last().click();
  await expect(refresh.last()).toBeEnabled();
  await expect(refresh.first()).toHaveClass(/danger/);
  await expect(error).toBeVisible();
  await refresh.first().click();
  await expect(refresh.first()).toBeEnabled();
  await expect(refresh.first()).not.toHaveClass(/danger/);
  await expect(error).toHaveCount(0);
  const parked = cards.filter({ hasText: "Business Workspace" });
  await parked.getByRole("button", { name: "Remove from pool" }).click();
  await expect(parked.getByRole("button", { name: /^Add to pool/ })).toBeVisible();
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.locator('[data-toolbar-group="refresh"]').getByRole("button", { name: "Refresh", exact: true }).click();
  expect((await calls(page)).filter(call => call.command === "refresh_local_account_quotas").map(call => call.args))
    .toEqual([{ poolAccountIds: ["account_synthetic"] }]);
});

test("a linked healthy route can replace a connection with missing credentials", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["excel_bps", "siwc"], accountRoutesGrouped: true });
  await page.addInitScript(() => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    native.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "get_local_runtime_state") {
        const snapshot = result as { accounts: import("@/features/relay/api/types").AccountSummary[] };
        for (const account of snapshot.accounts) if (account.oauthClientKind === "excel_bps") {
          account.secretAvailable = false;
          account.authState = { state: "requires_reauth" };
          account.linkedMetadataEligible = false;
        }
      }
      return result;
    };
  });
  await openAccounts(page);
  const selector = page.locator('.account-route-selector > button[data-value="excel_bps"]');
  await expect(selector).toBeEnabled();
  await selector.click();
  await expect(page.getByRole("option", { name: "Codex · Connect", exact: true })).toHaveCount(0);
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  const recorded = await calls(page);
  expect(recorded.filter((call) => call.command === "select_local_account_route").map((call) => call.args))
    .toEqual([{ accountId: "account_synthetic_1", connectionId: "account_synthetic_2", attach: false }]);
  expect(recorded.some((call) => call.command === "start_codex_oauth")).toBe(false);
});

test("switching methods reuses an eligible saved connection instead of signing in again", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc"] });
  await openAccounts(page);
  const codex = page.locator(".account-card").filter({ has: page.locator('.account-route-selector > button[data-value="codex"]') });
  await expect(page.locator(".account-card")).toHaveCount(2);
  await codex.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
  await expect(page.locator(".account-card")).toHaveCount(1);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  const recorded = await calls(page);
  expect(recorded.filter((call) => call.command === "select_local_account_route").map((call) => call.args)).toEqual([
    { accountId: "account_synthetic_1", connectionId: "account_synthetic_2", attach: true },
  ]);
  expect(recorded.some((call) => call.command === "start_codex_oauth")).toBe(false);
});

test("ambiguous saved connections do not create another login or select an arbitrary account", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc", "siwc"] });
  await openAccounts(page);
  const codex = page.locator(".account-card").filter({ has: page.locator('.account-route-selector > button[data-value="codex"]') });
  await codex.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
  await page.getByRole("button", { name: "Show details", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Error details", exact: true })).toContainText("Multiple saved connections match this account and sign-in method");
  await expect(page.locator(".account-card")).toHaveCount(3);
  const recorded = await calls(page);
  expect(recorded.some((call) => ["start_codex_oauth", "select_local_account_route"].includes(call.command))).toBe(false);
});

test("Excel returns after selecting SIWC without another authorization or duplicate account", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["excel_bps", "siwc"] });
  await openAccounts(page);
  await page.locator('.account-route-selector > button[data-value="excel_bps"]').click();
  await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
  await expect(page.locator(".account-card")).toHaveCount(1);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  await page.locator('.account-route-selector > button[data-value="siwc"]').click();
  await page.getByRole("option", { name: "Excel", exact: true }).click();
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "excel_bps");
  await expect(page.locator(".account-card")).toHaveCount(1);
  const recorded = await calls(page);
  expect(recorded.filter((call) => call.command === "select_local_account_route").at(-1)?.args)
    .toEqual({ accountId: "account_synthetic_2", connectionId: "account_synthetic_1", attach: false });
  expect(recorded.some((call) => call.command === "start_codex_oauth")).toBe(false);
});

test("switching to a matching imported SIWC waits for sign-in without replacing Excel on cancel", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, accountRouteKinds: ["excel_bps", "siwc"],
    accountRouteReauthIndexes: [1], accountRouteReauthReason: "imported_connection",
  });
  await openAccounts(page);
  const excel = page.locator('.account-route-selector > button[data-value="excel_bps"]');
  const dialog = page.getByRole("dialog");
  const chooseSiwc = async () => {
    await excel.click();
    await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
    await expect(dialog).toBeVisible();
    expect((await calls(page)).findLast((call) => call.command === "start_codex_oauth")?.args)
      .toMatchObject({ accountId: "account_synthetic_2", clientKind: "siwc" });
  };
  await chooseSiwc();
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(excel).toBeVisible();
  expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
  await chooseSiwc();
  expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
  await expect(page.locator(".account-card")).toHaveCount(1);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  expect((await calls(page)).filter((call) => call.command === "select_local_account_route").map((call) => call.args))
    .toEqual([{ accountId: "account_synthetic_1", connectionId: "account_synthetic_2", attach: true }]);
});

test("an outdated route projection reuses the linked Excel grant instead of authorizing it again", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true });
  await page.addInitScript(() => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    let outdated = true;
    native.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command === "select_local_account_route") outdated = false;
      if (command === "get_local_runtime_state" && outdated) {
        const snapshot = result as { accounts: Array<{ oauthClientKind?: string; routeGroupId?: string | null }> };
        for (const account of snapshot.accounts) if (account.oauthClientKind === "siwc") account.routeGroupId = null;
      }
      return result;
    };
  });
  await openAccounts(page);
  await page.locator('.account-route-selector > button[data-value="siwc"]').click();
  await page.getByRole("option", { name: "Excel · Connect", exact: true }).click();
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "excel_bps");
  await expect(page.locator(".account-card")).toHaveCount(1);
  const recorded = await calls(page);
  expect(recorded.filter((call) => call.command === "select_local_account_route").map((call) => call.args))
    .toEqual([{ accountId: "account_synthetic_1", connectionId: "account_synthetic_2", attach: true }]);
  expect(recorded.some((call) => call.command === "start_codex_oauth")).toBe(false);
  await page.locator(".account-route-selector > button").click();
  await expect(page.getByRole("option", { name: "SIWC", exact: true })).toBeVisible();
});

test("an expired SIWC duplicate reuses Excel from the existing group and retains every saved grant", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, accountRouteKinds: ["siwc", "excel_bps", "siwc"],
    accountRouteGroups: [{ members: [0, 1], selected: 1 }], accountRouteReauthIndexes: [2],
  });
  await openAccounts(page);
  await expect(page.locator(".account-card")).toHaveCount(2);
  const expired = page.locator(".account-card").filter({ has: page.locator('.account-route-selector > button[data-value="siwc"]') });
  await expect(expired.getByRole("button", { name: "Sign-in required", exact: true })).toBeVisible();
  await expired.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "Excel · Connect", exact: true }).click();
  await expect(page.locator(".account-card")).toHaveCount(1);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "excel_bps");
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(page.locator(".account-card")).toHaveCount(1);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  await expect(page.getByRole("button", { name: "Sign-in required", exact: true })).toHaveCount(0);
  const recorded = await calls(page);
  expect(recorded.filter((call) => call.command === "select_local_account_route").map((call) => call.args)).toEqual([
    { accountId: "account_synthetic_3", connectionId: "account_synthetic_2", attach: true },
    { accountId: "account_synthetic_2", connectionId: "account_synthetic_1", attach: false },
  ]);
  expect(recorded.some((call) => ["start_codex_oauth", "complete_codex_oauth"].includes(call.command))).toBe(false);
  const saved = await page.evaluate(async () => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string) => Promise<{ accounts: Array<{ id: string; routeGroupId?: string; routeInactive?: boolean; inPool: boolean; authState: { state: string } }> }> } }).__TAURI_INTERNALS__;
    return (await native.invoke("get_local_runtime_state")).accounts;
  });
  expect(saved).toHaveLength(3);
  expect(new Set(saved.map((account) => account.routeGroupId)).size).toBe(1);
  expect(saved.filter((account) => !account.routeInactive).map((account) => account.id)).toEqual(["account_synthetic_1"]);
  expect(saved.filter((account) => account.inPool)).toHaveLength(1);
  expect(saved[2]!.authState.state).toBe("requires_reauth");
});

test("the route selector stays locked while saved connections are inspected", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc"] });
  await openAccounts(page);
  await page.evaluate(() => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    native.invoke = async (command, args, options) => {
      if (command === "local_account_route_candidates") {
        await new Promise<void>((resolve) => window.addEventListener("relay-test-release-candidates", () => resolve(), { once: true }));
      }
      return invoke(command, args, options);
    };
  });
  const selector = page.locator('.account-route-selector > button[data-value="codex"]');
  await selector.click();
  await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
  await expect(selector).toBeDisabled();
  expect((await calls(page)).some((call) => ["start_codex_oauth", "select_local_account_route"].includes(call.command))).toBe(false);
  await page.evaluate(() => window.dispatchEvent(new Event("relay-test-release-candidates")));
  await expect(page.locator(".account-card")).toHaveCount(1);
  await expect(page.locator(".account-route-selector > button")).toBeEnabled();
  expect((await calls(page)).filter((call) => call.command === "select_local_account_route")).toHaveLength(1);
});

for (const locale of ["en", "ru"] as const) {
  for (const theme of ["light", "dark"] as const) {
    test(`one grouped account keeps SIWC selected while displaying linked metadata ${locale} ${theme}`, async ({ page }) => {
      await installTauriMock(page, { populated: true, locale, theme, usageActive: false, accountRouteKinds: ["codex", "siwc", "excel_bps"], accountRoutesGrouped: true });
      await openAccounts(page, locale);
      const card = page.locator(".account-card").filter({ has: page.locator(".account-route-selector") });
      await expect(card).toHaveCount(1);
      const selector = card.locator(".account-route-selector > button");
      await expect(selector).toHaveAttribute("data-value", "codex");
      await selector.click();
      await expect(page.getByRole("option")).toHaveCount(3);
      await expect(page.getByRole("option", { name: locale === "ru" ? "Подключения аккаунта" : "Account connections", exact: true })).toHaveCount(0);
      await page.mouse.move(1, 1);
      await page.screenshot({ path: `output/playwright/account-route-menu-${locale}-${theme}.png`, animations: "disabled" });
      await page.getByRole("option", { name: "SIWC", exact: true }).click();
      await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
      await expect(card).toHaveCount(1);
      await expect(card.locator(".account-plan-badge")).toHaveText("Plus");
      await expect(card.locator(".account-plan-badge")).toHaveAttribute("data-relay-tooltip", /Codex/);
      await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Excel/);
      await expect(card.locator(".account-route-metadata, .account-quota-refresh-state")).toHaveCount(0);
      await expect(card.locator(".quota-meter")).toHaveCount(2);
      const changes = (await calls(page)).filter((call) => call.command === "select_local_account_route");
      expect(changes).toHaveLength(1);
      expect(changes[0]!.args).toEqual({ accountId: "account_synthetic_1", connectionId: "account_synthetic_2", attach: false });
      await page.mouse.move(1, 1);
      await expect(page.getByRole("tooltip")).toHaveCount(0);
      await card.screenshot({ path: `output/playwright/account-route-card-${locale}-${theme}.png`, animations: "disabled" });
    });

    test(`route connect opens sign-in directly without an intermediate dialog ${locale} ${theme}`, async ({ page }) => {
      await installTauriMock(page, { populated: true, locale, theme, usageActive: false, accountRouteKinds: ["codex"] });
      await openAccounts(page, locale);
      await page.locator(".account-route-selector > button").click();
      await page.getByRole("option", { name: locale === "ru" ? "SIWC · Подключить" : "SIWC · Connect", exact: true }).click();
      const dialog = page.getByRole("dialog", { name: locale === "ru" ? "Войти" : "Sign in", exact: true });
      await expect(dialog).toBeVisible();
      await expect(page.locator(".account-route-dialog")).toHaveCount(0);
      await expect.poll(async () => (await calls(page)).filter((call) => call.command === "start_codex_oauth").length).toBe(1);
      expect((await calls(page)).find((call) => call.command === "start_codex_oauth")?.args.clientKind).toBe("siwc");
      for (const width of [480, 1160]) {
        await page.setViewportSize({ width, height: 760 });
        expect(await dialog.evaluate((element) => {
          const bounds = element.getBoundingClientRect();
          const body = element.querySelector(".relay-dialog-body")!;
          return bounds.left >= 0 && bounds.right <= innerWidth && bounds.top >= 36
            && bounds.bottom <= innerHeight && body.scrollWidth <= body.clientWidth;
        })).toBe(true);
        await dialog.screenshot({ path: `output/playwright/account-route-sign-in-${locale}-${theme}-${width}.png`, animations: "disabled" });
      }
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
      await expect.poll(async () => (await calls(page)).filter((call) => call.command === "cancel_codex_oauth").length).toBe(1);
      expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
    });
  }
}

for (const donor of ["codex", "excel_bps"] as const) {
  test(`a linked ${donor} plan is consistent across the subscription filter, grouping, and search`, async ({ page }) => {
    await installTauriMock(page, {
      populated: true, locale: "ru", usageActive: false, accountLabel: "Synthetic account",
      accountRouteKinds: [donor, "siwc", "siwc"],
      accountRouteGroups: [{ members: [0, 1], selected: 1 }],
    });
    await openAccounts(page, "ru");
    const cards = page.locator(".account-card");
    const subscriptionFilter = page.getByRole("button", { name: /^Фильтр по подписке:/ });
    await expect(cards).toHaveCount(2);
    await subscriptionFilter.click();
    await expect(page.getByRole("option", { name: "Все (2)", exact: true })).toBeVisible();
    await expect(page.getByRole("option", { name: "Неизвестно (1)", exact: true })).toBeVisible();
    await page.getByRole("option", { name: "Plus (1)", exact: true }).click();
    await expect(cards).toHaveCount(1);
    await expect(cards.locator(".account-plan-badge")).toHaveText("Plus");
    await expect(cards.locator(".account-plan-badge")).toHaveAttribute("data-relay-tooltip", donor === "codex" ? /Codex/ : /Excel/);
    await expect(cards.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    await subscriptionFilter.click();
    await page.getByRole("option", { name: "Все (2)", exact: true }).click();
    await page.getByRole("button", { name: "По подписке", exact: true }).click();
    const groupBadges = page.locator(".account-plan-group-heading .account-plan-badge");
    await expect(groupBadges).toHaveText(["Plus", "Неизвестно"]);
    await expect(cards.locator(".account-plan-badge")).toHaveText(["Plus"]);
    await page.getByPlaceholder("Поиск", { exact: true }).fill("plus");
    await expect(groupBadges).toHaveText(["Plus"]);
    await expect(cards.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
  });

  test(`SIWC displays and manually refreshes ${donor} metadata without changing the selected route`, async ({ page }) => {
    await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: [donor, "siwc"], accountRoutesGrouped: true });
    await openAccounts(page);
    const card = page.locator(".account-card").filter({ has: page.locator(".account-route-selector") });
    await card.locator(".account-route-selector > button").click();
    await page.getByRole("option", { name: "SIWC", exact: true }).click();
    await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    const source = donor === "codex" ? "Codex" : "Excel";
    await expect(card.locator(".account-plan-badge")).toHaveText("Plus");
    await expect(card.locator(".account-plan-badge")).toHaveAttribute("data-relay-tooltip", new RegExp(source));
    await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", new RegExp(source));
    await expect(card.locator(".account-route-metadata, .account-quota-refresh-state")).toHaveCount(0);
    await card.locator(".account-route-selector > button").focus();
    await page.keyboard.press("Shift+Tab");
    await expect(card.locator(".account-plan-badge")).toBeFocused();
    await expect(page.getByRole("tooltip")).toContainText(source);
    await expect(page.getByRole("tooltip")).not.toContainText("limits may differ");
    await card.locator(".account-plan-badge").blur();
    expect((await calls(page)).filter((call) => call.command === "refresh_local_account_quota")).toHaveLength(0);
    await card.getByRole("button", { name: "Refresh", exact: true }).click();
    await expect.poll(async () => (await calls(page)).filter((call) => call.command === "refresh_local_account_quota").length).toBe(1);
    expect((await calls(page)).find((call) => call.command === "refresh_local_account_quota")?.args).toEqual({ accountId: "account_synthetic_2" });
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    const member = page.locator('.pool-member-card[data-member-kind="account"]');
    await expect(member).toHaveCount(1);
    await expect(member.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    await expect(member.locator(".account-plan-badge")).toHaveText("Plus");
    await expect(member.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", new RegExp(source));
    await expect(member.locator(".account-route-metadata, .account-quota-refresh-state")).toHaveCount(0);
    await expect(member.locator(".quota-meter")).toHaveCount(2);
    const records = await page.evaluate(async () => {
      const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string) => Promise<{ accounts: Array<{ id: string; routeInactive?: boolean; subscription: { planType: string | null }; quota: { primary: unknown } }> }> } }).__TAURI_INTERNALS__;
      const state = await native.invoke("get_local_runtime_state");
      return state.accounts.map((account) => ({ id: account.id, inactive: account.routeInactive, plan: account.subscription.planType, primary: account.quota.primary }));
    });
    expect(records.find((account) => account.id === "account_synthetic_2")).toMatchObject({ inactive: false, plan: null, primary: null });
    expect(records.find((account) => account.id === "account_synthetic_1")?.inactive).toBe(true);
    const selected = (await calls(page)).filter((call) => call.command === "select_local_account_route");
    expect(selected).toHaveLength(1);
    expect(selected[0]!.args.connectionId).toBe("account_synthetic_2");
    await member.getByRole("button", { name: "Refresh", exact: true }).click();
    await expect.poll(async () => (await calls(page)).filter((call) => call.command === "refresh_local_account_quota").length).toBe(2);
    expect((await calls(page)).filter((call) => call.command === "refresh_local_account_quota").map((call) => call.args)).toEqual([
      { accountId: "account_synthetic_2" }, { accountId: "account_synthetic_2" },
    ]);
    await expect(member.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    await page.mouse.move(1, 1);
    for (const width of [480, 1160]) {
      await page.setViewportSize({ width, height: 900 });
      expect(await member.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
      await member.screenshot({ path: `output/playwright/siwc-metadata-${donor}-${width}.png`, animations: "disabled" });
    }
  });
}

for (const donor of ["codex", "excel_bps"] as const) {
  for (const nav of ["Connections", "Pool"] as const) {
    test(`SIWC linked reset credits use ${donor} from ${nav} without changing the selected route`, async ({ page }) => {
      await installTauriMock(page, {
        populated: true, locale: "en", usageActive: false, resetCreditsAvailable: 2,
        accountRouteKinds: [donor, "siwc"], accountRoutesGrouped: true,
      });
      await openAccounts(page);
      await page.locator(".account-route-selector > button").click();
      await page.getByRole("option", { name: "SIWC", exact: true }).click();
      if (nav === "Pool") await page.getByRole("button", { name: "Pool", exact: true }).click();
      const card = page.locator(nav === "Pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
      const client = donor === "codex" ? "Codex" : "Excel";
      const control = card.locator(".reset-credits-control");
      await expect(control.locator(".reset-credits-count")).toHaveText("2");
      await expect(control).toHaveAttribute("data-relay-tooltip", `Reset weekly quota via ${client}`);
      await control.click();
      const confirmation = page.getByRole("dialog", { name: "Do you want to reset the weekly quota?" });
      await expect(confirmation.locator(".confirm-dialog-message")).toHaveCount(0);
      await expect(confirmation.getByRole("button", { name: /^Yes \(3\)$/ })).toBeDisabled();
      await confirmation.getByRole("button", { name: "Yes", exact: true }).click();
      await expect(control.locator(".reset-credits-count")).toHaveText("1");
      await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
      const recorded = await calls(page);
      expect(recorded.filter((call) => call.command === "consume_local_reset_credit").map((call) => call.args))
        .toEqual([{ accountId: "account_synthetic_1" }]);
      expect(recorded.filter((call) => call.command === "select_local_account_route")).toHaveLength(1);
      const active = await page.evaluate(async () => {
        const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string) => Promise<{ accounts: Array<{ id: string; routeInactive?: boolean; quota: { resetCreditsAvailable: number | null } }> }> } }).__TAURI_INTERNALS__;
        const state = await native.invoke("get_local_runtime_state");
        return state.accounts.find((account) => account.id === "account_synthetic_2");
      });
      expect(active?.routeInactive).toBe(false);
      expect(active?.quota.resetCreditsAvailable).toBeNull();
    });
  }
}

for (const nav of ["Connections", "Pool"] as const) {
  test(`SIWC without a linked native reset reader keeps availability unknown in ${nav}`, async ({ page }) => {
    await installTauriMock(page, { populated: true, locale: "en", usageActive: false, accountRouteKinds: ["siwc"] });
    await openAccounts(page);
    if (nav === "Pool") await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    await expect(page.locator(".reset-credits-control")).toHaveCount(0);
    expect((await calls(page)).some((call) => call.command === "consume_local_reset_credit")).toBe(false);
  });
}

test("switching grouped routes keeps the same-plan subscription date and each route's own token", async ({ page }) => {
  const now = Date.UTC(2026, 9, 22, 12);
  await page.clock.install({ time: now });
  await page.clock.setFixedTime(now);
  await installTauriMock(page, {
    populated: true, usageActive: false, accountRouteKinds: ["excel_bps", "siwc"], accountRoutesGrouped: true,
    accountCredentialDiagnostics: { status: "not_expired", expiresAtMs: now + 10 * 86_400_000, hasRefreshToken: true, recovery: "none" },
  });
  await openAccounts(page);
  await page.evaluate((now) => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const original = native.invoke.bind(native);
    native.invoke = async (command, args, options) => {
      const result = await original(command, args, options);
      if (command === "get_local_runtime_state") {
        const accounts = (result as { accounts: import("@/features/relay/api/types").AccountSummary[] }).accounts;
        const siwc = accounts.find((account) => account.oauthClientKind === "siwc")!;
        siwc.subscription.planType = "plus";
        siwc.credentialDiagnostics = { status: "not_expired", expiresAtMs: now + 5 * 86_400_000, hasRefreshToken: true, recovery: "none" };
      }
      return result;
    };
  }, now);
  let card = page.locator(".account-card");
  const subscriptionDate = await card.locator(".account-subscription-line").textContent();
  for (const surface of ["Connections", "Pool"] as const) {
    if (surface === "Pool") {
      await page.getByRole("button", { name: "Pool", exact: true }).click();
      card = page.locator('.pool-member-card[data-member-kind="account"]');
    }
    for (const [route, expiry] of [["SIWC", "5 d 0 h 0 min"], ["Excel", "10 d 0 h 0 min"]] as const) {
      await card.locator(".account-route-selector > button").click();
      await page.getByRole("option", { name: route, exact: true }).click();
      await expect(card.locator(".account-subscription-line")).toHaveText(subscriptionDate!);
      await expect(card.locator(".account-token-expiry")).toHaveText(expiry);
      await expect(card.locator(".account-subscription-line")).toBeVisible();
      await expect(card.locator(".account-token-expiry")).toBeVisible();
      await expect(card.locator(".account-plan-badge svg, .quota-meter-heading svg")).toHaveCount(0);
      await expect(card.locator(".account-plan-badge")).toHaveText("Plus");
      if (route === "SIWC") {
        await page.mouse.move(0, 0);
        await expect(page.getByRole("tooltip")).toHaveCount(0);
        await card.screenshot({ path: `output/playwright/grouped-account-metadata-${surface.toLowerCase()}.png`, animations: "disabled" });
      }
    }
  }
});

for (const scenario of ["stale", "unknown-time", "different-plan", "own-limit", "quota-poll-error", "route-model-error", "unavailable-source"] as const) {
  test(`linked SIWC reference preserves ${scenario} without promoting donor evidence`, async ({ page }) => {
    await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true });
    await openAccounts(page);
    await page.evaluate((scenario) => {
      const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
      const original = native.invoke.bind(native);
      native.invoke = async (command, args, options) => {
        const result = await original(command, args, options);
        if (command === "get_local_runtime_state") {
          const accounts = (result as { accounts: import("@/features/relay/api/types").AccountSummary[] }).accounts;
          const donor = accounts.find((account) => account.oauthClientKind === "codex")!;
          const siwc = accounts.find((account) => account.oauthClientKind === "siwc")!;
          siwc.subscription.activeUntilMs = null;
          if (scenario === "stale" || scenario === "unknown-time") {
            const observed = scenario === "stale" ? Date.now() - 21 * 60_000 : 0;
            donor.subscription.updatedAtMs = observed || null;
            donor.quota.primary!.observedAtMs = observed;
            donor.quota.secondary!.observedAtMs = observed;
            // A fresh snapshot must not renew old per-window observations.
            donor.quota.updatedAtMs = Date.now();
          }
          if (scenario === "different-plan") {
            donor.subscription.planType = "business";
            siwc.subscription.planType = "free";
          }
          if (scenario === "own-limit") {
            siwc.quota.limitReached = true;
            siwc.operationalStatus = "quotaWait";
            siwc.routingBlockReason = "quota_exhausted";
          }
          if (scenario === "unavailable-source") delete donor.linkedMetadataEligible;
          if (scenario === "quota-poll-error" || scenario === "route-model-error") {
            siwc.quota.error = { code: "quota_prepare", occurredAtMs: Date.now() };
            siwc.quotaRefreshStatus = "failed";
            siwc.health = "degraded";
            siwc.lastErrorCode = scenario === "route-model-error" ? "models_transport" : "quota_prepare";
          }
        }
        return result;
      };
    }, scenario);
    const card = page.locator(".account-card").filter({ has: page.locator(".account-route-selector") });
    await card.locator(".account-route-selector > button").click();
    await page.getByRole("option", { name: "SIWC", exact: true }).click();
    for (const surface of ["Connections", "Pool"] as const) {
      if (surface === "Pool") await page.getByRole("button", { name: "Pool", exact: true }).click();
      const item = surface === "Pool" ? page.locator('.pool-member-card[data-member-kind="account"]') : card;
      const hasSubscriptionDate = scenario !== "different-plan" && scenario !== "unavailable-source";
      await expect(item.locator(".account-subscription-line")).toHaveCount(Number(hasSubscriptionDate));
      await expect(item.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
      if (scenario === "stale" || scenario === "unknown-time") {
        await expect(item.locator('.account-plan-badge[data-stale="true"], .quota-stack[data-stale="true"]')).toHaveCount(2);
        await expect(item.locator('.account-metadata-indicator')).toHaveCount(0);
        await expect(item.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Stale/);
        if (scenario === "unknown-time") await expect(item.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Time unknown/);
      } else if (scenario === "different-plan") {
        await expect(item.locator(".account-plan-badge")).toHaveText("Free");
        await expect(item.locator('.account-plan-badge [data-stale]')).toHaveCount(0);
        await expect(item.locator('.account-plan-badge[data-relay-tooltip]')).toHaveCount(0);
      } else if (scenario === "own-limit") {
        await expect(item.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Codex/);
        await expect(item.locator(".quota-meter strong")).toHaveText(["0%", "64%"]);
        const indicator = item.locator(".account-kind-icon, .pool-member-kind-icon");
        await expect(indicator).toHaveAttribute("data-status", "warning");
        await expect(indicator).toHaveAttribute("aria-label", /SIWC limit reached/);
        await expect(indicator).not.toHaveAttribute("aria-label", /Retry after/);
      } else if (scenario === "quota-poll-error" || scenario === "route-model-error") {
        await expect(item.locator(".quota-stack")).toHaveCount(1);
        await expect(item.locator('.quota-stack[data-stale="true"]')).toHaveCount(0);
        await expect(item.locator(".account-quota-refresh-state")).toHaveCount(0);
        await expect(item.locator('[data-status="error"]')).toHaveCount(0);
        const indicator = item.locator(".account-kind-icon, .pool-member-kind-icon");
        await expect(indicator).toHaveAttribute("data-status", scenario === "quota-poll-error" ? "ready" : "warning");
        if (scenario === "route-model-error" && surface === "Connections") {
          await expect(item.locator(".account-issue")).toHaveCount(0);
          await expect(item).not.toContainText("Models not updated");
          await expect(indicator).toHaveAccessibleName(/Could not connect to refresh models/);
        }
        if (scenario === "quota-poll-error") {
          await expect(indicator).toHaveAttribute("aria-label", /In rotation/);
          await expect(item.getByText("Waiting for quota", { exact: true })).toHaveCount(0);
          await expect(item.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Codex quota exhausted/);
          await expect(indicator).not.toHaveAttribute("aria-label", /quota_prepare|Update failed/);
          await page.mouse.move(0, 0);
          await item.screenshot({ path: `output/playwright/siwc-quota-owner-${surface.toLowerCase()}.png`, animations: "disabled" });
        }
      } else {
        await expect(item.locator(".quota-stack")).toHaveCount(0);
        await expect(item.locator(".account-quota-refresh-state")).toBeVisible();
      }
    }
    expect((await calls(page)).filter((call) => call.command === "refresh_local_account_quota")).toHaveLength(0);
  });
}

test("linked metadata becomes stale while idle without a provider refresh", async ({ page }) => {
  await page.clock.install({ time: new Date("2026-10-21T12:00:00Z") });
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true });
  await openAccounts(page);
  const card = page.locator(".account-card").filter({ has: page.locator(".account-route-selector") });
  await card.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(card.locator('.account-plan-badge[data-stale="false"], .quota-stack[data-stale="false"]')).toHaveCount(2);
  await page.clock.fastForward(21 * 60_000);
  await expect(card.locator('.account-plan-badge[data-stale="true"], .quota-stack[data-stale="true"]')).toHaveCount(2);
  expect((await calls(page)).filter((call) => call.command === "refresh_local_account_quota")).toHaveLength(0);
});

for (const locale of ["en", "ru"] as const) {
  test(`account actions omit connection management and keep saved notes ${locale}`, async ({ page }) => {
    await installTauriMock(page, { populated: true, locale, usageActive: false, accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true });
    await openAccounts(page, locale);
    const title = locale === "ru" ? "Подключения аккаунта" : "Account connections";
    const menu = page.locator(".account-card .account-row-menu");
    await menu.locator("summary").click();
    await expect(page.getByRole("menuitem", { name: title, exact: true })).toHaveCount(0);
    await expect(page.getByRole("dialog", { name: title, exact: true })).toHaveCount(0);
    const notes = locale === "ru" ? "Заметки" : "Notes";
    await expect(page.getByRole("menuitem", { name: notes, exact: true })).toBeVisible();
    await page.screenshot({ path: `output/playwright/account-menu-clean-${locale}.png`, animations: "disabled" });
    await page.getByRole("menuitem", { name: notes, exact: true }).click();
    await expect(page.getByRole("dialog", { name: notes, exact: true })).toBeVisible();
    expect((await calls(page)).some((call) => call.command === "local_account_route_candidates")).toBe(false);
    expect((await calls(page)).some((call) => call.command === "start_codex_oauth")).toBe(false);
  });
}

test("linked SIWC quota never hides a sign-in requirement on the selected route", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteReauthIndexes: [1], accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true });
  await openAccounts(page);
  const card = page.locator(".account-card").filter({ has: page.locator(".account-route-selector") });
  await card.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  await checkRequiredSignIn(card, "Sign-in required", expect);
  await expect(card.locator(".quota-stack")).toHaveCount(0);
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const member = page.locator('.pool-member-card[data-member-kind="account"]');
  const signIn = await checkRequiredSignIn(member, "Sign-in required", expect);
  await expect(member.locator(".quota-stack")).toHaveCount(0);
  await page.context().setOffline(true);
  await expect(signIn).toHaveCount(0);
  await expect(member.getByRole("status").filter({ hasText: "Sign-in required" })).toBeVisible();
  await page.context().setOffline(false);
  await expect(signIn).toBeEnabled();
});

for (const [kind, label] of [["codex", "Codex"], ["siwc", "SIWC"], ["excel_bps", "Excel"]] as const) {
test(`a missing ${kind} route starts its own authorization without reusing the current grant`, async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: [kind === "codex" ? "excel_bps" : "codex"] });
  await openAccounts(page);
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: `${label} · Connect`, exact: true }).click();
  await expect.poll(async () => (await calls(page)).some((call) => call.command === "start_codex_oauth")).toBe(true);
  const call = (await calls(page)).find((call) => call.command === "start_codex_oauth")!;
  expect(call.args.clientKind).toBe(kind);
  expect(call.args.accountId).toBeUndefined();
  if (kind === "siwc") {
    expect(call.args.routeAccountId).toBe("account_synthetic_1");
    expect(call.args).not.toHaveProperty("automaticLogin");
  } else {
    expect(call.args.automaticLogin).toEqual({ notesAccountId: "account_synthetic_1" });
  }
  expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
  await expect(page.locator(".account-route-dialog")).toHaveCount(0);
});
}

test("trashing a denied selected login leaves the other methods visible and out of the pool", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, poolMembers: true, accountRouteKinds: ["excel_bps", "siwc", "codex"],
    accountRoutesGrouped: true, accountRouteReauthIndexes: [0],
  });
  await openAccounts(page);
  const cards = page.locator(".account-card");
  await expect(cards).toHaveCount(1);
  await cards.getByRole("button", { name: "Sign-in required", exact: true }).click();
  await expect(page.getByRole("dialog").getByRole("timer")).toBeVisible();
  await emitTauriEvent(page, "relay-oauth-status", {
    loginId: "oauth_synthetic", status: "pending", signInPage: { generation: 1, issue: "account_deactivated" },
  });
  await page.getByRole("dialog", { name: "Account deactivated" }).getByRole("button", { name: "Move to trash" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(cards).toHaveCount(2);
  await expect(cards.getByRole("button", { name: "Account route: SIWC", exact: true })).toHaveCount(1);
  await expect(cards.getByRole("button", { name: "Account route: Codex", exact: true })).toHaveCount(1);
  await expect(cards.getByRole("button", { name: /^Add to pool( for images)?$/ })).toHaveCount(2);
  const recorded = await calls(page);
  expect(recorded.filter(call => call.command === "trash_local_accounts").map(call => call.args))
    .toEqual([{ accountIds: ["account_synthetic_1"] }]);
  expect(recorded.some(call => call.command === "select_local_account_route")).toBe(false);
});

test("a sign-in denial for a missing route never offers to trash the source of its notes", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["siwc"] });
  await openAccounts(page);
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "Excel · Connect", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toBeVisible();
  expect((await calls(page)).find(call => call.command === "start_codex_oauth")?.args.automaticLogin)
    .toEqual({ notesAccountId: "account_synthetic_1" });
  await emitTauriEvent(page, "relay-oauth-status", {
    loginId: "oauth_synthetic", status: "pending", signInPage: { generation: 1, issue: "account_deactivated" },
  });
  const failed = page.getByRole("dialog", { name: "Account deactivated" });
  await expect(failed.getByRole("button")).toHaveText(["Close"]);
  await failed.getByRole("button", { name: "Close" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  expect((await calls(page)).some(call => ["trash_local_accounts", "select_local_account_route"].includes(call.command))).toBe(false);
});

test("a rejected switch leaves the original route selected", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true, accountRouteSelectError: true });
  await openAccounts(page);
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect.poll(async () => (await calls(page)).filter((call) => call.command === "select_local_account_route").length).toBe(1);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "codex");
});

for (const platform of ["windows", "macos", "linux"] as const) {
for (const [kind, label] of [["codex", "Codex"], ["excel_bps", "Excel"]] as const) {
  test(`left click on missing ${kind} starts one automatic sign-in from source notes on ${platform}`, async ({ page }) => {
    await installTauriMock(page, { platform, populated: true, usageActive: false, accountRouteKinds: ["siwc"], oauthCompletedRouteKind: kind });
    await openAccounts(page);
    await page.locator(".account-route-selector > button").click();
    await page.getByRole("option", { name: `${label} · Connect`, exact: true }).click();
    await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toBeVisible();
    await expect(page.locator(".app-context-menu, .account-route-dialog")).toHaveCount(0);
    await expect(page.getByText("Trying your saved email", { exact: false })).toHaveCount(0);
    const started = (await calls(page)).filter((call) => call.command === "start_codex_oauth");
    expect(started).toHaveLength(1);
    expect(started[0]!.args).toMatchObject({ presentation: { openWindow: true, embedded: true }, clientKind: kind, automaticLogin: { notesAccountId: "account_synthetic_1" } });
    expect(started[0]!.args.accountId).toBeUndefined();
    expect((await calls(page)).some((call) => call.command === "reveal_local_account_login")).toBe(false);
    await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
    await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", kind);
    expect((await calls(page)).filter((call) => call.command === "select_local_account_route")).toHaveLength(1);
  });
}

test(`native missing-notes fallback opens manual route sign-in without the automatic hint on ${platform}`, async ({ page }) => {
  await installTauriMock(page, { platform, populated: true, usageActive: false, accountRouteKinds: ["siwc"] });
  await page.addInitScript(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> } };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args) => {
      const result = await invoke(command, args);
      return command === "start_codex_oauth" ? { ...result as object, automaticLogin: false } : result;
    };
  });
  await openAccounts(page);
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "Excel · Connect", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toBeVisible();
  await expect(page.getByText("Trying your saved email", { exact: false })).toHaveCount(0);
  await expect(page.getByRole("button", { name: platform === "windows" ? "Go to sign-in page" : "Open sign-in window", exact: true })).toBeEnabled();
});
}

for (const platform of ["windows", "macos", "linux"] as const) {
  test(`left click keeps manual SIWC sign-in on ${platform}`, async ({ page }) => {
    await installTauriMock(page, { platform, populated: true, usageActive: false, accountRouteKinds: ["codex"] });
    await openAccounts(page);
    await page.locator(".account-route-selector > button").click();
    await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
    await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toBeVisible();
    const started = (await calls(page)).filter((call) => call.command === "start_codex_oauth");
    expect(started).toHaveLength(1);
    expect(started[0]!.args).toMatchObject({ presentation: { openWindow: false, embedded: true } });
    expect(started[0]!.args).not.toHaveProperty("automaticLogin");
  });
}

for (const [kind, label] of [["codex", "Codex"], ["siwc", "SIWC"], ["excel_bps", "Excel"]] as const) {
  test(`right click on missing ${kind} no longer starts sign-in`, async ({ page }) => {
    await installTauriMock(page, { platform: "windows", populated: true, usageActive: false, accountRouteKinds: [kind === "codex" ? "siwc" : "codex"] });
    await openAccounts(page);
    await page.locator(".account-route-selector > button").click();
    await page.getByRole("option", { name: `${label} · Connect`, exact: true }).click({ button: "right" });
    expect((await calls(page)).some((call) => call.command === "start_codex_oauth")).toBe(false);
    await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toHaveCount(0);
  });
}

test("a newly authorized route is associated only after OAuth completion", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex"], oauthCompletedRouteKind: "siwc" });
  await openAccounts(page);
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
  await expect.poll(async () => (await calls(page)).some((call) => call.command === "start_codex_oauth")).toBe(true);
  expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(page.locator(".account-route-selector > button")).toHaveCount(1);
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
  const commands = await calls(page);
  expect(commands.findIndex((call) => call.command === "complete_codex_oauth")).toBeLessThan(commands.findIndex((call) => call.command === "select_local_account_route"));
  const completion = commands.findIndex((call) => call.command === "complete_codex_oauth");
  const association = commands.findIndex((call) => call.command === "select_local_account_route");
  expect(commands.slice(completion + 1, association).some((call) => call.command === "get_local_runtime_state")).toBe(false);
  expect(commands.find((call) => call.command === "select_local_account_route")?.args).toEqual({ accountId: "account_synthetic_1", connectionId: "account_synthetic_route", attach: true });
});

test("a failed association preserves the completed login and reports the switch error", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex"], oauthCompletedRouteKind: "siwc", accountRouteSelectError: true });
  await openAccounts(page);
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toBeVisible();
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect.poll(async () => (await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(true);
  await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toHaveCount(0);
  await expect(page.getByText(/The connection was saved, but linking it/)).toBeVisible();
  await page.getByRole("button", { name: "Show details", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Error details", exact: true })).toContainText("Synthetic route switch rejected");
  await expect(page.locator(".account-card")).toHaveCount(2);
  const savedIds = await page.evaluate(async () => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string) => Promise<{ accounts: Array<{ id: string }> }> } }).__TAURI_INTERNALS__;
    return (await native.invoke("get_local_runtime_state")).accounts.map((account) => account.id);
  });
  expect(savedIds).toEqual(["account_synthetic_1", "account_synthetic_route"]);
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await page.keyboard.press("Escape");
  await page.locator('.account-route-selector > button[data-value="codex"]').click();
  await page.getByRole("option", { name: "SIWC · Connect", exact: true }).click();
  await expect.poll(async () => (await calls(page)).filter((call) => call.command === "select_local_account_route").length).toBe(2);
  const recorded = await calls(page);
  expect(recorded.filter((call) => call.command === "complete_codex_oauth")).toHaveLength(1);
  expect(recorded.filter((call) => call.command === "start_codex_oauth")).toHaveLength(1);
  expect(recorded.some((call) => call.command.includes("delete_local_account"))).toBe(false);
});

test("an account-targeted automation follows the selected route and remains editable", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "excel_bps"], accountRoutesGrouped: true,
    automation: { accountSelector: { kind: "account_ids", values: ["account_synthetic_1"] } },
  });
  await openAccounts(page);
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "Excel", exact: true }).click();
  await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", "excel_bps");
  await page.getByRole("tab", { name: "Automations", exact: true }).click();
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Edit automation", exact: true });
  await expect(dialog.locator('input[type="checkbox"]:checked')).toHaveCount(1);
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  const update = (await calls(page)).find((call) => call.command === "update_quota_wake_automation");
  expect(update?.args.input).toMatchObject({ accountSelector: { kind: "account_ids", values: ["account_synthetic_2"] } });
});

test("an active request prevents route switching", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: true, accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true });
  await openAccounts(page);
  await expect(page.locator(".account-route-selector > button")).toBeDisabled();
  await expect(page.locator(".account-route-selector > button")).toHaveAccessibleName(/Wait for active requests/);
  expect((await calls(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
});

test("rotation uses the same single account and route control", async ({ page }) => {
  await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["codex", "siwc", "excel_bps"], accountRoutesGrouped: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const account = page.locator('.pool-member-card[data-member-kind="account"]');
  await expect(account).toHaveCount(1);
  await account.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "Excel", exact: true }).click();
  await expect(account).toHaveCount(1);
  await expect(account.locator(".account-route-selector > button")).toHaveAttribute("data-value", "excel_bps");
});

for (const theme of ["light", "dark"] as const) {
  for (const plan of ["plus", "pro"] as const) {
    test(`plan and route badges share sizing on account cards: ${plan}, ${theme}`, async ({ page }) => {
      await installTauriMock(page, {
        populated: true, theme, usageActive: false, accountPlanType: plan,
        accountRouteKinds: ["codex", "siwc", "excel_bps"], accountRoutesGrouped: true,
      });
      await openAccounts(page);
      const initial = page.locator(".account-card .account-route-selector > button");
      await expect(initial).toHaveCSS("height", "24px");
      await initial.click();
      await page.getByRole("option", { name: "Excel", exact: true }).click();

      for (const surface of ["connections", "pool"] as const) {
        if (surface === "pool") await page.getByRole("button", { name: "Pool", exact: true }).click();
        const card = surface === "pool"
          ? page.locator('.pool-member-card[data-member-kind="account"]')
          : page.locator(".account-card");
        await expect(card).toHaveCount(1);
        await expect(card.locator(".account-plan-badge")).toHaveText(plan === "plus" ? "Plus" : "Pro 200");
        await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "excel_bps");
        for (const width of [360, 800, 1148, 1152, 1160]) {
          await page.setViewportSize({ width, height: 900 });
          const badges = await card.locator(".account-badges").evaluate((element) => {
            const planBadge = element.querySelector(".account-plan-badge")!;
            const route = element.querySelector(".account-route-selector > button")!;
            const planBounds = planBadge.getBoundingClientRect();
            const routeBounds = route.getBoundingClientRect();
            const gap = Number.parseFloat(getComputedStyle(element).gap);
            const styles = [planBadge, route].map((badge) => {
              const bounds = badge.getBoundingClientRect();
              const style = getComputedStyle(badge);
              return { height: bounds.height, fontSize: style.fontSize,
                paddingLeft: style.paddingLeft, paddingRight: style.paddingRight, radius: style.borderRadius };
            });
            return { styles, sameLine: Math.abs(planBounds.top - routeBounds.top) < 1,
              requiredWidth: planBounds.width + routeBounds.width + gap, availableWidth: element.getBoundingClientRect().width,
              rowGap: routeBounds.top - planBounds.bottom, gap };
          });
          expect(badges.styles[0]).toEqual(badges.styles[1]);
          expect(badges.styles[0]!.height).toBe(24);
          if (width >= 800) expect(badges.sameLine, JSON.stringify({ surface, width, ...badges })).toBe(true);
          if (!badges.sameLine) {
            expect(badges.requiredWidth).toBeGreaterThan(badges.availableWidth);
            expect(badges.rowGap).toBeCloseTo(badges.gap, 0);
          }
          expect(await card.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
        }
        await page.mouse.move(1, 1);
        await card.screenshot({ path: `output/playwright/account-badge-sizing-${plan}-${surface}-${theme}.png`, animations: "disabled" });
      }
    });
  }
}

for (const width of [800, 1160]) {
  test(`the longest route label does not overlap account actions at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 850 });
    await installTauriMock(page, { populated: true, usageActive: false, accountRouteKinds: ["excel_bps", "codex", "siwc"], accountRoutesGrouped: true });
    await openAccounts(page);
    const card = page.locator(".account-card").filter({ has: page.locator(".account-route-selector") });
    const positions = await card.evaluate((element) => ({
      route: element.querySelector(".account-route-selector > button")!.getBoundingClientRect().right,
      actions: element.querySelector(".connection-card-controls")!.getBoundingClientRect().left,
      overflow: element.scrollWidth - element.clientWidth,
    }));
    expect(positions.route).toBeLessThanOrEqual(positions.actions + 1);
    expect(positions.overflow).toBeLessThanOrEqual(1);
    await card.locator(".account-route-selector > button").click();
    await expect(page.getByRole("option")).toHaveCount(3);
  });
}
