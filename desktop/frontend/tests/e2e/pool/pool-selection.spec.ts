import { expect, test, type Page } from "../../support/bun-playwright";
import type { RuntimeSnapshot } from "@/features/relay/api/types";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";
import { changedPoolFields, checkIsolatedSelection, checkPoolCountdown, poolClockStart, poolTokenDeadline } from "@shared/test-fixtures/poolSelection";

const accounts = '.pool-member-card[data-member-kind="account"]';

async function openPool(page: Page, russian = false) {
  await page.goto("/");
  await page.getByRole("button", { name: russian ? "Пул" : "Pool", exact: true }).click();
  await expect(page.locator("#splash-screen")).toHaveCount(0);
}

async function calls(page: Page, command: string) {
  return page.evaluate((name) => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
  }).__TAURI_TEST_INVOKES__.filter((call) => call.command === name), command);
}

async function expectFailure(page: Page, message: string) {
  await page.getByRole("button", { name: "Show details", exact: true }).click();
  await expect(page.getByRole("dialog")).toContainText(message);
  await page.getByRole("dialog").getByRole("button", { name: "Close", exact: true }).last().click();
}

test("selecting one pool account leaves unrelated card fields alone", async ({ page }) => {
  await installTauriMock(page, { populated: true, accountCount: 8, poolMembers: true });
  await openPool(page);
  await checkIsolatedSelection(page, `${accounts} .relay-selection-control input`, expect);
});

for (const surface of ["Pool", "Connections"]) test(`${surface}: a countdown and one token renewal leave other cards alone`, async ({ page }) => {
  await page.clock.install({ time: poolClockStart });
  await installTauriMock(page, { locale: "en", populated: true, poolMembers: true, accountCount: 6,
    accountCredentialDiagnostics: { status: "not_expired", expiresAtMs: poolTokenDeadline, hasRefreshToken: true, recovery: "none" },
  });
  await page.goto("/");
  await page.getByRole("button", { name: surface, exact: true }).click();
  const cards = surface === "Pool" ? accounts : ".account-card";
  await expect(page.locator(cards)).toHaveCount(6);
  await checkPoolCountdown(page, cards, ".account-token-expiry", "Can be refreshed", expect);
  await page.evaluate(() => {
    const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, ...args: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = async (command, ...args) => {
      const result = await invoke(command, ...args);
      if (command === "get_local_runtime_state") {
        (result as RuntimeSnapshot).accounts[0]!.credentialDiagnostics!.expiresAtMs = Date.now() + 3_600_000;
      }
      return result;
    };
  });
  const changed = await changedPoolFields(page, `${cards} .relay-selection-control input`, async () => {
    await emitTauriEvent(page, "zenith-state-changed", null);
    await page.clock.fastForward(600);
    await expect(page.locator(`${cards} .account-token-expiry`).filter({ hasText: /min/ })).toHaveCount(1);
  });
  expect(changed).toHaveLength(1);
});

test("pool selection refreshes and toggles only selected accounts and API sources", async ({ page }) => {
  await installTauriMock(page, { populated: true, accountCount: 3, sourceCount: 2 });
  await openPool(page);
  const toolbar = page.locator(".pool-member-toolbar");
  const account = page.locator('.pool-member-card[data-member-kind="account"][data-member-label="Personal Plus"]');
  const source = page.locator('.pool-member-card[data-member-kind="source"]').first();
  await account.getByRole("checkbox").press("Space");
  await expect(account.getByRole("checkbox")).toBeChecked();
  await source.getByRole("checkbox").check();
  await expect(toolbar).toContainText("Selected: 2");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(toolbar.getByRole("checkbox")).toHaveJSProperty("indeterminate", true);
  await toolbar.getByRole("button", { name: "Refresh selected", exact: true }).click();
  await expect(toolbar.getByRole("button", { name: "Refresh selected", exact: true })).toBeEnabled();
  expect((await calls(page, "refresh_local_account_quotas")).map((call) => call.args)).toEqual([
    { poolAccountIds: ["account_synthetic"] },
  ]);
  expect((await calls(page, "refresh_local_source_data")).map((call) => call.args.sourceId)).toEqual(["source_synthetic"]);
  expect(await calls(page, "refresh_local_account_quota")).toHaveLength(0);
  expect((await calls(page, "get_local_source_stats")).filter((call) => call.args.force).map((call) => call.args.sourceId)).toEqual(["source_synthetic"]);
  await expect(toolbar.getByRole("button", { name: "Enable", exact: true })).toBeDisabled();
  await toolbar.getByRole("button", { name: "Disable", exact: true }).click();
  await expect(toolbar.getByRole("button", { name: "Disable", exact: true })).toBeDisabled();
  await expect(toolbar.getByRole("button", { name: "Enable", exact: true })).toBeEnabled();
  expect((await calls(page, "set_local_account_enabled")).map((call) => call.args)).toEqual([{ accountId: "account_synthetic", enabled: false }]);
  expect((await calls(page, "set_local_source_enabled")).map((call) => call.args)).toEqual([{ sourceId: "source_synthetic", enabled: false }]);
  await toolbar.getByRole("button", { name: "Enable", exact: true }).click();
  await expect(toolbar.getByRole("button", { name: "Enable", exact: true })).toBeDisabled();
  await expect(page.locator('.pool-member-card[data-selected="true"]')).toHaveCount(2);
  await toolbar.getByRole("button", { name: "Clear selection", exact: true }).click();
  await expect(toolbar.getByRole("checkbox")).not.toBeChecked();
  await expect(toolbar.getByRole("checkbox")).toHaveJSProperty("indeterminate", false);
  await expect(page.locator('.pool-member-card[data-selected="true"]')).toHaveCount(0);
});

