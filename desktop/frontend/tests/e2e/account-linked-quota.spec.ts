import { expect, test, type Page } from "../bun-playwright";
import { emitTauriEvent, installTauriMock } from "./tauri-mock";
import type { AccountSummary, CandidateRuntimeSnapshot, PoolRotationView, RuntimeSnapshot } from "../../src/features/relay/api/types";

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
    await installTauriMock(page, {
      populated: true, usageActive: false, locale, theme: russian ? "dark" : "light",
      accountRouteKinds: ["siwc"], quotaAvailable: true, oauthCompletedRouteKind: kind,
    });
    await page.goto("/");
    await page.getByRole("button", {
      name: surface === "pool" ? "Пул" : "Connections", exact: true,
    }).click();
    const card = page.locator(surface === "pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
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
    expect((await invocations(page)).some((call) => call.command === "start_codex_oauth")).toBe(false);
    const client = kind === "excel_bps" ? excel : codex;
    await (kind === "excel_bps" ? codex : excel).focus();
    await page.keyboard.press(kind === "excel_bps" ? "Shift+Tab" : "Tab");
    await expect(client).toBeFocused();
    await expect(client).toHaveCSS("outline-style", "solid");
    await client.press("Enter");
    const dialog = page.getByRole("dialog", { name: russian ? "Войти" : "Sign in", exact: true });
    await expect(dialog).toBeVisible();
    const started = (await invocations(page)).find((call) => call.command === "start_codex_oauth");
    expect(started?.args).toMatchObject({ clientKind: kind, presentation: { openWindow: false } });
    expect(started?.args).not.toHaveProperty("accountId");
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

for (const failure of ["expired", "quota_unauthorized", "quota_timeout"] as const) {
  test(`a linked reader's ${failure} does not ask SIWC to sign in`, async ({ page }) => {
    await installTauriMock(page, {
      populated: true, usageActive: false, accountRouteKinds: ["siwc", "excel_bps"], accountRoutesGrouped: true,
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
          siwc.quota.primary = {
            kind: "primary", availableBasisPoints: null, explicitlyFull: null,
            resetAtMs: Date.now() + 600_000, windowMinutes: 300, observedAtMs: Date.now(),
          };
          reader.quotaRefreshStatus = failure === "expired" ? "requires_reauth" : "failed";
          reader.quota.primary = reader.quota.secondary = null;
          reader.quota.supplemental = [];
          if (failure !== "expired") reader.quota.error = { code: failure, occurredAtMs: Date.now() };
        }
        return result;
      };
    }, failure);
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const card = page.locator(".account-card");
    await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    await expect(card.locator(".quota-stack")).toHaveCount(0);
    const excel = card.getByRole("button", { name: "Sign in with Excel", exact: true });
    if (failure === "quota_timeout") {
      await expect(excel).toHaveCount(0);
      return;
    }
    await excel.click();
    await expect(page.getByRole("dialog", { name: "Sign in", exact: true })).toBeVisible();
    expect((await invocations(page)).find((call) => call.command === "start_codex_oauth")?.args)
      .toMatchObject({ accountId: "account_synthetic_2", presentation: { openWindow: false } });
    expect((await invocations(page)).some((call) => call.command === "select_local_account_route")).toBe(false);
  });
}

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
      const client = donor === "codex" ? "Codex" : "Excel / BPS";
      const rotation = locale === "ru" ? "В ротации" : "In rotation";
      const waiting = locale === "ru" ? "Ожидает квоту" : "Waiting for quota";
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
      if (condition !== "small_positive") await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Source: Excel \/ BPS.*Stale/);
      await expect(card.locator(".account-route-selector > button")).toHaveAttribute("data-value", "siwc");
    }
  });
}

test("SIWC own quota exhaustion remains authoritative over linked available counters", async ({ page }) => {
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
        const account = (result as { accounts: AccountSummary[] }).accounts.find((item) => item.oauthClientKind === "siwc")!;
        account.quota.limitReached = true;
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
    await expect(card.locator(".quota-meter")).toHaveCount(0);
    await expect(card.locator(".account-quota-sign-in")).toHaveCount(0);
    await expect(card.locator(".account-quota-refresh-state")).toHaveText("Waiting for quota");
  }
});

test("SIWC shows its own limit beside linked percentages and clears the wait after recovery", async ({ page }) => {
  await installTauriMock(page, {
    populated: true, usageActive: false, locale: "ru", quotaAvailable: true,
    accountRouteKinds: ["codex", "siwc"], accountRoutesGrouped: true,
  });
  await page.addInitScript(() => {
    const host = window as unknown as {
      siwcRecovered?: boolean;
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    };
    const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    let siwcId: string | undefined;
    const project = (order: CandidateRuntimeSnapshot[] | undefined) => {
      const candidate = order?.find((item) => item.candidateId === siwcId);
      if (candidate) Object.assign(candidate, { available: Boolean(host.siwcRecovered), quotaWait: !host.siwcRecovered });
    };
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await original(command, args, options);
      if (command === "get_local_runtime_state") {
        const snapshot = result as RuntimeSnapshot;
        const account = snapshot.accounts.find((item) => item.oauthClientKind === "siwc")!;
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
    const card = page.locator(surface === "pool" ? '.pool-member-card[data-member-kind="account"]' : ".account-card");
    const indicator = card.locator(".account-kind-icon, .pool-member-kind-icon");
    await expect(indicator).toHaveAttribute("data-status", "warning");
    await expect(indicator).toHaveAttribute("aria-label", /(?:^| · )Достигнут лимит(?: · |$)/);
    await expect(card.locator(".quota-stack")).toHaveAttribute("data-relay-tooltip", /Codex/);
    await expect(card.locator(".quota-meter strong").first()).toHaveText(/^[1-9]\d*%$/);
  }
  await page.evaluate(() => { Object.assign(window, { siwcRecovered: true }); });
  await expect(page.locator('.pool-member-card[data-member-kind="account"] .pool-member-kind-icon')).toHaveAttribute("aria-label", /В ротации/, { timeout: 10_000 });
  await expect(page.locator('.pool-member-card[data-member-kind="account"] .pool-member-kind-icon')).toHaveAttribute("data-status", "ready");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await expect(page.locator(".account-card .account-kind-icon")).toHaveAttribute("aria-label", /В ротации/);
});
