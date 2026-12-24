import { expect, test, type Page } from "../../support/bun-playwright";
import type { OperationalStatus, RuntimeSnapshot } from "@/features/relay/api/types";
import { installTauriMock, emitTauriEvent } from "../tauri-mock";

type Preview = "complete" | "empty" | "partial" | "stale";
const mixedStatuses: OperationalStatus[] = ["unavailable", "quotaWait", "disabled", "rotation", "unavailable", "rotation"];

async function setPoolState(
  page: Page,
  statuses: OperationalStatus[],
  preview: Preview = "complete",
  hasModels = true,
  memberOrder: number[] = statuses.map((_, index) => index),
) {
  await page.evaluate(async ({ statuses, preview, hasModels, memberOrder }) => {
    const scope = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    };
    const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
    const snapshotCommand = "get_local_runtime_state";
    const orderCommand = "get_local_runtime_order";
    const runtime = await invoke(snapshotCommand) as RuntimeSnapshot;
    runtime.sources = [];
    runtime.accounts = runtime.accounts.slice(0, statuses.length).map((account, index) => ({
      ...account,
      label: `Fixture ${index + 1}`,
      identityHint: `Fixture ${index + 1}`,
      inPool: true,
      enabled: statuses[index] !== "disabled",
      draining: false,
      operationalStatus: statuses[index],
      authState: statuses[index] === "unavailable"
        ? { state: "requires_reauth", reason: "invalid_grant" }
        : { state: "active" },
      health: "healthy",
      secretAvailable: true,
      proxyAvailable: true,
      lastErrorCode: null,
      models: ["gpt-5.4"],
      quotaRefreshStatus: "updated",
      quota: {
        ...account.quota,
        primary: account.quota.primary ? { ...account.quota.primary, availableBasisPoints: statuses[index] === "quotaWait" ? 0 : 7200 } : null,
        secondary: account.quota.secondary ? { ...account.quota.secondary, availableBasisPoints: 6400 } : null,
        limitReached: statuses[index] === "quotaWait",
        error: null,
      },
    }));
    runtime.gateway.candidateCount = statuses.filter((status) => status === "rotation").length;
    runtime.gateway.visibleModelIds = hasModels ? ["gpt-5.4"] : [];
    runtime.gateway.poolRotation = { preset: "recommended", memberOrder: memberOrder.map((index) => `account:${runtime.accounts[index]!.id}`) };
    runtime.gateway.routingOrder = runtime.accounts.map((account, index) => ({
      candidateId: account.id,
      memberKey: `account:${account.id}`,
      kind: "oauth_account" as const,
      available: preview !== "stale" && account.operationalStatus === "rotation",
      nextForNewRequest: preview === "complete" && index === statuses.indexOf("rotation"),
      activityRevision: 0,
      inFlight: 0,
      activeRequestCount: 0,
      activeModels: [],
      lastUsedAtMs: null,
      nextRetryAtMs: null,
      halfOpen: false,
      dispatches: 0,
    })).filter((candidate, index) => preview !== "empty"
      && (preview !== "partial" || statuses[index] === "unavailable"));
    scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === snapshotCommand) return structuredClone(runtime);
      if (command === orderCommand) return structuredClone({ routingOrder: runtime.gateway.routingOrder, poolRotation: runtime.gateway.poolRotation });
      return invoke(command, args, options);
    };
  }, { statuses, preview, hasModels, memberOrder });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(page.locator('.pool-member-card[data-member-label="Fixture 1"]')).toBeVisible();
}