test("bulk pool removal confirms intent and keeps connections and credentials", async ({ page }) => {
  await installTauriMock(page, { populated: true, accountCount: 2, sourceCount: 2 });
  await openPool(page);
  const toolbar = page.locator(".pool-member-toolbar");
  await page.locator('.pool-member-card[data-member-kind="account"][data-member-label="Personal Plus"]').getByRole("checkbox").check();
  await page.locator('.pool-member-card[data-member-kind="source"]').first().getByRole("checkbox").check();
  await toolbar.getByRole("button", { name: "Remove from pool", exact: true }).click();
  await expect(page.getByRole("dialog")).toContainText("Accounts and API sources will be kept in Connections");
  await page.getByRole("dialog").getByRole("button", { name: "Cancel", exact: true }).click();
  expect(await calls(page, "set_local_pool_membership")).toHaveLength(0);
  await expect(page.locator('.pool-member-card[data-selected="true"]')).toHaveCount(2);
  await toolbar.getByRole("button", { name: "Remove from pool", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Remove from pool", exact: true }).click();
  await expect(page.locator(".pool-member-card")).toHaveCount(2);
  await expect(page.locator('.pool-member-card[data-selected="true"]')).toHaveCount(0);
  expect((await calls(page, "set_local_pool_membership")).map((call) => call.args.input)).toEqual([
    { accountIds: ["account_synthetic"], sourceIds: ["source_synthetic"], inPool: false },
  ]);
  for (const command of ["delete_local_account", "delete_local_accounts", "delete_local_source"]) expect(await calls(page, command)).toHaveLength(0);
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.locator(".account-card")).toHaveCount(2);
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await expect(page.locator(".source-card")).toHaveCount(2);
});

test("failed bulk disable keeps selection and displays the successful partial state", async ({ page }) => {
  await installTauriMock(page, { populated: true, accountCount: 2, sourceCount: 0 });
  await openPool(page);
  await page.evaluate(() => {
    const scope = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> } };
    const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
    let attempts = 0;
    scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === "set_local_account_enabled" && ++attempts === 2) {
        throw { code: "conflict", message: "Synthetic bulk failure" };
      }
      return invoke(command, args, options);
    };
  });
  const toolbar = page.locator(".pool-member-toolbar");
  for (const select of await page.locator('.pool-member-card[data-member-kind="account"]').getByRole("checkbox").all()) await select.check();
  await toolbar.getByRole("button", { name: "Disable", exact: true }).click();
  await expectFailure(page, "Synthetic bulk failure");
  await expect(toolbar).toContainText("Selected: 2");
  await expect(toolbar.getByRole("button", { name: "Enable", exact: true })).toBeEnabled();
  await expect(toolbar.getByRole("button", { name: "Disable", exact: true })).toBeEnabled();
  await toolbar.getByRole("button", { name: "Disable", exact: true }).click();
  await expect(toolbar.getByRole("button", { name: "Disable", exact: true })).toBeDisabled();
  expect((await calls(page, "set_local_account_enabled")).map((call) => call.args.accountId).sort()).toEqual(["account_synthetic", "account_synthetic_2"]);
});