for (const locale of ["ru", "en"] as const) {
  test(`${locale} API source shared waits show all models and distinguish payment`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: locale === "ru" ? 1160 : 390, height: 844 });
    await installTauriMock(page, { mode: "local", locale, usagePresent: false, theme: locale === "ru" ? "dark" : "light" });
    await page.addInitScript(() => {
      type Phase = "quota" | "payment" | "partial";
      const host = window as unknown as {
        sourceWaitPhase?: Phase;
        __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      };
      const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      const models = Array.from({ length: 29 }, (_, index) => `synthetic-model-${index + 1}`);
      const retryAtMs = Date.now() + 600_000;
      const order = () => {
        const phase = host.sourceWaitPhase ?? "quota";
        return ["responses", "messages"].map((binding) => ({
          candidateId: `source_synthetic::${binding}`, memberKey: "source:source_synthetic",
          kind: "api_source" as const, available: phase === "partial",
          quotaWait: phase === "quota", balanceWait: phase === "payment",
          inFlight: 0, activeRequestCount: 0, activeModels: [], halfOpen: false, dispatches: 1,
          lastUsedAtMs: null, nextRetryAtMs: retryAtMs, allModelsHaveRetry: phase !== "partial",
          modelRetries: (phase === "partial" ? models.slice(0, 1) : models).map((model) => ({ model, retryAtMs })),
        }));
      };
      host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
        const result = await invoke(command, args, options);
        if (command === "get_local_runtime_state") {
          const runtime = result as RuntimeSnapshot;
          runtime.accounts = [];
          runtime.sources = runtime.sources.slice(0, 1).map((source) => ({
            ...source, models, lastErrorCode: host.sourceWaitPhase === "payment" ? "upstream_insufficient_balance" : null,
          }));
          runtime.gateway.routingOrder = order();
          runtime.gateway.visibleModelIds = models;
        } else if (command === "get_local_runtime_order") {
          (result as { routingOrder: RuntimeSnapshot["gateway"]["routingOrder"] }).routingOrder = order();
        }
        return result;
      };
    });
    await page.goto("/");
    for (const phase of ["quota", "payment", "partial"] as const) {
      await page.evaluate((phase) => { Object.assign(window, { sourceWaitPhase: phase }); }, phase);
      await emitTauriEvent(page, "zenith-state-changed", null);
      for (const [name, selector] of [
        [locale === "ru" ? "Пул" : "Pool", ".pool-member-kind-icon"],
        [locale === "ru" ? "Подключения" : "Connections", ".source-card .account-kind-icon"],
      ] as const) {
        await page.getByRole("button", { name, exact: true }).click();
        if (selector.startsWith(".source-card")) {
          await page.getByRole("tab", { name: locale === "ru" ? "Источники API" : "Sources", exact: true }).click();
        }
        const indicator = page.locator(selector);
        const scope = phase === "partial" ? "synthetic-model-1" : locale === "ru" ? "Все модели" : "All models";
        if (!(selector.startsWith(".source-card") && phase === "payment")) {
          await expect(indicator).toHaveAttribute("aria-label", new RegExp(scope));
        }
        if (phase !== "partial") await expect(indicator).not.toHaveAttribute("aria-label", /synthetic-model/);
        if (phase === "payment") {
          await expect(indicator).toHaveAttribute("data-status", "error");
          await expect(indicator).toHaveAttribute("aria-label", locale === "ru" ? /Требуется оплата/ : /Payment required/);
          await expect(indicator).not.toHaveAttribute("aria-label", /429|повтор после|retry after|Waiting for quota/);
        }
        await indicator.hover();
        const tooltip = page.getByRole("tooltip");
        await expect(tooltip).toBeVisible();
        await expect(tooltip).toContainText(scope);
        if (phase !== "partial") await expect(tooltip).not.toContainText("synthetic-model");
        const bounds = await tooltip.boundingBox();
        expect(bounds).not.toBeNull();
        expect(bounds!.x).toBeGreaterThanOrEqual(0);
        expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(page.viewportSize()!.width);
        await page.screenshot({ path: testInfo.outputPath(`${phase}-${name === "Пул" || name === "Pool" ? "pool" : "connections"}.png`), animations: "disabled" });
        await page.mouse.move(0, 0);
      }
    }
  });

  test(`${locale} account indicators separate monitoring, connection recovery and terminal blocks`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale, accountCount: 1, quotaAvailable: true, usagePresent: false });
    await page.goto("/");
    const poolName = locale === "ru" ? "Пул" : "Pool";
    const connectionsName = locale === "ru" ? "Подключения" : "Connections";
    await page.getByRole("button", { name: poolName, exact: true }).click();
    await setPoolState(page, ["rotation"]);

    const phases = [
      { state: "monitoring", tone: "warning" },
      { state: "cooldown", tone: "warning" },
      { state: "rateLimit", tone: "warning" },
      { state: "busy", tone: "warning" },
      { state: "draining", tone: "disabled" },
      { state: "recovering", tone: "info" },
      { state: "healthy", tone: "ready" },
      { state: "blocked", tone: "error" },
    ] as const;
    for (const { state, tone } of phases) {
      await page.getByRole("button", { name: poolName, exact: true }).click();
      await page.evaluate(async (state) => {
        const scope = window as unknown as {
          __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
        };
        const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
        const runtime = await invoke("get_local_runtime_state") as RuntimeSnapshot;
        const account = runtime.accounts[0]!;
        const waiting = state === "cooldown" || state === "rateLimit" || state === "busy" || state === "draining";
        account.operationalStatus = waiting || state === "blocked" ? "unavailable" : "rotation";
        account.draining = state === "draining";
        if (account.quota.primary) account.quota.primary.availableBasisPoints = 10_000;
        if (account.quota.secondary) account.quota.secondary.availableBasisPoints = 10_000;
        account.proxyAvailable = state !== "blocked";
        account.routingBlockReason = state === "blocked" ? "proxy_unavailable" : null;
        account.lastErrorCode = state === "cooldown" || state === "blocked" ? "upstream_transport_connect" : null;
        account.quotaRefreshStatus = state === "monitoring" ? "failed" : "updated";
        account.quota.error = state === "monitoring" ? { code: "quota_timeout", observedAtMs: Date.now() } : null;
        runtime.gateway.candidateCount = account.operationalStatus === "rotation" ? 1 : 0;
        runtime.gateway.routingOrder = runtime.gateway.routingOrder!.map((candidate) => ({
          ...candidate,
          available: account.operationalStatus === "rotation",
          halfOpen: state === "recovering",
          nextForNewRequest: account.operationalStatus === "rotation",
          nextRetryAtMs: state === "cooldown" || state === "rateLimit" ? Date.now() + 60_000 : null,
          capacityWait: state === "busy",
          quotaWait: false,
        }));
        scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
          if (command === "get_local_runtime_state") return structuredClone(runtime);
          if (command === "get_local_runtime_order") return structuredClone({ routingOrder: runtime.gateway.routingOrder, poolRotation: runtime.gateway.poolRotation });
          return invoke(command, args, options);
        };
      }, state);
      await emitTauriEvent(page, "zenith-state-changed", null);
      const poolIcon = page.locator('.pool-member-card[data-member-label="Fixture 1"] .pool-member-kind-icon');
      await expect(poolIcon).toHaveAttribute("data-status", tone);
      const statusLabel = state === "cooldown" || state === "rateLimit"
        ? locale === "ru" ? "Ожидает повтора" : "Waiting to retry"
        : state === "busy"
          ? locale === "ru" ? "Занят" : "At capacity"
          : state === "draining"
            ? locale === "ru" ? "Завершает запросы" : "Finishing requests"
            : state === "healthy" ? locale === "ru" ? "В ротации" : "In rotation" : null;
      if (statusLabel) await expect(poolIcon).toHaveAttribute("aria-label", new RegExp(statusLabel));
      const monitoringLabel = locale === "ru" ? "Время ожидания обновления квоты истекло" : "Quota refresh timed out";
      if (state === "monitoring") {
        await expect(poolIcon).toHaveAttribute("aria-label", monitoringLabel);
        await expect(page.locator(".pool-routing-alert")).toHaveCount(0);
      }
      await page.getByRole("button", { name: connectionsName, exact: true }).click();
      const connectionIcon = page.locator(".account-card").filter({ hasText: "Fixture 1" }).locator(".account-kind-icon");
      await expect(connectionIcon).toHaveAttribute("data-status", tone);
      if (statusLabel) await expect(connectionIcon).toHaveAttribute("aria-label", new RegExp(statusLabel));
      if (state === "monitoring") await expect(connectionIcon).toHaveAttribute("aria-label", monitoringLabel);
    }
  });
}

for (const mode of ["local"] as const) {
  for (const preview of ["empty", "partial", "stale"] as const) {
    test(`${mode} mixed pool stays usable with ${preview} route telemetry`, async ({ page }) => {
      await installTauriMock(page, { mode, locale: "en", accountCount: 6, usagePresent: false });
      await page.goto("/");
      await page.getByRole("button", { name: "Pool", exact: true }).click();
      await setPoolState(page, mixedStatuses, preview, true, [5, 3, 1, 0, 4, 2]);

      await expect(page.locator(".pool-routing-alert")).toHaveCount(0);
      await expect(page.locator(".pool-current-route")).toHaveText("Waiting for the first request");
      await expect(page.getByRole("button", { name: "Connect", exact: true })).toBeEnabled();
      const poolOrder = ["Fixture 6", "Fixture 4", "Fixture 2", "Fixture 1", "Fixture 5", "Fixture 3"];
      const connectionOrder = ["Fixture 4", "Fixture 6", "Fixture 2", "Fixture 1", "Fixture 5", "Fixture 3"];
      await expect(page.locator(".pool-member-name")).toHaveText(poolOrder);

      await page.getByRole("button", { name: "Connections", exact: true }).click();
      await expect(page.locator(".account-card .account-identity > strong")).toHaveText(connectionOrder);
    });
  }
}