test("refresh failure retains selection and still refreshes selected accounts", async ({ page }) => {
  await installTauriMock(page, { populated: true, sourceRefreshError: true });
  await openPool(page);
  const toolbar = page.locator(".pool-member-toolbar");
  await toolbar.getByRole("checkbox").check();
  await toolbar.getByRole("button", { name: "Refresh selected", exact: true }).click();
  await expectFailure(page, "Source models unavailable");
  await expect(toolbar.getByRole("checkbox")).toBeChecked();
  expect(await calls(page, "refresh_local_account_quotas")).toHaveLength(1);
  await expect(toolbar.getByRole("button", { name: "Refresh selected", exact: true })).toBeEnabled();
});

test("selected SIWC refresh lets the backend choose its linked quota connection", async ({ page }) => {
  await installTauriMock(page, { populated: true, sourceCount: 0, accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true });
  await openPool(page);
  await expect(page.locator('.pool-member-card[data-member-kind="account"]')).toHaveCount(1);
  const toolbar = page.locator(".pool-member-toolbar");
  await page.locator('.pool-member-card[data-member-kind="account"]').getByRole("checkbox").check();
  await toolbar.getByRole("button", { name: "Refresh selected", exact: true }).click();
  await expect(toolbar.getByRole("button", { name: "Refresh selected", exact: true })).toBeEnabled();
  expect((await calls(page, "refresh_local_account_quotas")).map((call) => call.args)).toEqual([
    { poolAccountIds: ["account_synthetic_1"] },
  ]);
  expect(await calls(page, "refresh_local_account_quota")).toHaveLength(0);
});

test("refreshing the entire pool reports failed quota items even when the command succeeded", async ({ page }) => {
  await installTauriMock(page, { populated: true, accountCount: 2 });
  await openPool(page);
  await page.evaluate(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> } };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args) => {
      const result = await invoke(command, args);
      return command === "refresh_local_account_quotas" ? [{ status: "succeeded" }, { status: "failed" }] : result;
    };
  });
  await page.locator(".pool-member-toolbar").getByRole("button", { name: "Refresh", exact: true }).click();
  await expectFailure(page, "Some quotas could not be refreshed.");
  expect(await calls(page, "refresh_local_account_quotas")).toHaveLength(1);
});

test("an account failure in a completed quota batch keeps selection and shows the error", async ({ page }) => {
  await installTauriMock(page, { populated: true, sourceCount: 0, accountCount: 2 });
  await openPool(page);
  await page.evaluate(() => {
    const scope = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> } };
    const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
    scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      if (command !== "refresh_local_account_quotas") return result;
      const ids = args?.poolAccountIds as string[];
      return [
        { accountId: ids[0], status: "succeeded" },
        { accountId: ids[1], status: "failed", error: { code: "gateway_unavailable", message: "Synthetic quota read failed" } },
      ];
    };
  });
  const toolbar = page.locator(".pool-member-toolbar");
  await toolbar.getByRole("checkbox").check();
  await toolbar.getByRole("button", { name: "Refresh selected", exact: true }).click();
  await expectFailure(page, "Synthetic quota read failed");
  await expect(toolbar.getByRole("checkbox")).toBeChecked();
  expect(await calls(page, "refresh_local_account_quotas")).toHaveLength(1);
});