test("unavailable pool shows counts without a duplicate status banner", async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installTauriMock(page, { mode: "local", locale: "ru", accountCount: 6, usagePresent: false, theme: "dark" });
  await page.goto("/");
  await page.getByRole("button", { name: "Пул", exact: true }).click();
  await setPoolState(page, ["unavailable", "quotaWait", "disabled", "unavailable"]);
  await expect(page.locator(".pool-routing-alert")).toHaveCount(0);
  const summary = page.locator(".pool-summary");
  await expect(summary.locator('[data-tone="error"] strong')).toHaveText("2");
  await expect(summary.locator("div").nth(1).locator("strong")).toHaveText("1");
  await expect(summary.locator("div").nth(3).locator("strong")).toHaveText("1");
  await expect(page.locator(".pool-controls + .pool-member-list")).toHaveCount(1);
  await page.screenshot({ path: testInfo.outputPath("unavailable-mobile.png"), animations: "disabled" });
});

test("quota waits and disabled models stay visible without extra pool banners", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", accountCount: 6, usagePresent: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await setPoolState(page, ["quotaWait", "quotaWait"]);
  await expect(page.locator(".pool-routing-alert")).toHaveCount(0);
  await expect(page.locator(".pool-summary > div").nth(1).locator("strong")).toHaveText("2");

  await setPoolState(page, ["rotation", "unavailable"], "complete", false);
  await expect(page.locator(".pool-routing-alert")).toHaveCount(0);
  await expect(page.locator(".pool-current-route")).toHaveText("No available models");
});

for (const width of [1920, 390]) {
  test(`pool keeps recovery forecasts off the screen at ${width}px`, async ({ page }, testInfo) => {
    const locale = width === 390 ? "en" : "ru";
    await page.setViewportSize({ width, height: 900 });
    await page.clock.install();
    await installTauriMock(page, {
      mode: "local", locale, theme: width === 390 ? "light" : "dark",
      accountCount: 4, quotaAvailable: true, usagePresent: false,
    });
    await page.goto("/");
    await page.getByRole("button", { name: locale === "ru" ? "Пул" : "Pool", exact: true }).click();
    await setPoolState(page, ["quotaWait", "quotaWait", "quotaWait", "unavailable"], "complete", true, [1, 0, 2, 3]);
    await page.evaluate(async () => {
      const scope = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      };
      const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
      const runtime = await invoke("get_local_runtime_state") as RuntimeSnapshot;
      const [weekly, short, unknown] = runtime.accounts;
      const now = Date.now();
      const shortReset = now + 20_000;
      const weeklyReset = now + 3 * 86_400_000;
      weekly.quota.primary!.availableBasisPoints = 0;
      weekly.quota.primary!.resetAtMs = now + 60_000;
      weekly.quota.secondary!.availableBasisPoints = 0;
      weekly.quota.secondary!.resetAtMs = weeklyReset;
      short.quota.primary!.windowMinutes = 300;
      short.quota.primary!.resetAtMs = shortReset;
      if (unknown.quota.primary) unknown.quota.primary.resetAtMs = null;
      if (unknown.quota.secondary) unknown.quota.secondary.resetAtMs = null;
      const poolRotation = {
        ...runtime.gateway.poolRotation!,
        recoveryOrder: [
          { memberKey: `account:${short.id}`, atMs: shortReset },
          { memberKey: `account:${weekly.id}`, atMs: weeklyReset },
        ],
      };
      runtime.gateway.poolRotation = poolRotation;
      for (const [index, candidate] of runtime.gateway.routingOrder!.entries()) {
        candidate.quotaWait = index < 3;
        // Linked quota evaluation can wake earlier than the real reset.
        candidate.nextRetryAtMs = index === 0 ? now + 5_000 : index === 1 ? shortReset : null;
        candidate.linkedQuotaWait = index === 0;
      }
      scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
        if (command === "test_confirm_recovery") {
          short.operationalStatus = "rotation";
          short.routingBlockReason = null;
          short.quota.limitReached = false;
          short.quota.primary!.availableBasisPoints = 10_000;
          short.quota.primary!.resetAtMs = Date.now() + 18_000_000;
          poolRotation.recoveryOrder.shift();
          const ready = runtime.gateway.routingOrder![1]!;
          ready.available = ready.nextForNewRequest = true;
          ready.quotaWait = false;
          ready.nextRetryAtMs = null;
          return;
        }
        if (command === "get_local_runtime_state") return structuredClone(runtime);
        if (command === "get_local_runtime_order") return structuredClone({
          routingOrder: runtime.gateway.routingOrder, poolRotation: runtime.gateway.poolRotation,
        });
        return invoke(command, args, options);
      };
    });
    await emitTauriEvent(page, "zenith-state-changed", null);

    const cards = page.locator(".pool-member-card");
    const forecast = page.locator(".pool-recovery-summary, .pool-member-recovery");
    const summary = page.locator(".pool-runtime-strip");
    const unavailable = locale === "ru" ? "Нет доступного маршрута" : "No route available";
    await expect(cards.locator(".pool-member-name")).toHaveText(["Fixture 2", "Fixture 1", "Fixture 3", "Fixture 4"]);
    await expect(forecast).toHaveCount(0);
    await expect(cards.first().locator(".pool-member-kind-icon")).toHaveAttribute("data-status", "warning");
    await expect(summary).toHaveText(unavailable);
    await page.screenshot({ path: testInfo.outputPath("pool-waiting.png"), animations: "disabled" });

    await page.clock.fastForward(21_000);
    await expect(cards.first().locator(".pool-member-kind-icon")).toHaveAttribute("data-status", "warning");
    await expect(summary).toHaveText(unavailable);

    await page.evaluate(() => (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string) => Promise<unknown> } })
      .__TAURI_INTERNALS__.invoke("test_confirm_recovery"));
    await emitTauriEvent(page, "zenith-state-changed", null);
    await expect(summary).toHaveText(locale === "ru" ? "Ожидает первого запроса" : "Waiting for the first request");
    await expect(forecast).toHaveCount(0);
    expect(await page.locator(".pool-runtime-strip, .pool-member-card").evaluateAll((elements) =>
      elements.every((element) => element.scrollWidth <= element.clientWidth))).toBe(true);
    await page.screenshot({ path: testInfo.outputPath("pool-recovered.png"), animations: "disabled" });
  });
}