test("bulk removal locks selection while saving and retains it on failure", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  await openPool(page);
  await page.evaluate(() => {
    const scope = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> };
      __FAIL_POOL_REMOVE__: () => void;
    };
    const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
    let failed = false;
    scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === "set_local_pool_membership" && !failed) {
        failed = true;
        await new Promise<void>((resolve) => { scope.__FAIL_POOL_REMOVE__ = resolve; });
        throw { code: "conflict", message: "Synthetic membership failure" };
      }
      return invoke(command, args, options);
    };
  });
  const toolbar = page.locator(".pool-member-toolbar");
  await toolbar.getByRole("checkbox").check();
  await toolbar.getByRole("button", { name: "Remove from pool", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Remove from pool", exact: true }).click();
  await expect(toolbar.getByRole("checkbox")).toBeDisabled();
  await expect(toolbar.getByRole("button", { name: "Clear selection", exact: true })).toBeDisabled();
  for (const checkbox of await page.locator(".pool-member-card").getByRole("checkbox").all()) await expect(checkbox).toBeDisabled();
  await page.evaluate(() => (window as unknown as { __FAIL_POOL_REMOVE__: () => void }).__FAIL_POOL_REMOVE__());
  await expectFailure(page, "Synthetic membership failure");
  await expect(page.locator('.pool-member-card[data-selected="true"]')).toHaveCount(2);
  await toolbar.getByRole("button", { name: "Remove from pool", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Remove from pool", exact: true }).click();
  await expect(page.locator(".pool-member-card")).toHaveCount(0);
  await expect(toolbar).toHaveCount(0);
  expect(await calls(page, "set_local_pool_membership")).toHaveLength(1);
});

test("selection cannot refresh accounts needing sign-in or sources without credentials", async ({ page }) => {
  await installTauriMock(page, { populated: true, quotaRefreshStatus: "requires_reauth", sourceSecretAvailable: false });
  await openPool(page);
  const toolbar = page.locator(".pool-member-toolbar");
  await toolbar.getByRole("checkbox").check();
  await expect(toolbar.getByRole("button", { name: "Refresh selected", exact: true })).toBeDisabled();
  expect(await calls(page, "refresh_local_account_quotas")).toHaveLength(0);
  expect(await calls(page, "refresh_local_source_data")).toHaveLength(0);
  await expect(toolbar.getByRole("button", { name: "Remove from pool", exact: true })).toBeEnabled();
});

for (const locale of ["ru", "en"] as const) {
  for (const theme of ["dark", "light"] as const) {
    for (const width of [1160, 840, 390, 360]) {
      test(`pool selection stays compact ${locale} ${theme} ${width}`, async ({ page }, testInfo) => {
        const ru = locale === "ru";
        await installTauriMock(page, { populated: true, accountRouteKinds: Array.from({ length: 16 }, () => "excel_bps" as const), sourceCount: 3, locale, theme });
        await page.setViewportSize({ width, height: 844 });
        await openPool(page, ru);
        const controls = page.locator(".pool-controls");
        const toolbar = page.locator(".pool-member-toolbar");
        const hintText = ru ? "Выбрать всех" : "Select all";
        const selectAll = toolbar.getByRole("checkbox", { name: ru ? "Выбрать всех участников пула" : "Select all pool members", exact: true });
        const hint = page.getByRole("tooltip", { name: hintText, exact: true });
        const caption = toolbar.getByText(hintText, { exact: true });
        await expect(caption).toHaveCount(0);
        await expect(hint).toBeHidden();
        await selectAll.hover();
        await expect(hint).toBeVisible();
        if (ru && theme === "dark" && width === 1160)
          await page.screenshot({ path: testInfo.outputPath("pool-select-all-hover.png"), animations: "disabled" });
        await page.mouse.move(1, 1);
        await expect(hint).toBeHidden();
        const before = (await controls.boundingBox())!.height;
        const selection = page.locator(".pool-member-card").first().getByRole("checkbox");
        await selection.focus();
        await page.keyboard.press("Space");
        await expect(selection).toBeChecked();
        await expect(selectAll).toHaveJSProperty("indeterminate", true);
        await selectAll.check();
        await expect(page.locator('.pool-member-card[data-selected="true"]')).toHaveCount(19);
        await expect(toolbar).toContainText(ru ? "Выбрано: 19" : "Selected: 19");
        expect((await controls.boundingBox())!.height).toBeLessThanOrEqual(before + 1);
        expect(await toolbar.evaluate((element) => {
          const bounds = element.getBoundingClientRect();
          const boxes = [...element.querySelectorAll<HTMLElement>("button, input, .pool-selected-count")].map((item) => item.getBoundingClientRect());
          return bounds.left >= 0 && bounds.right <= innerWidth && element.scrollWidth <= element.clientWidth + 1
            && boxes.every((box) => box.left >= bounds.left && box.right <= bounds.right && box.top >= bounds.top && box.bottom <= bounds.bottom)
            && boxes.every((box, i) => boxes.slice(i + 1).every((other) => box.right <= other.left || other.right <= box.left));
        })).toBe(true);
        expect(await page.locator(".pool-member-card").evaluateAll((cards) => cards.every((card) => card.scrollWidth <= card.clientWidth + 1))).toBe(true);
        await page.mouse.move(1, 1);
        await page.screenshot({ path: testInfo.outputPath("pool-selection.png"), animations: "disabled" });
        await selectAll.uncheck();
        await expect(page.locator('.pool-member-card[data-selected="true"]')).toHaveCount(0);
        await expect(caption).toHaveCount(0);
        await expect(toolbar.getByRole("button", { name: ru ? "Настройки ротации пула" : "Pool rotation settings", exact: true })).toBeVisible();
      });
    }
  }
}