test("SIWC quota wait without counters stays a waiting warning on both account surfaces", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", accountCount: 2, usagePresent: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await setPoolState(page, ["quotaWait"]);
  await page.evaluate(async () => {
    const scope = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    };
    const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
    const runtime = await invoke("get_local_runtime_state") as RuntimeSnapshot;
    const account = runtime.accounts[0];
    account.oauthClientKind = "siwc";
    account.quotaRefreshStatus = "pending";
    account.quota = { primary: null, secondary: null, supplemental: [], limitReached: false, updatedAtMs: null, error: null };
    runtime.gateway.routingOrder = runtime.gateway.routingOrder?.map((candidate) => ({ ...candidate, quotaWait: true }));
    scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === "get_local_runtime_state") return structuredClone(runtime);
      if (command === "get_local_runtime_order") return structuredClone({ routingOrder: runtime.gateway.routingOrder, poolRotation: runtime.gateway.poolRotation });
      return invoke(command, args, options);
    };
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  const poolIndicator = page.locator(".pool-member-card .pool-member-kind-icon");
  await expect(poolIndicator).toHaveAttribute("data-status", "warning");
  await expect(poolIndicator).toHaveAttribute("aria-label", "SIWC limit reached");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const accountIndicator = page.locator(".account-card .account-kind-icon");
  await expect(accountIndicator).toHaveAttribute("data-status", "warning");
  await expect(accountIndicator).toHaveAttribute("aria-label", /^SIWC limit reached(?: ·|$)/);
  await expect(accountIndicator).not.toHaveAttribute("aria-label", /Quota not provided|Unavailable/);
});

test("mixed pool groups remain readable on a narrow screen", async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installTauriMock(page, { mode: "local", locale: "ru", accountCount: 6, usagePresent: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Пул", exact: true }).click();
  await setPoolState(page, mixedStatuses);
  await expect(page.locator(".pool-routing-alert")).toHaveCount(0);
  await expect(page.locator(".pool-current-route")).toHaveText("Ожидает первого запроса");
  expect(await page.locator(".pool-member-card").evaluateAll((cards) => cards.every((card) => {
    const rect = card.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && card.scrollWidth <= card.clientWidth;
  }))).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("mixed-mobile.png"), animations: "disabled" });
});

test("pool shows confirmed activity and rejects events from replaced runtimes", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", accountCount: 1, quotaAvailable: true, usagePresent: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.evaluate(async () => {
    const scope = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __POOL_RUNTIME__: RuntimeSnapshot;
    };
    const invoke = scope.__TAURI_INTERNALS__.invoke.bind(scope.__TAURI_INTERNALS__);
    const runtime = await invoke("get_local_runtime_state") as RuntimeSnapshot;
    runtime.gateway.routingOrder = [...runtime.gateway.routingOrder ?? []]
      .sort((a, b) => Number(a.kind === "api_source") - Number(b.kind === "api_source"))
      .map((item) => ({ ...item, runtimeId: 2, activityRevision: 0, nextForNewRequest: item.candidateId === "source_synthetic" }));
    scope.__POOL_RUNTIME__ = runtime;
    scope.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === "get_local_runtime_state") return structuredClone(scope.__POOL_RUNTIME__);
      if (command === "get_local_runtime_order") return structuredClone({ routingOrder: scope.__POOL_RUNTIME__.gateway.routingOrder, poolRotation: scope.__POOL_RUNTIME__.gateway.poolRotation });
      return invoke(command, args, options);
    };
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  const summary = page.locator(".pool-controls");
  const runtimeStrip = summary.locator(".pool-runtime-strip");
  await expect(runtimeStrip).toHaveText("Waiting for the first request");
  const event = (runtimeId: number, revision: number, candidateId: string, memberKey: string, count: number) => emitTauriEvent(page, "zenith-runtime-activity", {
    runtimeId, revision, candidateId, memberKey, inFlight: count, activeRequestCount: count,
    activeModels: count ? [{ model: "gpt-5.4", requestCount: count }] : [],
  });
  await event(2, 1, "account_synthetic", "account:account_synthetic", 1);
  await expect(summary).toContainText("Active now: Personal Plus");
  await expect(runtimeStrip).not.toContainText(/Next|Example compatible API/);
  await event(1, 100, "account_synthetic", "account:account_synthetic", 0);
  await event(2, 2, "source_synthetic", "source:source_synthetic", 1);
  await expect(summary.locator("[data-active-request-count]")).toHaveAttribute("data-active-request-count", "2");

  // A replacement can send its first event before its first snapshot arrives.
  await event(3, 1, "account_synthetic", "account:account_synthetic", 1);
  await event(2, 200, "source_synthetic", "source:source_synthetic", 2);
  await expect(summary.locator("[data-active-request-count]")).toHaveAttribute("data-active-request-count", "1");
  await expect(page.locator('[data-member-label="Example compatible API"]')).toHaveAttribute("data-current", "false");
  await page.evaluate(() => {
    const runtime = (window as unknown as { __POOL_RUNTIME__: RuntimeSnapshot }).__POOL_RUNTIME__;
    runtime.gateway.routingOrder = runtime.gateway.routingOrder?.map((item) => ({
      ...item, runtimeId: 3, activityRevision: 1,
      inFlight: item.kind === "oauth_account" ? 1 : 0,
      activeRequestCount: item.kind === "oauth_account" ? 1 : 0,
      activeModels: item.kind === "oauth_account" ? [{ model: "fixture-after-restart", requestCount: 1 }] : [],
    })) ?? [];
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(runtimeStrip).toHaveText(/Active now: Personal Plus.*Active now \(1\): fixture-after-restart/);
});

test("pool accepts out-of-order activity for different candidates without reviving completed requests", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", accountCount: 1, quotaAvailable: true, usagePresent: false });
  await page.goto("/");
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  const summary = page.locator(".pool-controls");
  const activeRequests = summary.locator("[data-active-request-count]");
  const activity = (candidateId: string, memberKey: string, revision: number, count: number) => emitTauriEvent(page, "zenith-runtime-activity", {
    runtimeId: 1, revision, candidateId, memberKey, inFlight: count, activeRequestCount: count,
    activeModels: count ? [{ model: "gpt-5.4", requestCount: count }] : [],
  });

  await activity("account_synthetic", "account:account_synthetic", 1, 1);
  await expect(activeRequests).toHaveAttribute("data-active-request-count", "1");
  await activity("source_synthetic", "source:source_synthetic", 4, 1);
  await expect(activeRequests).toHaveAttribute("data-active-request-count", "2");

  // This release is new for the account even though the source event arrived first.
  await activity("account_synthetic", "account:account_synthetic", 3, 0);
  await expect(activeRequests).toHaveAttribute("data-active-request-count", "1");
  await expect(summary).toContainText("Active now: Example compatible API");
  await activity("source_synthetic", "source:source_synthetic", 2, 0);
  await expect(activeRequests).toHaveAttribute("data-active-request-count", "1");
  await activity("source_synthetic", "source:source_synthetic", 5, 0);
  await expect(activeRequests).toBeHidden();
});
